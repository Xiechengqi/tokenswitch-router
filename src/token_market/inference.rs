mod fallback;

use super::*;
use crate::{
    ServerState,
    key_errors::{KeyError, KeyLookup, KeySite},
    market_finance_auth as auth,
    models::{AuthSession, ClientMetadata},
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{ConnectInfo, Request},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use billing::Outcome;
use futures_util::StreamExt;
use scheduler::{Attempt, Effect, Session, Trace};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, LazyLock, Mutex, atomic::AtomicBool, atomic::Ordering},
    time::Duration,
};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

mod queries;

pub(super) const MAX_RESPONSE: usize = 16 * 1024 * 1024;
/// How long to wait for EOF after a terminal. Some upstreams never close.
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// How long to look for the end of an answer its buyer already has.
const DRAIN_LIMIT: Duration = Duration::from_secs(60);
/// Stops arrive in memory. The database only covers a lost notification.
const STOP_POLL_MS: i64 = 5_000;

/// How often a running answer records what a stop would charge.
const CHECKPOINT_MS: i64 = 1_000;

/// Generations running in this process, by order.
static RUNNING: LazyLock<Mutex<HashMap<String, CancellationToken>>> = LazyLock::new(Mutex::default);

/// Wake the generation after its cancellation has been committed.
pub(super) fn notify_stop(order: &str) {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(token) = running.get(order) {
        token.cancel()
    }
}
#[derive(Clone)]
pub(super) struct Buyer {
    uid: String,
    email: String,
    pub(super) key: String,
    /// Key IDs survive rotation. Recheck the presented secret after body
    /// upload, and before any new attempt made on behalf of this request.
    key_hash: Option<String>,
    session: Option<AuthSession>,
    overflow: Option<crate::share_daily::usage::Overflow>,
}

impl Dispatch {
    pub(crate) fn from_subscription(&self) -> bool {
        self.principal.overflow.is_some()
    }
}

fn principal(
    c: &Connection,
    vault: &KeyVault,
    raw: &str,
    digest: &str,
) -> Result<KeyLookup<Buyer>> {
    Ok(lookup(c, digest)?.map(|(buyer, legacy)| {
        // Upgrade pre-0180 credentials only on the existing writable path.
        if legacy && vault.save(c, &buyer.uid, &buyer.key, raw).is_err() {
            tracing::warn!("could not upgrade a legacy Token Market API key");
        }
        buyer
    }))
}

fn lookup(c: &Connection, digest: &str) -> Result<KeyLookup<(Buyer, bool)>> {
    let row = c
        .query_row(
            "SELECT u.id,u.email_normalized,k.id,s.key_id IS NULL,
                u.status='active' AND u.email_verified_at IS NOT NULL,
                k.revoked_ms IS NOT NULL, u.auth_version=k.auth_version
             FROM token_market_keys k JOIN users u ON u.id=k.buyer
             LEFT JOIN token_market_key_secrets s ON s.key_id=k.id
             WHERE k.key_hash=?1",
            params![digest],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, bool>(6)?,
                ))
            },
        )
        .optional()?;
    let Some((uid, email, key, legacy, active, revoked, current)) = row else {
        return Ok(Err(KeyError::Invalid));
    };
    if !active {
        return Ok(Err(KeyError::Inactive));
    }
    if revoked {
        return Ok(Err(KeyError::Revoked));
    }
    if !current {
        return Ok(Err(KeyError::Invalid));
    }
    if overflow::subscription(c, &key)?.is_some() {
        return Ok(Err(KeyError::Invalid));
    }
    let buyer = Buyer {
        uid,
        email,
        key,
        key_hash: Some(digest.to_owned()),
        session: None,
        overflow: None,
    };
    Ok(Ok((buyer, legacy)))
}

pub(super) fn verify(c: &Connection, b: &Buyer, ts: i64) -> Result<()> {
    if let Some(grant) = &b.overflow {
        return grant.verify(c, ts);
    }
    if let Some(s) = &b.session {
        return auth::require_live_session_tx(c, s, &time(ts)?);
    }
    let live:bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_keys k JOIN users u ON u.id=k.buyer
         WHERE k.id=?1 AND k.buyer=?2 AND k.key_hash=?3 AND k.revoked_ms IS NULL
           AND k.auth_version=u.auth_version AND u.status='active' AND u.email_verified_at IS NOT NULL)",
        params![b.key,b.uid,b.key_hash],
        |r|r.get(0),
    )?;
    if !live {
        return Err(AppError::Unauthorized(
            "Token Market API key is no longer active".into(),
        ));
    }
    Ok(())
}

/// Suggest only published endpoints within the caller's scope. Supply may change
/// between requests and has no bearing on which APIs the market accepts.
fn model_error(
    config: &crate::config::Config,
    request: &request::Request,
    visible: Option<supply::Product>,
    zh: bool,
) -> AppError {
    let model = &request.model;
    let base = config.tunnel_url("token");
    let alternatives = visible
        .iter()
        .flat_map(|p| p.variants())
        .map(|p| {
            let url = format!("{base}{}", p.api.path(model, request.stream));
            let name = p.api.name();
            if zh {
                format!("{name}（{url}）")
            } else {
                format!("{name} ({url})")
            }
        })
        .collect::<Vec<_>>();
    if alternatives.is_empty() {
        let name: String = model
            .trim()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(80)
            .collect();
        let url = KeySite::Market.url(config);
        return AppError::coded_bad_request(
            "model_not_found",
            format!(
                "The model \"{name}\" is not sold on the Token Market. See the available models at {url}"
            ),
            json!({}),
        );
    }
    let api = request.api.name();
    let message = if zh {
        format!(
            "{model} 在这里还不支持 {api}，请改用 {}。",
            alternatives.join("、")
        )
    } else {
        format!(
            "{model} doesn't accept {api} here yet. Use {}.",
            alternatives.join(" or ")
        )
    };
    AppError::coded_bad_request("api_not_supported", message, json!({}))
}

fn inference_error(config: &crate::config::Config, path: &str, error: AppError) -> Response {
    // A secret can stop matching during upload or before a replacement attempt.
    if matches!(error, AppError::Unauthorized(_)) {
        return KeyError::Invalid.response(config, KeySite::Market, path);
    }
    error.into_response_with(|status, body| {
        crate::key_errors::protocol_body(path, status, json!(body))
    })
}

pub(crate) fn handle(
    state: ServerState,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    Box::pin(handle_unboxed(state, req))
}

pub(crate) async fn handle_unboxed(state: ServerState, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let response = buyer_response(&state, &parts, body).await;
    let response =
        crate::proxy::limit_reply::finish(response, parts.uri.path(), Some(&state.config)).await;
    crate::proxy::tool_refusal::market(response, &state, &parts).await
}

async fn buyer_response(
    state: &ServerState,
    parts: &axum::http::request::Parts,
    body: Body,
) -> Response {
    let peer = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|p| p.0)
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    let origin = crate::client_meta::extract_client_metadata(&parts.headers, peer);
    let ip = origin.ip.clone().unwrap_or_else(|| peer.ip().to_string());
    let reject =
        |reason: KeyError| reason.response(&state.config, KeySite::Market, parts.uri.path());
    // The type is checked before the lookup, whose verdict is remembered: an
    // account key refused here is still valid at its own address.
    let raw = match crate::key_errors::market_token(&parts.headers)
        .and_then(|raw| KeySite::Market.check_type(raw).map(|()| raw))
    {
        Ok(raw) => raw,
        Err(reason) => return reject(reason),
    };
    let digest = hash(raw);
    let query = queries::Query::parse(parts);
    let buyer = state
        .abuse
        .lookup(&ip, &digest, async {
            if let Some(query) = &query {
                let digest = digest.clone();
                let found = state.store.read(move |c| lookup(c, &digest)).await?;
                // /models is also the documented one-time upgrade for old keys.
                if !query.upgrades_legacy_key() || !matches!(found, Ok((_, true))) {
                    return Ok(found.map(|(buyer, _)| buyer));
                }
            }
            principal(
                &*state.store.conn.lock().await,
                &state.store.token_market_keys,
                raw,
                &digest,
            )
        })
        .await;
    let result = match buyer {
        Ok(Ok(b)) => api(state, b, peer, origin, parts, body, query).await,
        Ok(Err(reason)) => return reject(reason),
        Err(error) => Err(error),
    };
    let mut response =
        result.unwrap_or_else(|e| inference_error(&state.config, parts.uri.path(), e));
    if response.status() != StatusCode::UNAUTHORIZED {
        keep_open::no_store(&mut response);
    }
    response
}

// SDKs disagree about whether a base URL ends in /v1. Accept both.
fn api_path(path: &str) -> &str {
    path.strip_prefix("/v1")
        .filter(|p| p.starts_with('/'))
        .unwrap_or(path)
}

async fn api(
    state: &ServerState,
    b: Buyer,
    peer: SocketAddr,
    origin: ClientMetadata,
    parts: &axum::http::request::Parts,
    body: Body,
    query: Option<queries::Query>,
) -> Result<Response> {
    state.store.check_non_market_email(&b.email)?;
    if let Some(query) = query {
        return query.respond(state, b, parts.uri.path()).await;
    }
    let path = api_path(parts.uri.path());
    if let Some(action) = path.strip_prefix("/intents/")
        && parts.method == Method::POST
    {
        let c = state.store.conn.lock().await;
        let data = atomic(&c, |c| {
            let ts = now();
            verify(c, &b, ts)?;
            intent_tx(c, &parts.headers, &b.uid, &b.key, action, ts)
        })?;
        wake(&data);
        return Ok(Json(data).into_response());
    }
    if let Some(rest) = path.strip_prefix("/orders/") {
        let c = state.store.conn.lock().await;
        if let Some(id) = rest.strip_suffix("/cancel")
            && parts.method == Method::POST
        {
            let result = atomic(&c, |c| {
                let ts = now();
                verify(c, &b, ts)?;
                cancel_report(c, &b.uid, Some(&b.key), id, ts)
            })?;
            wake(&result);
            return Ok(Json(result).into_response());
        }
        if parts.method == Method::GET {
            verify(&c, &b, now())?;
            let v=c.query_row("SELECT id,status,reason,paid_units,cast(trial_value_units AS TEXT) FROM token_market_orders WHERE buyer=?1 AND id=?2 AND key_id=?3",
                params![b.uid,rest,b.key],|r|Ok(json!({"orderId":r.get::<_,String>(0)?,"status":r.get::<_,String>(1)?,"reason":r.get::<_,Option<String>>(2)?,"paidUnits":r.get::<_,i64>(3)?.to_string(),"trialValueUnits":r.get::<_,Option<String>>(4)?})))
                .optional()?.ok_or_else(||AppError::NotFound("order not found".into()))?;
            return Ok(Json(v).into_response());
        }
    }
    if parts.method != Method::POST {
        return Err(AppError::NotFound(
            "unsupported Token Market endpoint".into(),
        ));
    }
    let endpoint = purchase_endpoint(&parts.uri, &parts.headers)?;
    crate::shutdown::mark_inference();
    let raw = tokio::time::timeout(
        Duration::from_secs(30),
        axum::body::to_bytes(body, max_input(state)),
    )
    .await
    .map_err(|_| invalid("input timeout"))?
    .map_err(|_| too_large(state))?;
    let entry = keep_open::Entry::buyer(state, &parts.headers, tokio::time::Instant::now(), false);
    purchase(
        entry,
        state.clone(),
        b,
        peer,
        origin,
        parts.headers.clone(),
        raw,
        None,
        endpoint,
    )
    .await
}

fn purchase_endpoint(uri: &axum::http::Uri, headers: &HeaderMap) -> Result<request::Endpoint> {
    let endpoint = request::Endpoint::from_uri(api_path(uri.path()), uri.query())?;
    if headers.contains_key(header::CONTENT_ENCODING) {
        return Err(invalid("compressed inputs are not supported"));
    }
    Ok(endpoint)
}

/// Only a verified Share subscription can supply a grant. As on the public
/// market endpoint, execute builds the seller request from parsed input.
pub(crate) async fn continue_share(
    state: &ServerState,
    grant: crate::share_daily::usage::Overflow,
    peer: SocketAddr,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    raw: Bytes,
) -> Result<Response> {
    state.store.check_non_market_email(&grant.email)?;
    let endpoint = purchase_endpoint(uri, headers)?;
    let origin = crate::client_meta::extract_client_metadata(headers, peer);
    let buyer = Buyer {
        uid: grant.buyer.clone(),
        email: grant.email.clone(),
        key: grant.key.clone(),
        key_hash: None,
        session: None,
        overflow: Some(grant),
    };
    purchase(
        keep_open::Entry::Share,
        state.clone(),
        buyer,
        peer,
        origin,
        headers.clone(),
        raw,
        None,
        endpoint,
    )
    .await
}

// Only a failed selection *after* finding trial sellers sets paid_ready.
// Keep the scheduler's retry hint even when a paid seller could take the call.
fn admission_error(mut error: AppError, paid_ready: Option<bool>, zh: bool) -> AppError {
    if let Some(ready) = paid_ready
        && let AppError::Coded {
            code: "model_temporarily_unavailable",
            message,
            details,
            ..
        } = &mut error
    {
        details["trial"] = json!("busy");
        if !details["retryAfterSeconds"].is_u64() {
            details["retryAfterSeconds"] = json!(5);
        }
        *message = match (zh, ready) {
            (true, true) => "能免费试用的卖家都在忙，请稍后重试。充值 $0.10 以上可以使用其他卖家。",
            (true, false) => "能免费试用的卖家都在忙，请稍后重试。",
            (false, true) => "Sellers offering the free trial are busy. Try again shortly, or top up $0.10 to use other sellers.",
            (false, false) => "Sellers offering the free trial are busy. Try again shortly.",
        }.into();
    }
    error
}

fn check_preview_consent(h: &HeaderMap, free: bool) -> Result<()> {
    if !free
        && h.get("x-token-market-consent")
            .is_some_and(|v| v == "trial")
    {
        return Err(AppError::coded_conflict(
            "token_quote_changed",
            "Refresh before confirming a paid request",
            json!({}),
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn preview(
    received: tokio::time::Instant,
    state: ServerState,
    session: AuthSession,
    peer: SocketAddr,
    h: HeaderMap,
    body: Bytes,
    supplier: Option<String>,
    endpoint: request::Endpoint,
) -> Result<Response> {
    let b = Buyer {
        uid: session.user_id.clone(),
        email: session.email.clone(),
        key: "web".into(),
        key_hash: None,
        session: Some(session),
        overflow: None,
    };
    let origin = crate::client_meta::extract_client_metadata(&h, peer);
    let scope = supplier.map(keys::Scope::supplier);
    let entry = keep_open::Entry::buyer(&state, &h, received, true);
    purchase(entry, state, b, peer, origin, h, body, scope, endpoint).await
}

#[allow(clippy::too_many_arguments)]
fn purchase(
    entry: keep_open::Entry,
    state: ServerState,
    b: Buyer,
    peer: SocketAddr,
    origin: ClientMetadata,
    h: HeaderMap,
    raw: Bytes,
    scope: Option<keys::Scope>,
    endpoint: request::Endpoint,
) -> keep_open::Call {
    entry.run(move |progress| {
        Box::pin(async move {
            route(
                &state,
                b,
                peer,
                origin,
                &h,
                raw,
                scope,
                endpoint,
                progress.as_deref(),
            )
            .await
        })
    })
}

/// The proxy that carries the order applies the same limit.
fn max_input(state: &ServerState) -> usize {
    state.config.proxy_stream.request_body_limit_bytes()
}
fn too_large(state: &ServerState) -> AppError {
    invalid(&format!(
        "maximum input is {} MiB",
        max_input(state) / 1024 / 1024
    ))
}

fn header_text(h: &HeaderMap, name: &str) -> Result<Option<String>> {
    if h.get_all(name).iter().count() > 1 {
        return Err(invalid("ambiguous request identifier"));
    }
    h.get(name)
        .map(|v| {
            v.to_str()
                .ok()
                .filter(|v| !v.trim().is_empty() && v.len() <= 200)
                .map(str::to_owned)
                .ok_or_else(|| invalid("invalid request identifier"))
        })
        .transpose()
}

// The one short wait before switching price, home or group, or replacing
// a refused attempt. A full queue falls back to normal price selection.
static WAITERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(32);
static QUEUED: LazyLock<Mutex<HashMap<String, u8>>> = LazyLock::new(Mutex::default);

struct Waiter<'a> {
    buyer: &'a str,
    _permit: tokio::sync::SemaphorePermit<'static>,
}
impl<'a> Waiter<'a> {
    fn acquire(buyer: &'a str) -> Option<Self> {
        let permit = WAITERS.try_acquire().ok()?;
        let mut counts = QUEUED.lock().unwrap_or_else(|e| e.into_inner());
        let n = counts.entry(buyer.to_owned()).or_default();
        if *n >= 4 {
            return None;
        }
        *n += 1;
        Some(Self {
            buyer,
            _permit: permit,
        })
    }
}
impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let mut counts = QUEUED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = counts.get_mut(self.buyer) {
            *n -= 1;
            if *n == 0 {
                counts.remove(self.buyer);
            }
        }
    }
}

fn wait_budget(deadline: i64) -> i64 {
    let ms = std::env::var("TOKENSWITCH_TOKEN_MARKET_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(200)
        .clamp(0, 500);
    if deadline - now() > ms + 1000 { ms } else { 0 }
}
fn traffic(request: &request::Request) -> &'static str {
    if !request.stream {
        "buffered"
    } else if request.slow {
        "reasoning"
    } else {
        "stream"
    }
}
async fn capacity_wait(buyer: &str, ms: i64, bytes: usize) -> i64 {
    let Some(_place) = queue::QUEUE.hold(buyer, bytes) else {
        return 0;
    };
    let Some(_waiter) = Waiter::acquire(buyer) else {
        return 0;
    };
    let start = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(ms as u64)).await;
    start.elapsed().as_millis() as i64
}

// Only diagnose a refused dispatch. A closed market can leave no offers
// before billing ever checks the buyer. Neither check reads the owner's note.
fn explain_pause(
    c: &Connection,
    store: &crate::store::AppStore,
    snapshot: &supply::Snapshot,
    buyer: &str,
    error: &mut AppError,
    zh: bool,
) -> Result<()> {
    match error {
        AppError::Coded {
            code: "model_temporarily_unavailable",
            details,
            ..
        } if details["reason"] == "no_supply" => {}
        AppError::Coded {
            code: "token_market_search_unavailable",
            ..
        } => {}
        _ => return Ok(()),
    }
    if !snapshot.open(c, store)? {
        *error = availability_error("", json!({"reason":"market_closed"}), zh);
    } else if !billing::buyer_open_tx(c, buyer)? {
        *error = AppError::coded_forbidden(
            "token_market_buyer_paused",
            if zh {
                "站长暂停了你的 Token 市场付费调用，请联系站长。这次没有收费。"
            } else {
                "The site owner has paused your paid Token Market requests. Contact them. You weren't charged."
            },
            json!({}),
        );
    }
    Ok(())
}

pub(super) fn refusal_reason(error: &AppError) -> &'static str {
    match error {
        AppError::Coded {
            code: "model_temporarily_unavailable",
            details,
            ..
        } => match details["reason"].as_str() {
            Some("busy") => "market_busy",
            Some("market_closed") => "market_closed",
            Some("supplier_scope") => "token_market_supplier_scope",
            Some("excluded_sellers") => "token_market_excluded_sellers",
            _ => "model_temporarily_unavailable",
        },
        AppError::RateLimited { .. }
        | AppError::Coded {
            code:
                trial::BUSY
                | billing::BALANCE_BUSY
                | keys::BUSY
                | limits::RATE
                | limits::PARALLEL
                | limits::DROP,
            ..
        } => "rate_limited",
        _ => error.code().unwrap_or("rejected"),
    }
}

// Keep the specific buyer limit on the route, even though these
// belong to the same refusal category for supply accounting.
fn route_reason(error: &AppError) -> &'static str {
    match error.code() {
        Some(code @ (keys::BUSY | limits::RATE | limits::PARALLEL | limits::DROP)) => code,
        _ => refusal_reason(error),
    }
}

pub(super) fn count_refusal(c: &Connection, model: &str, reason: &str, ts: i64) -> Result<()> {
    c.execute(
        "INSERT INTO token_market_refusals(minute,model,reason)
        VALUES(?1,?2,?3) ON CONFLICT(minute,model,reason) DO UPDATE SET requests=requests+1",
        params![ts / 60000, model, reason],
    )?;
    Ok(())
}
/// Keep what the panel needs to explain this choice. Never blocks the request.
fn record(
    state: &ServerState,
    b: &Buyer,
    request: &request::Request,
    trace: Trace,
    position: i64,
    order: Option<&str>,
    result: std::result::Result<&str, &str>,
    session: Option<&str>,
) {
    state
        .metrics
        .record_route(crate::metrics::market_routes::RouteDecision {
            at_ms: now(),
            order_id: order.map(str::to_owned),
            attempt_id: result.ok().map(str::to_owned),
            position,
            buyer: b.uid.clone(),
            key_id: b.key.clone(),
            model: request.model.clone(),
            api: request.api.id().into(),
            class: traffic(request).into(),
            reason: result.err().map(str::to_owned),
            requests: 1,
            candidates: json!(trace.into_inner()),
            session: session.map(str::to_owned),
        });
}
/// The upstream refused the account itself. Kept for the Router owner, who
/// looks for what the banned accounts had in common.
fn suspect(state: &ServerState, a: &Attempt, http: u16, refusal: failure::Refusal) {
    state
        .metrics
        .record_account(crate::metrics::market_accounts::Signal {
            at_ms: now(),
            pool: a.offer.pool.clone(),
            share: a.offer.share.clone(),
            supplier: Some(a.offer.binding.supplier().to_owned()),
            kind: refusal.kind,
            source: "order",
            order_id: Some(a.order.clone()),
            http: Some(http.into()),
            code: refusal.code,
            note: None,
        });
}
enum Admission {
    PreferFallback,
    Replay(Value),
    New(Box<Attempt>, String, Option<keys::Scope>),
}

pub(super) fn conversation_tag(secret: &str, buyer: &str, raw: &str) -> String {
    let mut digest = hash(json!([secret, "session", buyer, raw]).to_string());
    digest.truncate(24);
    digest
}

#[allow(clippy::too_many_arguments)]
async fn route(
    state: &ServerState,
    b: Buyer,
    peer: SocketAddr,
    origin: ClientMetadata,
    h: &HeaderMap,
    raw: Bytes,
    scope: Option<keys::Scope>,
    endpoint: request::Endpoint,
    progress: Option<&keep_open::Progress>,
) -> Result<Response> {
    crate::shutdown::mark_inference();
    if raw.len() > max_input(state) {
        return Err(too_large(state));
    }
    let bytes = raw.clone();
    let zh = crate::proxy::chinese(h.get(header::ACCEPT_LANGUAGE));
    let prepare = move || -> Result<_> {
        let request = endpoint
            .parse(&bytes)
            .map_err(|e| request::explain(e, zh))?;
        let normalized = if let Some(tool) = &request.search {
            let mut doc = request.doc.clone();
            tool.add(&mut doc);
            Bytes::from(encode(&doc)?)
        } else {
            Bytes::from(encode(&request.doc)?)
        };
        Ok((request, normalized))
    };
    let (request, normalized) = if raw.len() > 1024 * 1024 {
        tokio::task::spawn_blocking(prepare)
            .await
            .map_err(|_| AppError::Internal("request preparation unavailable".into()))??
    } else {
        prepare()?
    };
    let api = request.api;
    let model = request.model.clone();
    let limits = &state.store.token_market_limits;
    let pace = limits.pace(&b.uid, None, zh);
    let body_bytes = raw.len();
    // Check what survived request normalization before any hold, order or wait.
    let has_secrets = match crate::secret_protection::market(
        &state.store,
        &b.uid,
        &api.path(&model, request.stream),
        normalized,
    )
    .await
    {
        Ok(found) => found,
        Err(response) => return Ok(response),
    };
    let mut session = None;
    for name in [
        "session_id",
        "session-id",
        "x-session-id",
        "x-claude-code-session-id",
        "conversation_id",
    ] {
        session = session.or(header_text(h, name)?);
    }
    let session = session.or(request.session.clone());
    // One conversation may use several models and Keys.
    let conversation = session.clone();
    let tool = crate::agent_detect::display_agent(
        &axum::http::Extensions::new(),
        Some(api.app()),
        &api.path(&model, request.stream),
        h,
        state.store.agent_detect.mode() != crate::agent_detect::policy::DetectionMode::Off,
    );
    let home = session
        .as_ref()
        .map(|s| hash(json!(["home", b.uid, s]).to_string()));
    let session = session.map(|s| hash(json!([b.uid, b.key, api, model, s]).to_string()));
    // Two keys may serve unrelated programs that pick the same value.
    let idem = header_text(h, "idempotency-key")?.unwrap_or_else(|| Uuid::new_v4().to_string());
    let idem = hash(json!([b.key, idem]).to_string());
    let fingerprint = if let Some(selected) = &scope {
        hash(json!([api, request.stream, model, hash(&raw), session, selected]).to_string())
    } else {
        hash(json!([api, request.stream, model, hash(&raw), session]).to_string())
    };
    let start = now();
    let deadline = start
        + 1000
            * (state
                .config
                .proxy_stream
                .max_request_lifetime_secs
                .clamp(30, 1800) as i64);
    fallback::Purchase {
        state,
        buyer: &b,
        peer,
        origin,
        headers: h,
        scope,
        progress,
        body_bytes,
        has_secrets,
        conversation,
        session,
        home,
        tool,
        idem,
        fingerprint,
        deadline,
        requested: model,
        pace,
        paced_drops: false,
    }
    .run(request)
    .await
}

async fn execute(
    p: &mut fallback::Purchase<'_>,
    request: &request::Request,
    route: &mut fallback::Route,
) -> Result<Option<Response>> {
    let (state, b, h) = (p.state, p.buyer, p.headers);
    let (deadline, body_bytes, scope) = (p.deadline, p.body_bytes, &p.scope);
    let (session, home) = (&p.session, &p.home);
    let limits = &state.store.token_market_limits;
    let zh = crate::proxy::chinese(h.get(header::ACCEPT_LANGUAGE));
    let api = request.api;
    let model = request.model.clone();
    let switched = model != p.requested;
    let idem = if switched {
        billing::fallback_idem(&p.idem)
    } else {
        p.idem.clone()
    };
    let mut suggest = false;
    let edit_key = || {
        format!(
            "{}?view=keys&edit={}",
            KeySite::Market.url(&state.config),
            b.key
        )
    };
    let request_error = |error, suggest: bool| {
        match error {
            AppError::Coded {
                code: "model_temporarily_unavailable",
                details,
                ..
            } if !matches!(
                details["reason"].as_str(),
                Some("supplier_scope" | "excluded_sellers")
            ) && details["trial"] != "busy" =>
            {
                let mut e = availability_error(&model, details, zh);
                if suggest
                    && fallback::unavailable_error(&e)
                    && let AppError::Coded { message, .. } = &mut e
                {
                    message.push_str(if zh {
                        "可为这把密钥设置备用模型，没货时自动换用。"
                    } else {
                        " Set a fallback model for this key to use when supply runs out. "
                    });
                    message.push_str(&edit_key());
                }
                return e;
            }
            _ => {}
        }
        if let AppError::Coded {
            code: "token_market_price_limit",
            ref details,
            ..
        } = error
            && let Some(cap) = details["maxCoefficientPpm"].as_i64()
        {
            state
                .store
                .token_market_rejections
                .record_price(&b.uid, &b.key, &model, cap);
        }
        spend::request_error(state, h, &b.key, &model, error)
    };
    let mut marks = if session.is_some() {
        request.marks()
    } else {
        Vec::new()
    };
    // Both models share the requested model's affinity record. A different
    // first mark invalidates the old signed prefix, even on the same account.
    if switched && let Some(first) = marks.first_mut() {
        *first = hash(json!([model, first]).to_string());
    }
    let mut allowed = scope.clone();
    let mut search_enabled = request.search.is_some() && b.session.is_none();
    let mut ceiling = None;
    let mut budget = wait_budget(deadline);
    let mut waited_ms = 0;
    let join = |capacity| {
        queue::QUEUE.join_body(
            &state.metrics.run_health.drain.stop,
            &b.uid,
            capacity,
            deadline - now(),
            body_bytes,
        )
    };
    let mut ticket = None;
    let mut rate_error = None;
    if let Some((at, error)) = p.pace.take() {
        let since = tokio::time::Instant::now();
        ticket = at.and_then(|t| join(queue::Capacity::Pace(t)));
        if let Some(slot) = &ticket
            && slot.wait().await
        {
            waited_ms += since.elapsed().as_millis() as i64;
        } else {
            // Still honor a replay or a cancelled intent and never record a
            // caller-supplied model name unless it is published.
            rate_error = Some(error);
        }
    }
    let tag = std::cell::OnceCell::<String>::new();
    let mut waited_for_restart = false;
    let admitted = loop {
        let mut trial_paid_ready = None;
        let mut drop_delay = None;
        let mut returning = Vec::new();
        let trace = Trace::default();
        // An unknown model name is the caller's own text. Keep none of it.
        let known = std::cell::Cell::new(false);
        let result = {
            let mut snapshot = supply::Snapshot::new(state).await;
            let queued = std::time::Instant::now();
            let c = state.store.conn.lock().await;
            let locked = std::time::Instant::now();
            let closed = state.metrics.closed_buyer(&b.uid);
            let mut candidates = 0;
            let mut outside = None;
            let mut avoided = None;
            let mut result = atomic(&c, |c| {
                let ts = now();
                verify(c, b, ts)?;
                if let Some(v) = billing::replay_tx(c, &b.uid, &p.idem, &p.fingerprint)?
                    && v["orderId"].as_str() != route.previous.as_deref()
                {
                    return Ok(Admission::Replay(v));
                }
                if cancelled(c, &b.uid, &b.key, &p.idem)? {
                    return Err(AppError::coded_conflict(
                        "token_intent_stopped",
                        "Purchase already stopped",
                        json!({}),
                    ));
                }
                let rules = match b.session {
                    Some(_) => None,
                    None => Some(keys::usable_tx(c, &b.key, ts)?),
                };
                if let Some(rules) = &rules
                    && b.overflow.is_none()
                {
                    suggest = rules.fallback().is_none();
                    if switched {
                        if rules.fallback() != Some(&model) {
                            return Err(inactive());
                        }
                    } else if !route.second {
                        route.fallback =
                            rules.fallback().filter(|&m| m != model).map(str::to_owned);
                    }
                }
                search_enabled &= rules.as_ref().and_then(|r| r.allow_web_search) == Some(true);
                let required = request.search.as_ref().is_some_and(|s| s.required);
                if required && !search_enabled {
                    // Keep the original Key/web rejection for paid callers.
                    trial::funding(
                        c,
                        &b.uid,
                        ts,
                        b.overflow.is_some(),
                        trial::Supply::SearchDenied,
                    )?;
                    if b.session.is_some() {
                        return Err(request::explain(request::search_unavailable(), zh));
                    }
                    return Err(search::unavailable(&model, Some(&edit_key()), zh));
                }
                let configured = supply::products(c)?.into_iter().find(|p| p.model == model);
                if let Some(retired) = configured.as_ref().filter(|p| !p.enabled)
                    && !switched
                    && !route.second
                    && route.fallback.is_some()
                    && rate_error.is_none()
                {
                    route.retry = rules
                        .as_ref()
                        .and_then(|r| r.scope.as_ref())
                        .is_none_or(|s| retired.sources.keys().any(|id| s.allows(id, &model)));
                }
                let configured = configured.filter(|p| p.enabled);
                let product = configured
                    .as_ref()
                    .and_then(|p| p.variant(api))
                    .ok_or_else(|| {
                        let key_scope = rules.as_ref().and_then(|r| r.scope.as_ref());
                        let visible = configured
                            .and_then(|p| keys::Scope::narrow(allowed.as_ref(), p))
                            .and_then(|p| keys::Scope::narrow(key_scope, p));
                        model_error(&state.config, request, visible, zh)
                    })?;
                known.set(true);
                if let Some(error) = rate_error.take() {
                    return Err(error);
                }
                let drops = limits::restriction_tx(c, &b.uid, ts)?;
                if drops.is_some() && !p.paced_drops {
                    p.paced_drops = true;
                    if let Some((at, error)) = limits.pace(&b.uid, drops, zh) {
                        drop_delay = Some(at);
                        return Err(error);
                    }
                }
                limits.parallel_tx(c, &b.uid, drops, zh)?;
                let secret: String = c.query_row(
                    "SELECT scope_secret FROM token_market_settings WHERE id=1",
                    [],
                    |r| r.get(0),
                )?;
                if let Some(raw) = &p.conversation {
                    tag.get_or_init(|| conversation_tag(&secret, &b.uid, raw));
                }
                let full = (scope.is_some() || rules.as_ref().is_some_and(|r| r.scope.is_some()))
                    .then(|| product.clone());
                let product =
                    keys::Scope::narrow(allowed.as_ref(), product).ok_or_else(inactive)?;
                let product = if let Some(rules) = &rules {
                    ceiling = ceiling.into_iter().chain(rules.cap()).min();
                    keys::product(rules, product)?
                } else {
                    product
                };
                allowed = Some(keys::Scope::selected(&product));
                if b.session.is_some() && product.sources.len() != 1 {
                    return Err(invalid("select one market supplier"));
                }
                let mut terms =
                    supply::best_quote(supply::quotes(c, &state.store, &product, ts)?, ceiling)?;
                if !switched && !route.second && !route.checked {
                    route.checked = true;
                    if route.prefer(c, b, &p.requested, api, tag.get().map(String::as_str), ts)? {
                        return Ok(Admission::PreferFallback);
                    }
                }
                if b.session.is_some() {
                    let supplier = product.sources.keys().next().ok_or_else(inactive)?;
                    if header_text(h, "x-token-market-quote")?.as_deref()
                        != Some(quote(&terms, &model, supplier, product.api)?.as_str())
                    {
                        return Err(AppError::coded_conflict(
                            "token_quote_changed",
                            "Confirm the current price before buying",
                            json!({}),
                        ));
                    }
                }
                // The price used for a Key limit must come from the actual
                // supplier. Allocation verifies it before this transaction commits.
                let items =
                    crate::store::matching_shares(c, None, Some(&state.store.market_email))?;
                let (items, blocked) = avoid::split(c, &b.uid, items)?;
                if !blocked.is_empty() {
                    avoided = Some((blocked, product.clone(), ts));
                }
                // Waiting for a rate turn is not a seller wait. Such a request
                // may still wait for a restarting Client.
                let queued = ticket.as_ref().is_some_and(|t| !t.paced());
                if !waited_for_restart && !queued && b.overflow.is_none() {
                    snapshot.returning = Some((state.recovery.clone(), state.restart_age_ms()));
                }
                let mut projection = supply::evaluate(
                    c,
                    &state.store,
                    &snapshot,
                    &items,
                    &product,
                    ts,
                    supply::View::Dispatch,
                )?;
                let funding = trial::funding(
                    c,
                    &b.uid,
                    ts,
                    b.overflow.is_some(),
                    trial::Supply::Evaluated {
                        offers: &mut projection.offers,
                        required_search: required,
                    },
                )?;
                let free = matches!(funding, trial::Funding::Trial { .. });
                if b.session.is_some()
                    && !(matches!(funding, trial::Funding::Out(_)) && projection.offers.is_empty())
                {
                    check_preview_consent(h, free)?;
                }
                if search_enabled && !free {
                    let prices =
                        crate::store::share_value_quotas::owner_prices::market_resources(c)?;
                    if let Some(rate) = search::rate(prices.as_deref(), &model) {
                        terms
                            .price
                            .resources
                            .insert("tool.web_search".into(), rate.to_string());
                    } else {
                        search_enabled = false;
                    }
                }
                let search_result = search::prepare(
                    &mut projection.offers,
                    request.search.as_ref(),
                    search_enabled && !free,
                    &model,
                    zh,
                );
                if search_result.is_ok() || search_enabled {
                    returning = projection
                        .waiting(state, request.search.as_ref().is_some_and(|s| s.required));
                }
                search_result?;
                candidates = projection.offers.len();
                let resting = projection.resting(ts);
                *trace.borrow_mut() = projection.excluded;
                if let Some(mut other) = full.filter(|p| p.sources.len() > product.sources.len()) {
                    other
                        .sources
                        .retain(|id, _| !product.sources.contains_key(id));
                    outside = Some((
                        other,
                        product.sources.keys().cloned().collect::<Vec<_>>(),
                        items,
                        ts,
                    ));
                }
                if projection.offers.is_empty() {
                    return Err(unavailable_until(&model, resting, ts, true));
                }
                let id = billing::begin_with_ceiling_tx(
                    c,
                    &billing::Purchase {
                        api,
                        buyer: &b.uid,
                        key: &b.key,
                        idem: &idem,
                        hash: &p.fingerprint,
                        model: &model,
                        terms: &terms,
                        deadline,
                        bounds: request.bounds,
                    },
                    ts,
                    ceiling,
                    &funding,
                    tag.get().map(String::as_str),
                    p.tool,
                )?;
                if switched {
                    c.execute(
                        "UPDATE token_market_orders SET requested_model=?2 WHERE id=?1",
                        params![id, p.requested],
                    )?;
                }
                if request.search.is_some() {
                    let state = if rules.as_ref().and_then(|r| r.allow_web_search) == Some(true) {
                        2
                    } else {
                        1
                    };
                    c.execute(
                        "UPDATE token_market_orders SET search_state=?2 WHERE id=?1",
                        params![id, state],
                    )?;
                }
                evidence::create(c, &id)?;
                let options = scheduler::Options {
                    prefer_pdf: request.needs_pdf(),
                    may_wait: budget > 0,
                    waited_ms,
                    class: traffic(request),
                    trace: Some(&trace),
                    closed,
                    resting,
                };
                let attempt = scheduler::select_tx(
                    c,
                    &id,
                    &projection.offers,
                    session
                        .as_deref()
                        .zip(home.as_deref())
                        .map(|(key, home)| Session {
                            key,
                            input: &marks,
                            home,
                        }),
                    ts,
                    options,
                    &|offer| supply::confirm_seller(c, offer, ts),
                );
                if let Err(e) = &attempt
                    && e.code() == Some("model_temporarily_unavailable")
                    && let trial::Funding::Trial { paid_only } = funding
                    // A blocked buyer or a permanent exclusion is not a
                    // seller whose capacity can return while we wait.
                    && trace.borrow().iter().any(|x| {
                        x.state == "busy" || (x.state == "cooldown" && x.until.is_some())
                    })
                {
                    trial_paid_ready = Some(false);
                    if !paid_only.is_empty() {
                        projection.offers.extend(paid_only);
                        scheduler::require_paid_capacity(
                            c,
                            &projection.offers,
                            &model,
                            &b.uid,
                            ts,
                            ceiling,
                            options,
                        )?;
                        trial_paid_ready = Some(true);
                    }
                }
                let attempt = attempt?;
                c.execute("UPDATE token_market_attempts SET initial_sources=?2 WHERE id=?1 AND position=1",params![attempt.id,encode(&product.sources.keys().collect::<Vec<_>>())?])?;
                Ok(Admission::New(Box::new(attempt), secret, allowed.clone()))
            });
            // Register after rollback, before a finisher can take the lock.
            let wait_for = match (&result, drop_delay) {
                (Err(_), Some(at)) => at.map(queue::Capacity::Pace),
                (Err(e), _)
                    if matches!(
                        e.code(),
                        Some(
                            trial::BUSY
                                | billing::BALANCE_BUSY
                                | keys::BUSY
                                | limits::PARALLEL
                                | limits::DROP
                        )
                    ) =>
                {
                    Some(queue::Capacity::Buyer(b.uid.clone()))
                }
                (Err(e), _)
                    if refusal_reason(e) == "market_busy"
                        || (trial_paid_ready.is_some()
                            && e.code() == Some("model_temporarily_unavailable")) =>
                {
                    Some(queue::Capacity::Model(model.clone()))
                }
                _ => None,
            };
            if !closed && let Some(capacity) = wait_for {
                if matches!(capacity, queue::Capacity::Model(_)) {
                    route.wait_until();
                }
                if let Some(slot) = &mut ticket {
                    slot.still_busy(capacity);
                } else {
                    ticket = join(capacity);
                }
                if let Some(slot) = &mut ticket
                    && (matches!(&result, Err(e) if matches!(e.code(), Some(billing::BALANCE_BUSY | keys::BUSY)))
                        || trace
                            .borrow()
                            .iter()
                            .any(|x| x.state == "busy" && x.reason.as_deref() == Some("probing")))
                {
                    slot.limit_wait();
                }
            } else {
                ticket = None;
            }
            // The failed admission (including any provisional hold) has rolled
            // back. Only diagnose a final refusal, never a restart or queue wait.
            let final_refusal = trial_paid_ready.is_none() && returning.is_empty();
            if final_refusal
                && known.get()
                && let Err(error) = &mut result
                && let Err(e) = explain_pause(&c, &state.store, &snapshot, &b.uid, error, zh)
            {
                tracing::warn!(error=%e, "market pause check failed");
            }
            let mut excluded_available = false;
            if final_refusal
                && matches!(&result, Err(AppError::Coded {
                    code: "model_temporarily_unavailable",
                    details,
                    ..
                }) if details["reason"] == "no_supply")
                && let Some((items, product, ts)) = avoided
            {
                match supply::outside_suppliers(
                    &c,
                    &state.store,
                    &snapshot,
                    &items,
                    &product,
                    ts,
                    &b.uid,
                    closed,
                    ceiling,
                    request.search.as_ref(),
                    search_enabled,
                ) {
                    Ok(available) => excluded_available = !available.is_empty(),
                    Err(err) => {
                        tracing::warn!(error=%err, "excluded seller availability check failed")
                    }
                }
            }
            if excluded_available {
                let link = format!("{}?view=usage", KeySite::Market.url(&state.config));
                result = match result {
                    Err(AppError::Coded {
                        code: "model_temporarily_unavailable",
                        details,
                        ..
                    }) => Err(excluded_sellers_error(&model, details, &link, zh)),
                    other => other,
                };
            }
            if final_refusal
                && !excluded_available
                && let Err(AppError::Coded {
                    code: "model_temporarily_unavailable",
                    details,
                    ..
                }) = &mut result
                && details["reason"] == "no_supply"
                && let Some((other, ids, items, ts)) = outside
            {
                match supply::outside_suppliers(
                    &c,
                    &state.store,
                    &snapshot,
                    &items,
                    &other,
                    ts,
                    &b.uid,
                    closed,
                    ceiling,
                    request.search.as_ref(),
                    search_enabled,
                ) {
                    Ok(available) if !available.is_empty() => {
                        let edit = b.session.is_none().then(edit_key);
                        result = Err(supplier_scope_error(
                            &model,
                            details.take(),
                            &ids,
                            &available.into_iter().collect::<Vec<_>>(),
                            edit.as_deref(),
                            zh,
                        ));
                    }
                    Ok(_) => {}
                    Err(err) => tracing::warn!(error=%err, "market supplier scope check failed"),
                }
            }
            drop(c);
            tracing::debug!(
                lock_us = locked.duration_since(queued).as_micros() as u64,
                transaction_us = locked.elapsed().as_micros() as u64,
                candidates,
                waited_ms,
                admitted = result.is_ok(),
                "token market admission"
            );
            result
        };
        if !returning.is_empty() {
            // The transaction has rolled back before any order or hold was
            // created. A fresh iteration rechecks the Key, quote and capacity.
            waited_for_restart = true;
            budget = 0;
            if let Some(_place) = queue::QUEUE.hold(&b.uid, body_bytes) {
                let wait = state.wait_for_shares(returning);
                let back = match route.wait_until() {
                    Some(end) => tokio::time::timeout_at(end, wait).await.unwrap_or(false),
                    None => wait.await,
                };
                if back {
                    allowed = scope.clone();
                    ceiling = None;
                    search_enabled = request.search.is_some() && b.session.is_none();
                    continue;
                }
            }
            route.retry = matches!(&result, Err(e) if fallback::unavailable_error(e));
            return Ok(Some(crate::proxy::restarting(
                &api.path(&model, request.stream),
            )));
        }
        if let Some(slot) = &ticket {
            let since = tokio::time::Instant::now();
            let ready = match route.until.filter(|_| !route.second) {
                Some(end) => tokio::time::timeout_at(end, slot.wait())
                    .await
                    .unwrap_or(false),
                None => slot.wait().await,
            };
            if ready {
                waited_ms += since.elapsed().as_millis() as i64;
                budget = 0;
                continue;
            }
            ticket.take();
        }
        if matches!(&result,Err(e) if e.code()==Some(scheduler::WAIT)) {
            if let Some(end) = route.wait_until() {
                budget = budget.min(
                    end.saturating_duration_since(tokio::time::Instant::now())
                        .as_millis() as i64,
                );
            }
            waited_ms += tokio::select! {
                _ = state.metrics.run_health.drain.stop.cancelled() => 0,
                ms = capacity_wait(&b.uid, budget, body_bytes) => ms,
            };
            budget = 0;
            continue;
        }
        let result = result.map_err(|e| admission_error(e, trial_paid_ready, zh));
        let seen = tag.get().map(String::as_str);
        match &result {
            Ok(Admission::New(a, ..)) => {
                record(state, b, request, trace, 1, Some(&a.order), Ok(&a.id), seen)
            }
            Err(e) if known.get() => record(
                state,
                b,
                request,
                trace,
                1,
                None,
                Err(route_reason(e)),
                seen,
            ),
            _ => {}
        }
        if let Err(e) = &result {
            if matches!(
                e.code(),
                Some("token_market_balance_low" | "token_market_key_limit")
            ) && !matches!(e,AppError::Coded{details,..} if details["trial"].is_string() || details["trialSearchExcluded"]==true)
            {
                state.store.token_market_rejections.record(&b.uid, &b.key);
            }
            let reason = refusal_reason(e);
            if matches!(
                reason,
                "model_temporarily_unavailable" | "market_busy" | "token_market_price_limit"
            ) {
                let c = state.store.conn.lock().await;
                if let Err(err) = count_refusal(&c, &model, reason, now()) {
                    tracing::warn!(error=%err,"market refusal counter unavailable");
                }
            }
        }
        break match result {
            Ok(response) => response,
            Err(mut error) => {
                if let AppError::Coded {
                    code: "token_market_balance_low",
                    details,
                    ..
                } = &mut error
                {
                    let c = state.store.conn.lock().await;
                    let units = crate::market_vouchers::redeemable_units_tx(&c, &b.uid);
                    if units > 0 {
                        details["redeemableVoucherUnits"] = json!(units);
                    }
                }
                route.retry |= fallback::unavailable_error(&error)
                    || (switched
                        && matches!(
                            error.code(),
                            Some(
                                "model_not_found"
                                    | "api_not_supported"
                                    | "market_price_unavailable"
                                    | "token_market_price_limit"
                                    | "token_market_model_not_allowed"
                            )
                        ));
                return Err(request_error(error, suggest));
            }
        };
    };
    let (a, secret, scope) = match admitted {
        Admission::PreferFallback => return Ok(None),
        Admission::Replay(v) => {
            let mut response = (StatusCode::ACCEPTED, Json(&v)).into_response();
            if let Some(id) = v["orderId"].as_str().and_then(|s| s.parse().ok()) {
                response.headers_mut().insert("x-tokenswitch-order-id", id);
            }
            if let Some(model) = v["fallbackModel"].as_str().and_then(|s| s.parse().ok()) {
                response.headers_mut().insert(fallback::HEADER, model);
            }
            return Ok(Some(response));
        }
        Admission::New(a, secret, scope) => (*a, secret, scope),
    };
    let mut order = keep_open::Order::new(
        api,
        request.stream,
        &a.order,
        request.dropped.join(","),
        &request.model,
    );
    order.fallback = switched;
    let order = match p.progress {
        Some(p) => p.admit(order),
        None => &order,
    };
    let watch_start = route.fallback.is_some();
    let prior = (watch_start && !route.second).then(|| a.order.clone());
    let plan = Generation {
        watch_start,
        body_bytes,
        language: crate::proxy::Language::from(h.get(header::ACCEPT_LANGUAGE)),
        search_enabled,
        has_secrets: p.has_secrets,
        // A cache key can be shared across conversations. Only an explicit
        // session can scope a pause, independently of supplier affinity.
        moderation_session: crate::request_moderation::feedback::session(h)
            .map(|s| hash(json!([b.uid, b.key, api, model, s]).to_string())),
        request,
        session: session.clone(),
        home: home.clone(),
        tag: tag.into_inner(),
        marks,
        origin: p.origin.clone(),
        deadline,
        scope,
        waited_ms,
        may_wait: budget > 0,
    };
    // Once admitted, even a failed request has a durable order the
    // buyer can inspect. Pre-admission errors intentionally have no ID.
    let preview = b.session.is_some();
    let result = forward(state, b, p.peer, a, secret, plan, order).await;
    let unavailable = result.as_ref().is_err_and(fallback::unavailable_error);
    if let Some(id) = prior
        && unavailable
        && fallback::failed_unpaid(state, &id).await
    {
        route.previous = Some(id);
        route.retry = true;
    }
    let mut response = result.unwrap_or_else(|error| {
        let error = request_error(error, suggest);
        if preview {
            return error.into_response();
        }
        inference_error(&state.config, &api.path(&model, false), error)
    });
    order.add_headers(&mut response);
    Ok(Some(response))
}

struct Generation<'a> {
    watch_start: bool,
    body_bytes: usize,
    language: crate::proxy::Language,
    search_enabled: bool,
    has_secrets: bool,
    moderation_session: Option<String>,
    request: &'a request::Request,
    session: Option<String>,
    /// The same conversation whatever the model or Key, for routing.
    home: Option<String>,
    /// And for the panel.
    tag: Option<String>,
    marks: Vec<String>,
    origin: ClientMetadata,
    deadline: i64,
    waited_ms: i64,
    may_wait: bool,
    /// What the caller was allowed at admission. Another supplier may take
    /// over only from this list.
    scope: Option<keys::Scope>,
}

async fn forward(
    state: &ServerState,
    b: &Buyer,
    peer: SocketAddr,
    mut a: Attempt,
    secret: String,
    plan: Generation<'_>,
    order: &keep_open::Order,
) -> Result<Response> {
    let Generation {
        watch_start,
        body_bytes,
        language,
        search_enabled,
        has_secrets,
        moderation_session,
        request: input,
        session,
        home,
        tag,
        marks,
        origin,
        deadline,
        scope: allowed,
        mut waited_ms,
        mut may_wait,
    } = plan;
    let stream = input.stream;
    let api = input.api;
    let path = api.path(&input.model, stream);
    let mut guard = Running::new(&state.store, &a.order);
    // Audit one admitted order, after idempotency and before contacting any pool.
    let moderated = if state.request_moderation.is_on() {
        let body = encode(&input.for_account(0))?;
        let result = crate::request_moderation::hook::prepare(
            state,
            crate::request_moderation::hook::Ingested {
                request_id: &a.order,
                ingress: crate::request_moderation::Ingress::Unified,
                app: api.app(),
                method: "POST",
                path: &path,
                content_type: Some("application/json"),
                body: body.as_bytes(),
                model: Some(&a.model),
                user_id: Some(&b.uid),
                gateway_id: None,
                share_id: None,
                share_name: None,
            },
            moderation_session.as_deref(),
        )
        .await;
        match result {
            Ok(mut context) => {
                if let Some(subject) = &mut context.0 {
                    subject.ingress = "market";
                }
                context
            }
            Err(response) => {
                finish(
                    &state.store,
                    &a,
                    Effect::Neutral,
                    Outcome::Failed("invalid_request"),
                    "invalid_request",
                    None,
                )
                .await?;
                guard.settled();
                return Ok(response);
            }
        }
    } else {
        crate::request_moderation::hook::Moderated::default()
    };
    let mut position = 1;
    loop {
        let binding = &a.offer.binding;
        let scope = hash(
            json!([
                secret,
                b.uid,
                b.key,
                a.offer.share,
                binding.installation,
                a.offer.pool,
                binding.provider,
                binding.admission,
                api,
                a.model,
                session
            ])
            .to_string(),
        );
        let mut doc = input.for_account(a.foreign_items);
        let searching = a.offer.search.is_some();
        let removed_tools = input
            .removed
            .iter()
            .filter(|s| !searching || !s.starts_with("web_search"))
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",");
        let (removed, sent_pdf) = input.prepare_files(&mut doc, binding.supplier());
        let removed_files = if removed > 0 {
            removed.to_string()
        } else {
            String::new()
        };
        order.removed(removed_tools, removed_files);
        if api == Api::Responses {
            doc["prompt_cache_key"] = json!(scope);
        }
        let sent = Arc::new(AtomicBool::new(false));
        let dispatch = Dispatch {
            api,
            stream,
            window: a.offer.window,
            attempt: a.id.clone(),
            share: a.offer.share.clone(),
            installation: binding.installation.clone(),
            email: binding.email.clone(),
            buyer: b.uid.clone(),
            buyer_email: b.email.clone(),
            principal: b.clone(),
            origin: origin.clone(),
            slow: input.slow,
            sent: sent.clone(),
            context: crate::ingress_context::TokenMarketContext {
                execution_version: Some(3),
                admission: binding.admission.clone(),
                order_id: a.order.clone(),
                buyer_scope: scope.clone(),
                model: a.model.clone(),
                provider_id: binding.provider.clone(),
                provider_type: binding.provider_type.clone(),
                app: api.app().into(),
                pool: a.offer.pool.clone(),
                config_revision: binding.revision,
                grant_revision: binding.grant_revision,
                expires_at_ms: a.offer.window.deadline(deadline).min(
                    binding
                        .admission
                        .as_ref()
                        .and_then(|a| a.valid_until)
                        .unwrap_or(i64::MAX),
                ),
            },
        };
        let comparison =
            usage_check::Input::for_order(&doc, sent_pdf.then_some(input.bounds.input_estimate))
                .for_model(
                    &state.store,
                    &a.offer.share,
                    &binding.installation,
                    &a.model,
                );
        if let Some(tool) = input.search.as_ref().filter(|_| searching) {
            tool.add(&mut doc);
        }
        let body = Bytes::from(encode(&doc)?);
        let mut request = axum::http::Request::builder()
            .method(Method::POST)
            .uri(path.as_str())
            .header(
                header::HOST,
                format!("{}.{}", binding.subdomain, state.config.tunnel_domain),
            )
            .header(header::CONTENT_TYPE, "application/json")
            .header("session_id", &scope)
            .header(
                header::ACCEPT,
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            )
            .extension(language)
            .extension(moderated.clone())
            .extension(dispatch)
            .body(Body::from(body.clone()))
            .map_err(|_| inactive())?;
        if has_secrets
            && let Some(exposure) = crate::secret_protection::supplier(
                &state.store,
                &b.uid,
                &a.offer.seller,
                binding.supplier(),
                body,
            )
            .await?
        {
            request.extensions_mut().insert(exposure);
        }
        let r = tokio::select! {
            biased;
            response=crate::proxy::forward_market(state.clone(),peer,request)=>response,
            reason=stop(&state.store,&guard.token,&a.order,deadline)=>{
                finish(&state.store,&a,Effect::Neutral,Outcome::Interrupted(reason),reason,None).await?;
                return Err(inactive())
            }
        };
        let status = r.status();
        let http = status.as_u16();
        let from_client = r.extensions().get::<FromClient>().is_some();
        let capacity = r
            .extensions()
            .get::<ClientSignals>()
            .and_then(|v| v.capacity);
        if !status.is_success() || !from_client {
            // Release the failed response and its proxy capacity before
            // selecting another pool. A failure never leaks its body.
            let Verdict {
                effect,
                reason,
                retry,
                after,
                refusal,
            } = classify(r, from_client, sent.load(Ordering::Relaxed), deadline).await;
            if let Some(refusal) = refusal {
                suspect(state, &a, http, refusal);
            }
            let mut first = true;
            position += 1;
            let (next, retry_error) = loop {
                let network = supply::Snapshot::new(state).await;
                let trace = Trace::default();
                let budget = if may_wait { wait_budget(deadline) } else { 0 };
                let result = {
                    let c = state.store.conn.lock().await;
                    let ts = now();
                    atomic(&c, |c| {
                        if first {
                            if let Some((occupied, slots)) = capacity {
                                scheduler::observe(c, &a.offer, occupied, slots, ts)?;
                            }
                            scheduler::finish_tx(
                                c,
                                &a.id,
                                effect,
                                reason,
                                Some(http),
                                ts + after * 1000,
                                ts,
                            )?;
                            c.execute(
                                "UPDATE token_market_attempts SET retry_safe=?2 WHERE id=?1",
                                params![a.id, retry],
                            )?;
                        }
                        let mut retry_error = None;
                        if retry {
                            // A replacement is a new dispatch. Both the original and
                            // current permissions must cover it, even after an edit.
                            let retry_tx = || {
                                verify(c, b, ts)?;
                                billing::require_buyer_tx(c, &b.uid)?;
                                let mut p = supply::products(c)?
                                    .into_iter()
                                    .find(|p| p.enabled && p.model == a.model)
                                    .and_then(|p| p.variant(api))
                                    .and_then(|p| keys::Scope::narrow(allowed.as_ref(), p))
                                    .ok_or_else(inactive)?;
                                let mut enabled = search_enabled;
                                if b.session.is_none() {
                                    let rules = keys::usable_tx(c, &b.key, ts)?;
                                    enabled &= rules.allow_web_search == Some(true);
                                    p = keys::product(&rules, p)?;
                                }
                                let items = crate::store::matching_shares(
                                    c,
                                    None,
                                    Some(&state.store.market_email),
                                )?;
                                let (items, _) = avoid::split(c, &b.uid, items)?;
                                let mut eligible = supply::evaluate(
                                    c,
                                    &state.store,
                                    &network,
                                    &items,
                                    &p,
                                    ts,
                                    supply::View::Dispatch,
                                )?;
                                search::prepare(
                                    &mut eligible.offers,
                                    input.search.as_ref(),
                                    enabled,
                                    &a.model,
                                    false,
                                )?;
                                let resting = eligible.resting(ts);
                                *trace.borrow_mut() = eligible.excluded;
                                scheduler::select_tx(
                                    c,
                                    &a.order,
                                    &eligible.offers,
                                    session.as_deref().zip(home.as_deref()).map(|(key, home)| {
                                        Session {
                                            key,
                                            input: &marks,
                                            home,
                                        }
                                    }),
                                    ts,
                                    scheduler::Options {
                                        prefer_pdf: input.needs_pdf(),
                                        may_wait: budget > 0,
                                        waited_ms,
                                        class: traffic(input),
                                        trace: Some(&trace),
                                        closed: state.metrics.closed_buyer(&b.uid),
                                        resting,
                                    },
                                    &|offer| supply::confirm_seller(c, offer, ts),
                                )
                            };
                            // Keep the declined attempt, but never commit partial
                            // changes from a refused replacement (including probes
                            // and seller identity claims). Release the hold below.
                            c.execute_batch("SAVEPOINT token_replacement")?;
                            let replacement = retry_tx();
                            if replacement.is_err() {
                                c.execute_batch("ROLLBACK TO token_replacement")?;
                            }
                            c.execute_batch("RELEASE token_replacement")?;
                            match replacement {
                                Ok(attempt) => return Ok((Some(attempt), None)),
                                Err(e) if e.code() == Some(scheduler::WAIT) => {
                                    return Ok((None, Some(e)));
                                }
                                Err(e) => retry_error = Some(e),
                            }
                        }
                        billing::settle_tx(c, &a.order, Outcome::Failed(reason), ts)?;
                        if let Some(error) = &mut retry_error
                            && let Err(e) = explain_pause(
                                c,
                                &state.store,
                                &network,
                                &b.uid,
                                error,
                                matches!(language, crate::proxy::Language::Chinese),
                            )
                        {
                            // Diagnosis must never roll back the release of a paid hold.
                            tracing::warn!(error=%e, "market pause check failed");
                        }
                        let err = retry_error.unwrap_or_else(inactive);
                        Ok((None, Some(with_recovery_tx(c, &a, err, ts)?)))
                    })?
                };
                if result.1.as_ref().and_then(AppError::code) != Some(scheduler::WAIT) {
                    // Without a proven refusal nobody looked for another Share.
                    if retry {
                        let outcome = match &result {
                            (Some(next), _) => Ok(next.id.as_str()),
                            (None, e) => Err(e.as_ref().map(refusal_reason).unwrap_or("rejected")),
                        };
                        record(
                            state,
                            b,
                            input,
                            trace,
                            position,
                            Some(&a.order),
                            outcome,
                            tag.as_deref(),
                        );
                    }
                    break result;
                }
                first = false;
                may_wait = false;
                waited_ms = tokio::select! {
                    _=guard.token.cancelled()=>0,
                    _=state.metrics.run_health.drain.stop.cancelled()=>0,
                    ms=capacity_wait(&b.uid,budget,body_bytes)=>ms,
                };
            };
            if let Some(next) = next {
                a = next;
                continue;
            }
            guard.settled();
            return Err(if reason == "invalid_request" {
                invalid("request parameters or content rejected")
            } else {
                retry_error.unwrap_or_else(inactive)
            });
        }
        {
            let c = state.store.conn.lock().await;
            if let Some((occupied, slots)) = capacity {
                scheduler::observe(&c, &a.offer, occupied, slots, now())?;
            }
            if c.execute("UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1 AND finished_ms IS NULL
                AND EXISTS(SELECT 1 FROM token_market_orders WHERE id=?3 AND status='active' AND cancel_ms IS NULL)",params![a.id,now(),a.order])?!=1{return Err(inactive())}
        }
        let response = if stream {
            if !r
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.starts_with("text/event-stream"))
            {
                finish(
                    &state.store,
                    &a,
                    Effect::Model,
                    Outcome::Failed("invalid_stream"),
                    "invalid_stream",
                    Some(http),
                )
                .await?;
                guard.settled();
                return Err(order_error(&state.store, &a).await?);
            }
            // Until the first upstream byte we can still replace a broken
            // stream. Preserve response extensions used by delivery metering.
            let r = if watch_start {
                let (parts, body) = r.into_parts();
                let mut input = body.into_data_stream();
                let first = tokio::select! {
                    reason = stop(&state.store, &guard.token, &a.order, deadline) => Err(reason),
                    item = input.next() => item.and_then(|v| v.ok()).ok_or("stream_error"),
                };
                let first = match first {
                    Ok(bytes) => bytes,
                    Err(reason) => {
                        interrupt(&state.store, &a, reason).await?;
                        guard.settled();
                        return Err(order_error(&state.store, &a).await?);
                    }
                };
                let body = futures_util::stream::once(async { Ok(first) }).chain(input);
                Response::from_parts(parts, Body::from_stream(body))
            } else {
                r
            };
            relay(state.store.clone(), a, r, guard, deadline, comparison)
        } else {
            let bytes = tokio::select! {
                biased;
                data=axum::body::to_bytes(r.into_body(),MAX_RESPONSE)=>match data{
                    Ok(data)=>data,
                    Err(_)=>{
                        interrupt(&state.store,&a,"invalid_response_body").await?;
                        guard.settled();
                        return Err(order_error(&state.store,&a).await?)
                    }
                },
                reason=stop(&state.store,&guard.token,&a.order,deadline)=>{
                    interrupt(&state.store,&a,reason).await?;
                    guard.settled();
                    return Err(order_error(&state.store,&a).await?)
                }
            };
            let mut obs = delivery::Observer::new(a.offer.binding.api);
            let readable = obs.document(&bytes);
            delivered(&state.store, &a, &obs, comparison).await?;
            guard.settled();
            if !readable {
                return Err(order_error(&state.store, &a).await?);
            }
            ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
        };
        return Ok(response);
    }
}

async fn order_error(store: &crate::store::AppStore, a: &Attempt) -> Result<AppError> {
    let c = store.conn.lock().await;
    with_recovery_tx(&c, a, unavailable(&a.model, false), now())
}

// A replacement skips pools already used on this order. They can still
// provide the earliest known recovery time for a future, distinct order.
pub(super) fn with_recovery_tx(
    c: &Connection,
    a: &Attempt,
    err: AppError,
    ts: i64,
) -> Result<AppError> {
    let AppError::Coded {
        code: "model_temporarily_unavailable",
        ref details,
        ..
    } = err
    else {
        return Ok(err);
    };
    if matches!(
        details["reason"].as_str(),
        Some("busy" | "supplier_scope" | "market_closed")
    ) {
        return Ok(err);
    }
    // Only the final attempt of a settled, unpaid order can promise no charge.
    // A stop can race the response, and a transport failure can be ambiguous.
    let (failed,hint,why):(bool,Option<i64>,Option<String>)=c.query_row(
        "SELECT o.status IN ('failed','interrupted') AND o.settlement_seq IS NOT NULL
           AND o.paid_units=0 AND o.cancel_ms IS NULL AND o.attempt_id=a.id AND o.reason IS a.result
           AND a.effect IS 'model' AND a.result NOT IN ('model_capacity','model_throttled'),
           h.retry_at_ms,h.result
         FROM token_market_orders o JOIN token_market_attempts a ON a.order_id=o.id AND a.id=?2
         LEFT JOIN token_market_attempts h ON h.order_id=o.id AND h.retry_at_ms>?3 AND h.retry_at_ms<9223372036854775807
         WHERE o.id=?1 ORDER BY h.retry_at_ms LIMIT 1",
        params![a.order,a.id,ts],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    if failed {
        let mut details = json!({"reason":"seller_failed"});
        if let Some(t) = hint {
            details["retryAfterSeconds"] = json!(1 + (t - ts - 1) / 1000);
        }
        return Ok(availability_error(&a.model, details, false));
    }
    if hint.is_some_and(|t| {
        details["retryAfterSeconds"]
            .as_i64()
            .is_none_or(|s| t - ts < s.saturating_mul(1000))
    }) {
        return Ok(unavailable_until(
            &a.model,
            hint,
            ts,
            why.as_deref().is_some_and(limited),
        ));
    }
    Ok(err)
}

struct Verdict {
    effect: Effect,
    reason: &'static str,
    /// The request certainly did not run, so another pool may take it.
    retry: bool,
    /// Seconds until the seller expects to recover.
    after: i64,
    /// What it says about the account, for the record.
    refusal: Option<failure::Refusal>,
}

// A returned HTTP status alone does not prove that a generation was
// never started. Only explicit refusals (a 429 with a known code, or an account
// turned away at the door) and pre-execution conflicts can move the order to
// another pool. Never forward provider error text.
async fn classify(r: Response, client: bool, sent: bool, deadline: i64) -> Verdict {
    let status = r.status().as_u16();
    let [after, unsent, coded] = [
        "retry-after",
        "x-tokenswitch-upstream-sent",
        "x-tokenswitch-error-code",
    ]
    .map(|name| {
        r.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    });
    let local = r
        .extensions()
        .get::<ClientSignals>()
        .and_then(|v| v.local_code.clone());
    let scope = r
        .headers()
        .get("x-tokenswitch-error-scope")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let prefiltered = status == 403
        && unsent == "0"
        && scope == "provider"
        && coded == "provider_requested_model_filtered";
    let proven = !client || local.is_some() || r.extensions().get::<IngressRejected>().is_some();
    let verdict = |effect, reason, retry, after| Verdict {
        effect,
        reason,
        retry: retry && proven,
        after,
        refusal: None,
    };
    if client
        && r.extensions()
            .get::<crate::request_moderation::feedback::Signal>()
            .is_some()
    {
        return verdict(Effect::Neutral, "invalid_request", false, 0);
    }
    if r.extensions().get::<IngressRejected>().is_some() {
        return verdict(Effect::Neutral, "binding_changed", true, 0);
    }
    if !sent
        && !client
        && let Some(reason) = r.extensions().get::<ScheduleRejected>()
    {
        return verdict(Effect::Neutral, reason.0, true, 0);
    }
    if !client {
        return match status {
            _ if sent => verdict(Effect::Suspect, "outcome_unknown", false, 0),
            400 | 413 | 422 => verdict(Effect::Neutral, "invalid_request", false, 0),
            403 | 409 => verdict(Effect::Neutral, "binding_changed", true, 0),
            429 => verdict(Effect::Share, "share_busy", true, 0),
            _ => verdict(Effect::Client, "supply_unreachable", true, 0),
        };
    }
    // Some HTTP adapters relay the original 4xx JSON without a typed
    // header. Accept exact codes only, never classify free-form messages.
    let mut document = Value::Null;
    if (400..500).contains(&status) || status == 503 {
        let budget = Duration::from_millis((deadline - now()).clamp(0, 1000) as u64);
        if let Ok(Ok(data)) =
            tokio::time::timeout(budget, axum::body::to_bytes(r.into_body(), 65536)).await
        {
            document = serde_json::from_slice(&data).unwrap_or_default();
        }
    }
    let after = failure::recovery_seconds(&document, &after);
    // The Client's own gates say nothing about the upstream account.
    let gate = local.as_deref().and_then(failure::local).is_some()
        || prefiltered
        || coded.ends_with("_concurrency_limit_exceeded");
    let refusal = (!gate)
        .then(|| failure::refusal(status, &document, &coded))
        .flatten();
    // A lost login or a ban needs the seller, a spent quota does not.
    let refused = refusal
        .as_ref()
        .is_some_and(|r| matches!(r.kind, "banned" | "login_lost"));
    // Logins, bans and payment are checked before anything runs, so the next
    // seller can answer. A lost login would otherwise fail a buyer each time
    // its rest is over.
    // A policy refusal goes to nobody else, whatever its status says.
    let turned_away =
        (refused || matches!(status, 401 | 402)) && !failure::policy(&coded, &document);
    let verdict = |effect, reason, retry, after| Verdict {
        refusal: refusal.clone(),
        retry: retry && (proven || turned_away),
        ..verdict(
            effect,
            match reason {
                "account_unavailable" if refused => "account_refused",
                _ => reason,
            },
            retry,
            after,
        )
    };
    if let Some(code) = local.as_deref()
        && let Some((effect, reason)) = failure::local(code)
    {
        // Memory accounting and an upstream capacity shed may also fail
        // after dispatch. They affect health but cannot authorize replay.
        let safe = !matches!(
            code,
            "tokenswitch_request_memory_exhausted" | "tokenswitch_upstream_capacity_shed"
        );
        return verdict(effect, reason, safe, after);
    }
    if local.is_none() && prefiltered {
        return verdict(Effect::Binding, "binding_filtered", true, 0);
    }
    // Compatibility with Clients predating the provenance extension. Their
    // native concurrency refusals have both a typed header and a 409.
    if local.is_none()
        && status == 409
        && coded.ends_with("_concurrency_limit_exceeded")
        && let Some((effect, reason)) = failure::local(&coded)
    {
        return verdict(effect, reason, true, after);
    }
    if crate::models::is_codex_model_denied(status, &document) {
        return verdict(Effect::Denied, "model_denied", true, 0);
    }
    let raw_code = failure::code(&document);
    let code = local.as_deref().unwrap_or(if raw_code.is_empty() {
        &coded
    } else {
        raw_code
    });
    // A generic Client 429 can represent throttling on an arbitrary
    // surface. A body cannot assert that it was an internal admission.
    if code.starts_with("tokenswitch_") && local.is_none() && coded != code {
        return verdict(Effect::Suspect, "outcome_unknown", false, 0);
    }
    // Some suppliers close an account with the code of a bad request. Without
    // a rest the conversations that live there would never leave.
    if refusal.as_ref().is_some_and(|r| r.kind == "banned") {
        return verdict(Effect::Account, "account_unavailable", true, after);
    }
    if let Some((effect, reason)) = failure::provider(code, &document, Some(status)) {
        let retry = match effect {
            Effect::Model => {
                matches!(reason, "model_capacity" | "model_throttled")
                    && matches!(status, 400 | 429)
            }
            Effect::Account | Effect::Denied => (400..500).contains(&status) && status != 408,
            _ => false,
        };
        // The Client passes a 429 on only before any output. With a known
        // code the upstream itself says that it turned the request away.
        let throttled = status == 429
            && !code.starts_with("tokenswitch_")
            && matches!(
                reason,
                "model_throttled" | "model_capacity" | "account_unavailable"
            );
        return Verdict {
            retry: retry && (proven || throttled || turned_away),
            ..verdict(effect, reason, retry, after)
        };
    }
    match status {
        401 | 402 => verdict(Effect::Account, "account_unavailable", true, after),
        429 => verdict(Effect::Throttled, "model_throttled", false, after),
        400 | 413 | 422 => verdict(Effect::Neutral, "invalid_request", false, 0),
        403 | 404 | 409 => verdict(Effect::Suspect, "rejected", false, 0),
        408 | 504 => verdict(Effect::Model, "upstream_timeout", false, after),
        500..=599 => verdict(Effect::Model, "upstream_error", false, after),
        _ => verdict(Effect::Suspect, "outcome_unknown", false, 0),
    }
}

/// An admitted order in this process. Dropping it unsettled means the buyer
/// left before anything was delivered.
struct Running {
    store: crate::store::AppStore,
    id: String,
    token: CancellationToken,
    open: bool,
}
impl Running {
    fn new(store: &crate::store::AppStore, id: &str) -> Self {
        let token = CancellationToken::new();
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned(), token.clone());
        Self {
            store: store.clone(),
            id: id.to_owned(),
            token,
            open: true,
        }
    }
    fn settled(&mut self) {
        self.open = false
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
        if !self.open {
            return;
        }
        let (s, id) = (self.store.clone(), self.id.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let c = s.conn.lock().await;
                if let Err(e) = atomic(&c, |c| {
                    if c.query_row(
                        "SELECT status='active' FROM token_market_orders WHERE id=?1",
                        params![id],
                        |r| r.get::<_, bool>(0),
                    )? {
                        billing::settle_tx(
                            c,
                            &id,
                            Outcome::Interrupted("downstream_closed"),
                            now(),
                        )?;
                    }
                    Ok(())
                }) {
                    tracing::error!(order=%id,error=%e,"token order close failed")
                }
            });
        }
    }
}

async fn stop(
    store: &crate::store::AppStore,
    token: &CancellationToken,
    id: &str,
    deadline: i64,
) -> &'static str {
    loop {
        let wait = Duration::from_millis((deadline - now()).clamp(0, STOP_POLL_MS) as u64);
        if tokio::time::timeout(wait, token.cancelled()).await.is_ok() {
            return "explicit_stop";
        }
        if now() >= deadline {
            return "deadline";
        }
        let c = store.conn.lock().await;
        match c.query_row(
            "SELECT cancel_ms IS NOT NULL FROM token_market_orders WHERE id=?1 AND status='active'",
            params![id],
            |r| r.get::<_, bool>(0),
        ) {
            Ok(true) => return "explicit_stop",
            Ok(false) => {}
            Err(_) => return "unknown",
        }
    }
}

async fn finish(
    store: &crate::store::AppStore,
    a: &Attempt,
    effect: Effect,
    outcome: Outcome<'_>,
    reason: &str,
    http: Option<u16>,
) -> Result<()> {
    let c = store.conn.lock().await;
    let ts = now();
    atomic(&c, |c| {
        scheduler::finish_tx(c, &a.id, effect, reason, http, 0, ts)?;
        billing::settle_tx(c, &a.order, outcome, ts)
    })
}
async fn interrupt(
    store: &crate::store::AppStore,
    a: &Attempt,
    reason: &'static str,
) -> Result<()> {
    let (effect, outcome) = match reason {
        // The stop settles the order itself, so this only covers a race.
        "explicit_stop" => (Effect::Neutral, Outcome::Interrupted("unconfirmed_stop")),
        "stream_error" | "invalid_response_body" | "deadline" => {
            (Effect::Model, Outcome::Interrupted(reason))
        }
        _ => (Effect::Neutral, Outcome::Interrupted(reason)),
    };
    finish(store, a, effect, outcome, reason, Some(200)).await
}

async fn delivered(
    store: &crate::store::AppStore,
    a: &Attempt,
    obs: &delivery::Observer,
    comparison: usage_check::Input,
) -> Result<()> {
    if let Err(reason) = obs.evidence() {
        let c = store.conn.lock().await;
        let ts = now();
        return atomic(&c, |c| {
            scheduler::finish_tx(
                c,
                &a.id,
                obs.failure_effect(),
                reason,
                Some(200),
                obs.retry_at_ms,
                ts,
            )?;
            billing::settle_tx(c, &a.order, Outcome::Interrupted(reason), ts)
        });
    }
    let c = store.conn.lock().await;
    let ts = now();
    atomic(&c, |c| {
        if billing::expire_tx(c, &a.order, ts)? {
            return Ok(());
        }
        if c.execute("UPDATE token_market_orders SET status='awaiting_usage',completed_ms=?2,deadline_ms=?2+300000
            WHERE id=?1 AND attempt_id=?3 AND status='active'",params![a.order,ts,a.id])?==0{return Ok(())}
        // A buffered answer yields here. Delivery wakes the queue under
        // the same admission lock, so a waiter sees both changes together.
        if a.recovering && obs.usable && obs.matches_execution(&a.model) {
            scheduler::yield_probe(c, a)?;
        }
        evidence::deliver(c, a, obs, ts)?;
        if let Err(error) = comparison.record_order(c, a, obs, ts) {
            tracing::warn!(%error,"order comparison unavailable");
        }
        Ok(())
    })
}

/// Forward the stream and keep reading until the upstream has answered for
/// it. A buyer who hangs up holding the complete text still pays for it.
fn relay(
    store: crate::store::AppStore,
    mut a: Attempt,
    mut response: Response,
    guard: Running,
    deadline: i64,
    comparison: usage_check::Input,
) -> Response {
    let mut delivery = response
        .extensions_mut()
        .remove::<crate::proxy_stream::DeliveryOutput>();
    let mut input = response.into_body().into_data_stream();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Bytes>(2);
    crate::shutdown::spawn(async move {
        let mut guard = guard;
        let mut obs = delivery::Observer::new(a.offer.binding.api);
        // The stop check needs its own task. In this one it could queue for the
        // database and then not be polled while the loop queues behind it. The
        // lock would pass to the check and never come back.
        let mut stopping = AbortOnDropHandle::new(tokio::spawn({
            let (store, token, order) = (store.clone(), guard.token.clone(), a.order.clone());
            async move { stop(&store, &token, &order, deadline).await }
        }));
        let lifetime = tokio::time::sleep(Duration::from_millis((deadline - now()).max(0) as u64));
        tokio::pin!(lifetime);
        let closing = tokio::time::sleep(CLOSE_GRACE);
        tokio::pin!(closing);
        let draining = tokio::time::sleep(DRAIN_LIMIT);
        tokio::pin!(draining);
        let mut cancelling = false;
        let mut checkpoint = 0;
        let mut disproved = false;
        // Set once the buyer stopped reading.
        let mut gone: Option<&'static str> = None;
        let result = loop {
            let item = tokio::select! {
                biased;
                _=&mut lifetime, if !obs.completed()=>break interrupt(&store,&a,"deadline").await,
                _=&mut closing, if obs.terminal_seen()=>break delivered(&store,&a,&obs,comparison).await,
                reason=&mut stopping, if !cancelling && !obs.terminal_seen()=>{
                    let reason=reason.unwrap_or("unknown");
                    if reason!="explicit_stop"{break interrupt(&store,&a,reason).await}
                    // The upstream may already have a terminal, EOF or an
                    // error queued when the stop arrives. Poll once without
                    // waiting or starving cancellation on a hot stream.
                    cancelling=true;
                    continue
                }
                _=tx.closed(), if gone.is_none() && !cancelling && !obs.terminal_seen()=>{
                    if obs.answer()==0{break interrupt(&store,&a,"downstream_closed").await}
                    gone=Some("downstream_closed");
                    draining.as_mut().reset(tokio::time::Instant::now()+DRAIN_LIMIT);
                    continue
                }
                _=&mut draining, if gone.is_some() && !obs.terminal_seen()=>{
                    break interrupt(&store,&a,gone.unwrap_or("downstream_closed")).await
                }
                data=input.next()=>data,
                _=std::future::ready(()), if cancelling && !obs.terminal_seen()=>break interrupt(&store,&a,"explicit_stop").await,
            };
            let bytes = match item {
                None => break delivered(&store, &a, &obs, comparison).await,
                Some(Err(_)) => break interrupt(&store, &a, "stream_error").await,
                Some(Ok(bytes)) => bytes,
            };
            let terminal_sent = obs.terminal_seen();
            let answered = obs.answer();
            let prior = obs.search.value();
            let bytes = if let Some(output) = &mut delivery {
                output.forward(bytes, |raw| obs.push(raw))
            } else {
                obs.push(&bytes);
                bytes
            };
            let searched = a.offer.search.is_some() && obs.search.value() > prior;
            if !obs.terminal_seen() && !obs.matches_execution(&a.model) {
                // A conflicting execution declaration also invalidates a
                // prior partial measurement. Never use a comparable order.
                break interrupt(&store, &a, "execution_mismatch").await;
            }
            if obs.terminal_seen() && !terminal_sent {
                closing
                    .as_mut()
                    .reset(tokio::time::Instant::now() + CLOSE_GRACE);
            }
            if cancelling && !obs.terminal_seen() {
                break interrupt(&store, &a, "explicit_stop").await;
            }
            let grown = obs.answer() > answered;
            if a.recovering
                && grown
                && obs.matches_execution(&a.model)
                && (!obs.terminal_seen() || obs.evidence().is_ok())
            {
                a.recovering = false;
                // Await this write directly, outside select. Autocommit and
                // release the lock before waking a fresh admission.
                let released = scheduler::yield_probe(&*store.conn.lock().await, &a);
                match released {
                    Ok(true) => queue::QUEUE.released(&a.model),
                    Ok(false) => {}
                    Err(e) => tracing::warn!(error=%e,"market probe release deferred"),
                }
            }
            if !terminal_sent && obs.terminal_seen() {
                let c = store.conn.lock().await;
                match c.execute("UPDATE token_market_contracts SET candidate_ms=?2 WHERE order_id=?1 AND candidate_ms IS NULL AND stop_json IS NULL
                 AND EXISTS(SELECT 1 FROM token_market_orders WHERE id=?1 AND status='active' AND attempt_id=?3 AND cancel_ms IS NULL)",params![a.order,now(),a.id]){
                    Ok(1)=>{},
                    Ok(_)=>break Ok(()),
                    Err(e)=>break Err(e.into())
                }
            }
            if let Some(reason) = gone {
                // There was more to say, so the buyer did not get it all.
                if grown {
                    break interrupt(&store, &a, reason).await;
                }
                continue;
            }
            // Once a terminal is delivered, ignore a closed socket but keep
            // reading to reject contradictory or broken frames.
            if terminal_sent && tx.is_closed() {
                continue;
            }
            let budget = Duration::from_millis((deadline - now()).clamp(0, 30_000) as u64);
            let failure = match tokio::time::timeout(budget, tx.send(bytes)).await {
                Ok(Ok(())) => {
                    // A stop charges what was recorded last. Being a second
                    // behind favors the buyer and spares the one database.
                    if !obs.terminal_seen()
                        && (searched
                            || (grown
                                && (answered == 0
                                    || obs.invalid_partial != disproved
                                    || now() - checkpoint >= CHECKPOINT_MS)))
                    {
                        let c = store.conn.lock().await;
                        checkpoint = now();
                        disproved = obs.invalid_partial;
                        if let Err(e) = atomic(&c, |c| {
                            if searched {
                                obs.search.record(c, &a)?;
                            }
                            if answered == 0 {
                                c.execute("UPDATE token_market_attempts SET output_ms=?2 WHERE id=?1 AND finished_ms IS NULL AND output_ms IS NULL",params![a.id,checkpoint])?;
                            }
                            c.execute("UPDATE token_market_contracts SET output_estimate=?2,measured=?3 WHERE order_id=?1 AND stop_json IS NULL",
                          params![a.order,obs.output_estimate(),if obs.invalid_partial{Some("null".to_owned())}else{obs.measured().as_ref().map(encode).transpose()?}])?;
                            Ok(())
                        }) {
                            break Err(e);
                        }
                    }
                    continue;
                }
                Ok(Err(_)) => "downstream_closed",
                Err(_) => "downstream_stalled",
            };
            if terminal_sent {
                continue;
            }
            if grown || answered == 0 {
                break interrupt(&store, &a, failure).await;
            }
            // Only the ending was not taken. The text itself was.
            gone = Some(failure);
            draining
                .as_mut()
                .reset(tokio::time::Instant::now() + DRAIN_LIMIT);
        };
        match result {
            Ok(()) => guard.settled(),
            Err(e) => tracing::error!(order=%a.order,error=%e,"market stream settlement failed"),
        }
    });
    ([(header::CONTENT_TYPE,"text/event-stream"),(header::CACHE_CONTROL,"no-store")],
        Body::from_stream(async_stream::stream!{while let Some(chunk)=rx.recv().await{yield Ok::<_,std::io::Error>(chunk)}})).into_response()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::token_market::tests as fixtures;

    pub(in crate::token_market) fn paid_dispatch(
        state: &ServerState,
        c: &Connection,
        raw: &str,
        a: &Attempt,
        deadline: i64,
    ) -> Dispatch {
        let b = principal(c, &state.store.token_market_keys, raw, &hash(raw))
            .unwrap()
            .unwrap();
        let binding = &a.offer.binding;
        Dispatch {
            api: Api::Responses,
            stream: false,
            window: a.offer.window,
            attempt: a.id.clone(),
            share: a.offer.share.clone(),
            installation: binding.installation.clone(),
            email: binding.email.clone(),
            buyer: b.uid.clone(),
            buyer_email: b.email.clone(),
            principal: b,
            origin: ClientMetadata {
                ip: None,
                country_code: None,
            },
            slow: false,
            sent: Arc::default(),
            context: crate::ingress_context::TokenMarketContext {
                execution_version: Some(3),
                admission: binding.admission.clone(),
                order_id: a.order.clone(),
                buyer_scope: "test".into(),
                model: a.model.clone(),
                provider_id: binding.provider.clone(),
                provider_type: binding.provider_type.clone(),
                app: binding.api.app().into(),
                pool: a.offer.pool.clone(),
                config_revision: binding.revision,
                grant_revision: binding.grant_revision,
                expires_at_ms: a.offer.window.deadline(deadline).min(
                    binding
                        .admission
                        .as_ref()
                        .and_then(|a| a.valid_until)
                        .unwrap_or(i64::MAX),
                ),
            },
        }
    }

    pub(super) fn market_state() -> ServerState {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        proxy_test_state(&proxy_test_config("market-key"), Arc::default())
    }

    pub(crate) async fn issue(state: &ServerState) -> (String, String) {
        let c = state.store.conn.lock().await;
        auth::test_session(&c, "buyer");
        let rules = serde_json::from_value(json!({"label":"test","limitPeriod":"day"})).unwrap();
        keys::create_tx(&c, &state.store.token_market_keys, "buyer", rules, now()).unwrap()
    }

    async fn models(state: &ServerState, key: &str) -> Response {
        let req = Request::builder()
            .uri("/v1/models")
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap();
        handle(state.clone(), req).await
    }

    pub(super) async fn payload(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn live_order() -> (ServerState, Attempt) {
        let state = market_state();
        let a = {
            let mut c = state.store.conn.lock().await;
            *c = fixtures::memory(500);
            fixtures::live_attempt(&c)
        };
        (state, a)
    }

    fn test_entry(state: &ServerState) -> keep_open::Entry {
        keep_open::Entry::buyer(state, &HeaderMap::new(), tokio::time::Instant::now(), true)
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_either_side_of_200_releases_hold_and_seller() {
        for committed in [false, true] {
            let (state, a) = live_order().await;
            let order = a.order.clone();
            let store = state.store.clone();
            let mut call = test_entry(&state).run(move |progress| {
                Box::pin(async move {
                    let _guard = Running::new(&store, &a.order);
                    progress.unwrap().admit(keep_open::Order::new(
                        Api::Responses,
                        false,
                        &a.order,
                        String::new(),
                        &a.model,
                    ));
                    std::future::pending().await
                })
            });
            assert!(futures_util::poll!(&mut call).is_pending());
            if committed {
                let r = call.await.unwrap();
                assert_eq!(r.status(), 200);
                drop(r);
            } else {
                tokio::time::advance(Duration::from_secs(89)).await;
                drop(call);
            }
            assert!(!RUNNING.lock().unwrap().contains_key(&order));
            tokio::task::yield_now().await;
            let c = state.store.conn.lock().await;
            let closed:bool=c.query_row("SELECT status='interrupted' AND reason='downstream_closed' AND paid_units=0
                AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE order_id=?1 AND finished_ms IS NULL)
                FROM token_market_orders WHERE id=?1",params![order],|r|r.get(0)).unwrap();
            assert!(closed);
            assert_eq!(
                crate::market_wallet::wallet_snapshot_tx(&c, "b")
                    .unwrap()
                    .held_units,
                0
            );
            drop(c);
            let _ = std::fs::remove_file(&state.config.database.path);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn late_results_use_one_order_and_only_real_success_captures_the_hold() {
        use crate::market_wallet::wallet_snapshot_tx;
        for status in [200, 429, 502] {
            let (state, mut a) = live_order().await;
            let before = wallet_snapshot_tx(&*state.store.conn.lock().await, "b").unwrap();
            let order = a.order.clone();
            let store = state.store.clone();
            let generation = state.dashboard_cache.generation();
            let r=test_entry(&state).run(move |progress| Box::pin(async move {
                let mut guard=Running::new(&store,&a.order);
                progress.unwrap().admit(keep_open::Order::new(Api::Responses,false,&a.order,String::new(),&a.model));
                tokio::time::sleep(Duration::from_secs(100)).await;
                if status!=200 {
                    let error=reply(status,"rate_limit_exceeded",json!({"message":"private upstream"}));
                    let verdict=classify(error,true,true,now()+2000).await;
                    let c=store.conn.lock().await;
                    scheduler::finish_tx(&c,&a.id,verdict.effect,verdict.reason,Some(status),0,now())?;
                    if !verdict.retry {
                        billing::settle_tx(&c,&a.order,Outcome::Failed(verdict.reason),now())?;
                        guard.settled();
                        return Ok(inactive().into_response());
                    }
                    let mut other=a.offer.clone();
                    other.pool="other".into();
                    other.share="other".into();
                    a=scheduler::allocate_tx(&c,&a.order,&[other],None,now(),&|_| Ok(true))?;
                    c.execute("UPDATE token_market_attempts SET dispatched_ms=?2 WHERE id=?1",params![a.id,now()])?;
                }
                let data=json!({"status":"completed","model":a.model,"output":[{"type":"message","content":[{"text":"ok"}]}],
                    "usage":{"input_tokens":10000,"input_tokens_details":{"cached_tokens":8000},"output_tokens":1000}});
                let mut obs=delivery::Observer::new(Api::Responses);
                assert!(obs.document(data.to_string().as_bytes()));
                delivered(&store,&a,&obs,usage_check::Input::new(&json!({}))).await?;
                guard.settled();
                let c=store.conn.lock().await;
                fixtures::receipt(&c,&a,1,1000,now());
                evidence::settle(&c,&a.order,now()+900_000)?;
                Ok(Json(data).into_response())
            })).await.unwrap();
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()["x-tokenswitch-order-id"], order);
            assert_eq!(state.dashboard_cache.generation(), generation);
            let v = payload(r).await;
            let success = status != 502;
            assert_eq!(v["status"] == "completed", success);
            assert_eq!(
                state.dashboard_cache.generation(),
                generation + u64::from(success)
            );
            let c = state.store.conn.lock().await;
            let (paid,attempts,settlements):(i64,i64,i64)=c.query_row(
                "SELECT paid_units,(SELECT count(*) FROM token_market_attempts),
                (SELECT count(*) FROM token_market_audit WHERE action='settle') FROM token_market_orders WHERE id=?1",
                params![order],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert_eq!(attempts, if status == 429 { 2 } else { 1 });
            assert_eq!(settlements, 1);
            assert_eq!(paid > 0, success);
            let after = wallet_snapshot_tx(&c, "b").unwrap();
            assert_eq!(before.posted_units - after.posted_units, paid);
            assert_eq!(after.held_units, 0);
            drop(c);
            let _ = std::fs::remove_file(&state.config.database.path);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn delivery_responses_stream_break_preserves_order_and_seller_cooldown() {
        const CLIENT: &str = "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"object\":\"response\",\"status\":\"failed\",\"error\":{\"type\":\"upstream_error\",\"code\":\"upstream_stream_break\",\"message\":\"upstream stream error: error decoding response body\",\"status\":502}}}\n\n";
        const OLD_RESET: &str = "event: error\ndata: {\"code\":\"router_upstream_stream_failed\",\"message\":\"upstream response stream failed\",\"param\":null,\"type\":\"error\"}\n\n";
        for answered in [false, true] {
            let mut results = Vec::new();
            for current in [false, true] {
                let state = market_state();
                let store = &state.store;
                *store.conn.lock().await = fixtures::memory(500);
                let mut turns = Vec::new();
                // Two consecutive faults exercise both the first strike and the actual rest.
                for (i, old) in [CLIENT, OLD_RESET].into_iter().enumerate() {
                    let a = fixtures::live_attempt(&*store.conn.lock().await);
                    let id = a.order.clone();
                    let snapshot = format!("{}-2026-12-30", a.model);
                    let mut chunks = vec![Ok(Bytes::from(format!(
                        "data: {}\n\n",
                        json!({
                            "type":"response.created","response":{"id":"resp_a","model":snapshot,"created_at":123}
                        })
                    )))];
                    if answered {
                        chunks.push(Ok(Bytes::from_static(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n")));
                    }
                    chunks.push(if current && i == 1 {
                        Err(std::io::Error::other("reset"))
                    } else {
                        Ok(Bytes::from_static(old.as_bytes()))
                    });
                    let upstream = futures_util::stream::iter(chunks);
                    let body = if current {
                        crate::proxy::tests::responses_reply(upstream, &a.model, true)
                    } else {
                        Response::new(Body::from_stream(upstream))
                    };
                    let r = relay(
                        store.clone(),
                        a,
                        body,
                        Running::new(store, &id),
                        now() + 600_000,
                        usage_check::Input::new(&json!({})),
                    );
                    let raw = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
                    if current {
                        let line = std::str::from_utf8(&raw)
                            .unwrap()
                            .lines()
                            .filter_map(|l| l.strip_prefix("data: "))
                            .next_back()
                            .unwrap();
                        let v: Value = serde_json::from_str(line).unwrap();
                        assert_eq!(v["type"], "response.failed");
                        assert_eq!(v["response"]["model"], snapshot);
                        assert_eq!(v["response"]["output"], json!([]));
                    }
                    let c = store.conn.lock().await;
                    let order: (String,String,i64,i64,bool) = c.query_row(
                        "SELECT o.status,o.reason,o.due_units,o.paid_units,a.output_ms IS NOT NULL
                        FROM token_market_orders o JOIN token_market_attempts a ON o.attempt_id=a.id WHERE o.id=?1",
                        params![id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
                    let cooldown: (i64,i64,i64,String) = c.query_row(
                        "SELECT failures,suspects,max(until_ms-touched_ms,0),reason FROM token_market_circuits WHERE scope LIKE 'model/%'",
                        [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
                    assert_eq!(
                        order,
                        (
                            "interrupted".into(),
                            "incomplete_response".into(),
                            0,
                            0,
                            answered
                        )
                    );
                    assert_eq!(cooldown.2, if i == 0 { 0 } else { 60_000 });
                    turns.push((order, cooldown));
                }
                results.push(turns);
                let _ = std::fs::remove_file(&state.config.database.path);
            }
            assert_eq!(results[0], results[1]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn comments_do_not_move_first_text_usage_or_the_upstream_idle_timeout() {
        let mut observations = Vec::new();
        for comments in [false, true] {
            let (state, a) = live_order().await;
            let store = state.store.clone();
            let id = a.order.clone();
            let entry = if comments {
                test_entry(&state)
            } else {
                keep_open::Entry::Share
            };
            let text = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"a\",\"output_index\":0,\"delta\":\"hi\"}\n\n";
            let upstream = Body::from_stream(async_stream::stream! {
                tokio::time::sleep(Duration::from_secs(21)).await;
                yield Ok(Bytes::from_static(text.as_bytes()));
                tokio::time::sleep(Duration::from_secs(35)).await;
                yield Err(std::io::Error::other("upstream idle"));
            });
            let start = tokio::time::Instant::now();
            let r = entry
                .run(move |progress| {
                    Box::pin(async move {
                        if let Some(p) = progress {
                            p.admit(keep_open::Order::new(
                                Api::Responses,
                                true,
                                &a.order,
                                String::new(),
                                &a.model,
                            ));
                        }
                        let guard = Running::new(&store, &a.order);
                        Ok(relay(
                            store,
                            a,
                            Response::new(upstream),
                            guard,
                            now() + 600_000,
                            usage_check::Input::new(&json!({})),
                        ))
                    })
                })
                .await
                .unwrap();
            let mut body = r.into_body().into_data_stream();
            let checkpoint = |c: &Connection| {
                c.query_row(
                "SELECT output_ms IS NOT NULL,output_estimate,measured FROM token_market_attempts
                 JOIN token_market_contracts USING(order_id) WHERE order_id=?1",params![id],
                |r| Ok((r.get::<_,bool>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<String>>(2)?))).unwrap()
            };
            if comments {
                assert_eq!(body.next().await.unwrap().unwrap(), ": keepalive\n\n");
                assert_eq!(
                    checkpoint(&*state.store.conn.lock().await),
                    (false, 0, None)
                );
            }
            assert_eq!(body.next().await.unwrap().unwrap(), text);
            assert_eq!(start.elapsed().as_secs(), 21);
            let measured = checkpoint(&*state.store.conn.lock().await);
            assert!(measured.0 && measured.1 > 0);
            if comments {
                for _ in 0..2 {
                    assert_eq!(body.next().await.unwrap().unwrap(), ": keepalive\n\n");
                }
            }
            assert!(body.next().await.is_none());
            assert_eq!(start.elapsed().as_secs(), 56);
            let c = state.store.conn.lock().await;
            assert_eq!(checkpoint(&c), measured);
            observations.push(measured);
            let interrupted:bool=c.query_row(
                "SELECT reason='stream_error' AND paid_units=0 FROM token_market_orders WHERE id=?1",
                params![id],|r|r.get(0)).unwrap();
            assert!(interrupted);
            drop(c);
            let _ = std::fs::remove_file(&state.config.database.path);
        }
        assert_eq!(observations[0], observations[1]);
    }

    #[tokio::test(start_paused = true)]
    async fn only_first_answer_wakes_the_queue_and_a_later_stream_error_still_counts() {
        use futures_util::FutureExt;
        let state = market_state();
        let store = &state.store;
        let model = "stream-probe";
        let a = {
            let mut c = store.conn.lock().await;
            *c = fixtures::memory(500);
            fixtures::recovery_order(&c, model)
        };
        let offers = [a.offer.clone()];
        let order = a.order.clone();
        let admit = |c: &Connection| fixtures::queue_admit(c, model, &offers, now());
        assert_eq!(
            refusal_reason(&admit(&*store.conn.lock().await).unwrap_err()),
            "market_busy"
        );
        let ticket = queue::QUEUE
            .join(&Default::default(), "b", model, 90_000)
            .unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(1);
        let input = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async {
            rx.recv().await.map(|item| (item, rx))
        }));
        let mut stream = relay(
            store.clone(),
            a,
            Response::new(input),
            Running::new(store, &order),
            now() + 600_000,
            usage_check::Input::new(&json!({})),
        )
        .into_body()
        .into_data_stream();
        for frame in [
            ": keepalive\n\n",
            "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"why\"}\n\n",
        ] {
            tx.send(Ok(Bytes::from_static(frame.as_bytes())))
                .await
                .unwrap();
            assert_eq!(stream.next().await.unwrap().unwrap(), frame);
            assert_eq!(ticket.wait().now_or_never(), None);
        }
        let text = Bytes::from_static(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        );
        tx.send(Ok(text.clone())).await.unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap(), text);
        assert_eq!(ticket.wait().now_or_never(), Some(true));
        let next = admit(&*store.conn.lock().await).unwrap();
        assert!(next.recovering);
        tx.send(Ok(text.clone())).await.unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap(), text);
        assert_eq!(ticket.wait().now_or_never(), None);
        drop(ticket);
        tx.send(Err(std::io::Error::other("lost stream")))
            .await
            .unwrap();
        assert!(stream.next().await.is_none());
        let c = store.conn.lock().await;
        let until = scheduler::load(&c, &offers[0], model, now()).unwrap().until;
        assert!(until > now());
        scheduler::finish_tx(
            &c,
            &next.id,
            Effect::Success,
            "completed",
            Some(200),
            0,
            now(),
        )
        .unwrap();
        assert_eq!(
            scheduler::load(&c, &offers[0], model, now()).unwrap().until,
            until
        );
        drop(c);
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn a_buffered_probe_reopens_before_verification_and_settles_once() {
        let state = market_state();
        let store = &state.store;
        let model = "buffered-probe";
        let a = {
            let mut c = store.conn.lock().await;
            *c = fixtures::memory(500);
            fixtures::recovery_order(&c, model)
        };
        let mut obs = delivery::Observer::default();
        let data = json!({"status":"completed","model":model,"output":[{"type":"message","content":[{"text":"ok"}]}],
           "usage":{"input_tokens":10000,"input_tokens_details":{"cached_tokens":8000},"output_tokens":1000}});
        assert!(obs.document(data.to_string().as_bytes()));
        delivered(store, &a, &obs, usage_check::Input::new(&json!({})))
            .await
            .unwrap();
        let c = store.conn.lock().await;
        let next = fixtures::queue_admit(&c, model, std::slice::from_ref(&a.offer), now()).unwrap();
        assert!(next.recovering);
        fixtures::receipt(&c, &a, 1, 1000, now());
        for _ in 0..2 {
            atomic(&c, |c| evidence::settle(c, &a.order, now() + 300_001)).unwrap();
        }
        let state_after: (i64, i64) = c
            .query_row(
                "SELECT paid_units,
            (SELECT count(*) FROM token_market_audit WHERE action='settle' AND subject=?1)
            FROM token_market_orders WHERE id=?1",
                params![a.order],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(state_after.0 > 0);
        assert_eq!(state_after.1, 1);
        scheduler::finish_tx(
            &c,
            &next.id,
            Effect::Model,
            "stream_error",
            Some(200),
            0,
            now(),
        )
        .unwrap();
        assert_eq!(
            c.query_row(
                "SELECT failures+suspects FROM token_market_circuits WHERE scope LIKE 'model/%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert!(!scheduler::load(&c, &a.offer, model, now()).unwrap().busy);
        billing::settle_tx(&c, &next.order, Outcome::Failed("stream_error"), now()).unwrap();
        assert_eq!(
            crate::market_wallet::wallet_snapshot_tx(&c, "b")
                .unwrap()
                .held_units,
            0
        );
        drop(c);
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_stream_never_leaves_the_database_locked() {
        let state = market_state();
        let store = &state.store;
        let a = {
            let mut c = store.conn.lock().await;
            *c = fixtures::memory(500);
            fixtures::strict_attempt(&c)
        };
        let id = a.order.clone();
        let (upstream, rx) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(1);
        let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async {
            rx.recv().await.map(|item| (item, rx))
        }));
        let _response = relay(
            store.clone(),
            a,
            Response::new(body),
            Running::new(store, &id),
            now() + 600_000,
            usage_check::Input::new(&json!({})),
        );
        // The stop check waits for a busy database, and then so does the text.
        let busy = store.conn.lock().await;
        tokio::time::sleep(Duration::from_millis(STOP_POLL_MS as u64 + 100)).await;
        let text = json!({"type":"response.output_text.delta","item_id":"a","output_index":0,"delta":"hi"});
        upstream
            .send(Ok(Bytes::from(format!("data: {text}\n\n"))))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(busy);
        let c = tokio::time::timeout(Duration::from_secs(30), store.conn.lock())
            .await
            .expect("the database is free again");
        let first_output: Option<i64> = c
            .query_row(
                "SELECT output_ms FROM token_market_attempts WHERE order_id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(first_output.is_some(), "the text was recorded");
        drop(c);
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn recently_used_market_key_bypasses_exhausted_bucket_and_new_key_retries() {
        let state = market_state();
        let (_, known) = issue(&state).await;
        let (_, fresh) = issue(&state).await;
        assert_eq!(models(&state, &known).await.status(), StatusCode::OK);
        tokio::time::pause();
        for i in 0..40 {
            let response = models(&state, &format!("tm_live_wrong_{i}")).await;
            assert_eq!(
                response.status(),
                if i < 20 {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::TOO_MANY_REQUESTS
                }
            );
        }
        assert_eq!(models(&state, &known).await.status(), StatusCode::OK);
        let limited = models(&state, &fresh).await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.headers()[header::RETRY_AFTER], "3");
        let json = payload(limited).await;
        assert_eq!(json["code"], "api_key_attempts_limited");
        assert_eq!(json["error"]["type"], "rate_limit_error");
        tokio::time::advance(Duration::from_secs(3)).await;
        assert_eq!(models(&state, &fresh).await.status(), StatusCode::OK);
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn a_key_sent_to_the_wrong_address_still_works_at_its_own() {
        let state = market_state();
        let (_, key) = issue(&state).await;
        let req = Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("host", format!("api.{}", state.config.tunnel_domain))
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::from(r#"{"model":"gpt-5"}"#))
            .unwrap();
        let peer = SocketAddr::from(([0, 0, 0, 0], 0));
        let refused = crate::proxy::user_model_proxy_handler(
            axum::extract::State(state.clone()),
            ConnectInfo(peer),
            req,
        )
        .await;
        assert_eq!(
            refused.headers()["x-tokenswitch-error-code"],
            "api_key_wrong_type"
        );
        // Account keys sent here cost nothing, however many there are.
        for i in 0..40 {
            assert_eq!(
                models(&state, &format!("ccrt_{i}")).await.headers()["x-tokenswitch-error-code"],
                "api_key_wrong_type"
            );
        }
        assert_eq!(models(&state, &key).await.status(), StatusCode::OK);
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn market_recognizes_only_the_exact_revoked_secret() {
        let state = market_state();
        let (id, old) = issue(&state).await;
        assert_eq!(models(&state, &old).await.status(), StatusCode::OK);
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE token_market_keys SET revoked_ms=?2 WHERE id=?1",
                params![id, now()],
            )
            .unwrap();
        let altered = format!("{old}x");
        for (headers, code) in [
            (vec![], "api_key_missing"),
            (vec![("x-api-key", "ccrt_fixture")], "api_key_wrong_type"),
            (vec![("x-api-key", "ccsk_fixture")], "api_key_wrong_type"),
            (
                vec![
                    ("x-api-key", old.as_str()),
                    ("authorization", "Bearer other"),
                ],
                "api_key_ambiguous",
            ),
            (
                vec![("x-api-key", "one"), ("x-api-key", "two")],
                "api_key_ambiguous",
            ),
            (vec![("x-goog-api-key", old.as_str())], "api_key_revoked"),
            (vec![("x-api-key", altered.as_str())], "api_key_invalid"),
        ] {
            let mut request = Request::builder().uri("/v1/messages").method("POST");
            for (name, value) in headers {
                request = request.header(name, value);
            }
            let response = handle(state.clone(), request.body(Body::empty()).unwrap()).await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(response.headers()["x-tokenswitch-error-code"], code);
            let json = payload(response).await;
            assert_eq!(json["code"], code);
            assert_eq!(json["type"], "error");
            assert_eq!(json["error"]["type"], "authentication_error");
            assert_eq!(json["error"]["message"], json["message"]);
            if code != "api_key_ambiguous" {
                assert!(
                    json["message"]
                        .as_str()
                        .unwrap()
                        .ends_with("http://router.test/token-market/")
                );
            }
            assert!(!json.to_string().contains(&old));
        }
        let (_, fresh) = issue(&state).await;
        for _ in 0..300 {
            assert_eq!(
                models(&state, &old).await.status(),
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(models(&state, &fresh).await.status(), StatusCode::OK);
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn secret_refusal_precedes_market_admission_and_order_creation() {
        let state = market_state();
        let (_, key) = issue(&state).await;
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "INSERT INTO secret_protection(user_id,block) VALUES('buyer',1)",
                [],
            )
            .unwrap();
        let raw = format!("ghp_{}", "a1b2".repeat(9));
        let body =
            json!({"model":"sample","messages":[{"role":"user","content":raw}],"max_tokens":16});
        let req = Request::builder()
            .uri("/v1/chat/completions")
            .method("POST")
            .header("x-api-key", key)
            .body(Body::from(body.to_string()))
            .unwrap();
        let r = handle(state.clone(), req).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert!(!r.headers().contains_key("x-tokenswitch-order-id"));
        let error = payload(r).await;
        assert_eq!(error["code"], "secret_detected");
        assert!(!error.to_string().contains(&raw));
        let c = state.store.conn.lock().await;
        for sql in [
            "SELECT COUNT(*) FROM token_market_orders",
            "SELECT COUNT(*) FROM secret_exposures",
        ] {
            assert_eq!(c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn search_only_requests_stop_before_admission_on_every_api() {
        let state = market_state();
        let (id, key) = issue(&state).await;
        state
            .store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE token_market_keys SET allow_web_search=0 WHERE id=?1",
                params![id],
            )
            .unwrap();
        let messages = json!({"model":"m","max_tokens":16,
            "messages":[{"role":"user","content":"find it"}],
            "tools":[{"type":"web_search_20250305","name":"web_search"}]});
        let responses = json!({"model":"m","input":"find it","stream":true,
            "tools":[{"type":"web_search_preview"}]});
        let mut forced_messages = messages.clone();
        forced_messages["tool_choice"] = json!({"type":"tool","name":"web_search"});
        let mut forced_responses = responses.clone();
        forced_responses["tool_choice"] = json!({"type":"web_search_preview"});
        let chat = json!({"model":"m","web_search_options":{},
            "messages":[{"role":"user","content":"find it"}]});
        let gemini = json!({"tools":[{"google_search":{}}],
            "contents":[{"role":"user","parts":[{"text":"find it"}]}]});
        for (api, body, language) in [
            (Api::Messages, messages, "zh-CN,en"),
            (Api::Messages, forced_messages, "en"),
            (Api::Responses, responses, "en"),
            (Api::Responses, forced_responses, "zh-CN,en"),
            (Api::Chat, chat, "en"),
            (Api::Gemini, gemini, "zh-CN,en"),
        ] {
            let request = Request::builder()
                .uri(api.path("m", false))
                .method("POST")
                .header("x-api-key", &key)
                .header(header::ACCEPT_LANGUAGE, language)
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = handle(state.clone(), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{api:?}");
            assert!(!response.headers().contains_key("x-tokenswitch-order-id"));
            assert!(!response.headers().contains_key(header::RETRY_AFTER));
            let error = payload(response).await;
            let message = if language == "en" {
                "Web search is unavailable for this request. You were not charged."
            } else {
                "这个请求无法联网搜索，本次未收费。"
            };
            assert_eq!(error["code"], "token_market_search_unavailable");
            if matches!(api, Api::Messages | Api::Responses) {
                assert!(
                    error["message"]
                        .as_str()
                        .unwrap()
                        .contains("?view=keys&edit=")
                );
            } else {
                assert_eq!(error["message"], message);
            }
            assert_eq!(error["error"]["message"], error["message"]);
            if api == Api::Gemini {
                assert_eq!(error["error"]["code"], 400);
                assert_eq!(error["error"]["status"], "INVALID_ARGUMENT");
            } else {
                assert_eq!(error["error"]["code"], error["code"]);
                assert_eq!(error["error"]["type"], "invalid_request_error");
                if api == Api::Messages {
                    assert_eq!(error["type"], "error");
                }
            }
        }
        assert_no_search_purchase(&state).await;
    }

    #[tokio::test]
    async fn search_denied_before_supply_lookup_keeps_the_trial_explanation() {
        let state = market_state();
        let (id, key) = issue(&state).await;
        {
            let c = state.store.conn.lock().await;
            c.execute("UPDATE token_market_settings SET enabled=1", [])
                .unwrap();
            c.execute(
                "UPDATE token_market_keys SET allow_web_search=0 WHERE id=?1",
                params![id],
            )
            .unwrap();
        }
        let req = Request::builder()
            .uri("/v1/responses")
            .method("POST")
            .header("x-api-key", &key)
            .header(header::ACCEPT_LANGUAGE, "zh-CN")
            .body(Body::from(
                r#"{"model":"m","input":"find it","tools":[{"type":"web_search"}]}"#,
            ))
            .unwrap();
        let response = handle(state.clone(), req).await;
        assert_eq!(response.status(), 402);
        let body = payload(response).await;
        assert_eq!(body["code"], "token_market_balance_low");
        assert_eq!(body["details"]["trial"], Value::Null);
        assert_eq!(body["details"]["trialSearchExcluded"], true);
        assert_eq!(
            body["message"],
            "免费试用不含联网搜索。充值 $0.10 以上就能继续用。"
        );
        assert_no_search_purchase(&state).await;
    }

    #[tokio::test]
    async fn paid_web_trial_refuses_search_before_admission() {
        let state = market_state();
        let token = "market-trial-session";
        {
            let c = state.store.conn.lock().await;
            let session = auth::test_session(&c, "buyer");
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![crate::store::hash_token(token), session.session_id],
            )
            .unwrap();
        }
        let request = Request::builder()
            .uri("/v1/token-market/me/try?api=responses")
            .method("POST")
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234))))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("x-token-market-consent", "paid")
            .body(Body::from(
                r#"{"model":"m","input":"find it","tools":[{"type":"web_search"}]}"#,
            ))
            .unwrap();
        let app = control::router().with_state(state.clone());
        let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let error = payload(response).await;
        assert_eq!(error["code"], "token_market_search_unavailable");
        assert!(error["message"].as_str().unwrap().contains("not charged"));
        assert!(error.get("error").is_none());
        assert_no_search_purchase(&state).await;
    }

    async fn assert_no_search_purchase(state: &ServerState) {
        let c = state.store.conn.lock().await;
        for sql in [
            "SELECT count(*) FROM token_market_orders",
            "SELECT count(*) FROM market_wallet_holds WHERE user_id='buyer'",
            "SELECT count(*) FROM token_market_attempts",
            "SELECT count(*) FROM token_market_refusals",
        ] {
            assert_eq!(
                c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(),
                0,
                "{sql}"
            );
        }
    }

    #[tokio::test]
    async fn unsupported_market_api_lists_only_visible_endpoints_even_without_sellers() {
        let state = market_state();
        let (id, key) = issue(&state).await;
        state
            .store
            .conn
            .lock()
            .await
            .execute_batch(
                r#"UPDATE token_market_settings SET enabled=1;
               INSERT INTO token_market_products VALUES
                 ('gpt-6.1-sol','gpt-6.3-astra',1,'{"codex_oauth":null,"muse_oauth":null}',1),
                 ('off','gpt-6.3-astra',0,'{"codex_oauth":null}',1),
                 ('empty','gpt-6.3-astra',1,'{"codex_oauth":null}',1);
               INSERT INTO token_market_api_rules VALUES
                 ('','{"codex_oauth":["responses","messages","chat"],"muse_oauth":["gemini"]}'),
                 ('gpt-6.1-sol','{"codex_oauth":["responses"]}'),
                 ('empty','{"codex_oauth":[]}');"#,
            )
            .unwrap();
        let call = |api: Api, model: &str, language: &str| {
            let body =
                json!({"model":model,"messages":[{"role":"user","content":"hi"}],"max_tokens":16});
            let req = Request::builder()
                .uri(api.path(model, false))
                .method("POST")
                .header("x-api-key", &key)
                .header(header::ACCEPT_LANGUAGE, language)
                .body(Body::from(body.to_string()))
                .unwrap();
            handle(state.clone(), req)
        };
        let model = "gpt-6.1-sol";
        let responses = "http://token.router.test/v1/responses";
        let gemini = "http://token.router.test/v1beta/models/gpt-6.1-sol:generateContent";
        for (api, name) in [(Api::Chat, "Chat Completions"), (Api::Messages, "Messages")] {
            for (lang, expected) in [
                (
                    "zh-CN,en",
                    format!(
                        "{model} 在这里还不支持 {name}，请改用 Responses（{responses}）、Gemini（{gemini}）。"
                    ),
                ),
                (
                    "en",
                    format!(
                        "{model} doesn't accept {name} here yet. Use Responses ({responses}) or Gemini ({gemini})."
                    ),
                ),
            ] {
                let response = call(api, model, lang).await;
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                let body = payload(response).await;
                assert_eq!(body["code"], "api_not_supported");
                assert_eq!(body["error"]["code"], "api_not_supported");
                assert_eq!(body["error"]["type"], "invalid_request_error");
                assert_eq!(body["message"], expected);
                assert_eq!(body["error"]["message"], expected);
                if api == Api::Messages {
                    assert_eq!(body["type"], "error");
                } else {
                    assert_eq!(body["error"].get("param"), Some(&Value::Null));
                }
            }
        }
        for missing in ["off", "empty", "unknown"] {
            let body = payload(call(Api::Chat, missing, "en").await).await;
            assert_eq!(body["code"], "model_not_found");
        }
        for (scope, allowed) in [
            (json!({"codex_oauth":[model]}), true),
            (json!({"codex_oauth":["other"]}), false),
            (json!({"other":null}), false),
        ] {
            state
                .store
                .conn
                .lock()
                .await
                .execute(
                    "UPDATE token_market_keys SET scope_json=?1 WHERE id=?2",
                    params![scope.to_string(), id],
                )
                .unwrap();
            let body = payload(call(Api::Chat, model, "en").await).await;
            if allowed {
                assert_eq!(
                    body["message"],
                    format!(
                        "{model} doesn't accept Chat Completions here yet. Use Responses ({responses})."
                    )
                );
            } else {
                assert_eq!(body["code"], "model_not_found");
                assert!(!body.to_string().contains("token.router.test"));
            }
        }
        let denied = Request::builder()
            .uri("/v1/responses")
            .method("POST")
            .header("x-api-key", &key)
            .body(Body::from(json!({"model":model,"input":"hi"}).to_string()))
            .unwrap();
        let response = handle(state.clone(), denied).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            payload(response).await["code"],
            "token_market_model_not_allowed"
        );
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn unknown_market_model_is_a_bounded_protocol_error() {
        let state = market_state();
        let (_, key) = issue(&state).await;
        let model = format!("not\nfor\tsale{}", "é".repeat(85));
        let expected = format!(
            "The model \"notforsale{}\" is not sold on the Token Market. See the available models at http://router.test/token-market/",
            "é".repeat(70)
        );
        for path in ["/v1/chat/completions", "/v1/messages"] {
            let body = json!({"model": model, "messages":[{"role":"user","content":"hi"}], "max_tokens":16});
            let request = Request::builder()
                .uri(path)
                .method("POST")
                .header("x-api-key", &key)
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = handle(state.clone(), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let json = payload(response).await;
            assert_eq!(json["code"], "model_not_found");
            assert_eq!(json["message"], expected);
            assert_eq!(json["error"]["message"], expected);
            assert_eq!(json["error"]["code"], "model_not_found");
            assert_eq!(json["error"]["type"], "invalid_request_error");
            if path == "/v1/messages" {
                assert_eq!(json["type"], "error");
            } else {
                assert_eq!(json["error"].get("param"), Some(&Value::Null));
            }
        }
        let _ = std::fs::remove_file(&state.config.database.path);
    }

    #[tokio::test]
    async fn price_limit_names_the_model_and_the_current_discount() {
        let state = market_state();
        for (language, cap, low) in [("zh-CN,en", "1 折", "5 折"), ("en", "90% off", "50% off")] {
            let mut h = HeaderMap::new();
            h.insert(header::ACCEPT_LANGUAGE, language.parse().unwrap());
            let err = billing::require_price(Some(100_000), 500_000).unwrap_err();
            let err = spend::request_error(&state, &h, "k", "Astra", err);
            let response = inference_error(&state.config, "/v1/responses", err);
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            let body = payload(response).await;
            let url = "http://router.test/token-market/?view=keys&edit=k&focus=price";
            assert_eq!(body["code"], "token_market_price_limit");
            assert_eq!(
                body["details"],
                json!({"maxCoefficientPpm":100000,"lowestCoefficientPpm":500000,"keysUrl":url})
            );
            for part in [cap, low, "Astra", url] {
                assert!(body["message"].as_str().unwrap().contains(part));
            }
        }
    }

    #[tokio::test]
    async fn a_closed_market_or_paused_buyer_is_not_a_shortage() {
        let state = market_state();
        let (_, key) = issue(&state).await;
        let other = {
            let c = state.store.conn.lock().await;
            c.execute_batch(r#"UPDATE token_market_settings SET enabled=0;
                INSERT INTO token_market_products VALUES('m','gpt-6.3-astra',1,'{"codex":100000}',1);"#).unwrap();
            crate::market_wallet::credit_verified_topup_tx(
                &c,
                "buyer",
                "topup",
                100,
                "proof",
                &time(now()).unwrap(),
            )
            .unwrap();
            auth::test_session(&c, "other");
            let rules =
                serde_json::from_value(json!({"label":"other","limitPeriod":"day"})).unwrap();
            keys::create_tx(&c, &state.store.token_market_keys, "other", rules, now())
                .unwrap()
                .1
        };
        let call = |key: &str, lang: &str| {
            let req = Request::builder()
                .uri("/v1/responses")
                .method("POST")
                .header("x-api-key", key)
                .header(header::ACCEPT_LANGUAGE, lang)
                .body(Body::from(r#"{"model":"m","input":"hi"}"#))
                .unwrap();
            handle(state.clone(), req)
        };
        for conflict in [false, true] {
            if conflict {
                let c = state.store.conn.lock().await;
                c.execute("UPDATE token_market_settings SET enabled=1", [])
                    .unwrap();
                c.execute("INSERT INTO users(id,email_normalized,created_at,last_login_at) VALUES('conflict',?1,?2,?2)",
                    params![state.store.market_email.as_str(), time(now()).unwrap()]).unwrap();
            }
            for (lang, message) in [
                (
                    "zh-CN",
                    "Token 市场暂停接单，请联系站长。这次没有收费，恢复后 Key 照常可用。",
                ),
                (
                    "en",
                    "The Token Market isn't taking requests right now. Contact the site owner. You weren't charged, and your key works again once it reopens.",
                ),
            ] {
                let response = call(&key, lang).await;
                assert_eq!(response.status(), 503);
                assert!(!response.headers().contains_key(header::RETRY_AFTER));
                let body = payload(response).await;
                assert_eq!(body["code"], "model_temporarily_unavailable");
                assert_eq!(body["details"], json!({"reason":"market_closed"}));
                assert_eq!(body["message"], message);
            }
        }
        state
            .store
            .conn
            .lock()
            .await
            .execute_batch(
                "DELETE FROM users WHERE id='conflict';
             INSERT INTO token_market_blocks VALUES('buyer','buyer','private owner note')",
            )
            .unwrap();
        for (lang, message) in [
            (
                "zh-CN",
                "站长暂停了你的 Token 市场付费调用，请联系站长。这次没有收费。",
            ),
            (
                "en",
                "The site owner has paused your paid Token Market requests. Contact them. You weren't charged.",
            ),
        ] {
            let response = call(&key, lang).await;
            assert_eq!(response.status(), 403);
            let body = payload(response).await;
            assert_eq!(body["code"], "token_market_buyer_paused");
            assert_eq!(body["message"], message);
            assert_eq!(body["error"]["message"], message);
            assert!(!body.to_string().contains("private owner note"));
        }
        assert_eq!(
            payload(call(&other, "en").await).await["details"],
            json!({"reason":"no_supply"})
        );
        let c = state.store.conn.lock().await;
        assert_eq!(
            c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            crate::market_wallet::wallet_snapshot_tx(&c, "buyer")
                .unwrap()
                .held_units,
            0
        );
    }

    #[tokio::test]
    async fn failed_pause_lookup_preserves_the_admission_refusal() {
        let state = market_state();
        let (_, key) = issue(&state).await;
        {
            let c = state.store.conn.lock().await;
            // Skip the trial's buyer check so the first lookup during admission is in explain_pause.
            crate::market_wallet::credit_verified_topup_tx(
                &c,
                "buyer",
                "topup",
                100,
                "proof",
                &time(now()).unwrap(),
            )
            .unwrap();
            c.execute_batch(
                r#"UPDATE token_market_settings SET enabled=1;
                   INSERT INTO token_market_products VALUES('m','gpt-6.3-astra',1,'{"codex":100000}',1);
                   CREATE TEMP VIEW token_market_blocks AS SELECT 1 AS missing;"#,
            )
            .unwrap();
            assert!(billing::buyer_open_tx(&c, "buyer").is_err());
        }
        let req = Request::builder()
            .uri("/v1/responses")
            .method("POST")
            .header("x-api-key", &key)
            .header(header::ACCEPT_LANGUAGE, "zh-CN")
            .body(Body::from(r#"{"model":"m","input":"hi"}"#))
            .unwrap();
        let response = handle(state, req).await;
        assert_eq!(response.status(), 503);
        let body = payload(response).await;
        assert_eq!(body["code"], "model_temporarily_unavailable");
        assert_eq!(body["details"], json!({"reason":"no_supply"}));
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .starts_with("目前没有卖家能提供 m。可为这把密钥设置备用模型")
        );
    }

    #[tokio::test]
    async fn a_real_shortage_keeps_the_same_message_and_count_with_or_without_a_scope() {
        let state = market_state();
        let (id, key) = issue(&state).await;
        state.store.conn.lock().await.execute_batch(
            r#"UPDATE token_market_settings SET enabled=1;
               INSERT INTO token_market_products VALUES('m','gpt-6.3-astra',1,'{"codex_oauth":null,"codex":100000}',1);"#
        ).unwrap();
        for scope in [
            None,
            Some(r#"{"codex":null,"codex_oauth":null}"#),
            Some(r#"{"codex":["m"]}"#),
        ] {
            state
                .store
                .conn
                .lock()
                .await
                .execute(
                    "UPDATE token_market_keys SET scope_json=?1 WHERE id=?2",
                    params![scope, id],
                )
                .unwrap();
            let req = Request::builder()
                .uri("/v1/responses")
                .method("POST")
                .header("x-api-key", &key)
                .header(header::ACCEPT_LANGUAGE, "zh-CN")
                .body(Body::from(r#"{"model":"m","input":"hi"}"#))
                .unwrap();
            let response = handle(state.clone(), req).await;
            assert_eq!(response.status(), 503);
            assert!(!response.headers().contains_key(header::RETRY_AFTER));
            let body = payload(response).await;
            assert_eq!(body["details"], json!({"reason":"no_supply"}));
            let message = body["message"].as_str().unwrap();
            assert!(message.starts_with("目前没有卖家能提供 m。可为这把密钥设置备用模型"));
            assert!(message.ends_with(&format!("?view=keys&edit={id}")));
        }
        let c = state.store.conn.lock().await;
        let n: i64 = c.query_row("SELECT sum(requests) FROM token_market_refusals WHERE reason='model_temporarily_unavailable'",
            [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3);
    }

    #[tokio::test]
    async fn supplier_scope_explains_the_key_or_trial_in_every_protocol() {
        let config = crate::proxy::tests::proxy_test_config("supplier-scope");
        let link = "https://example.org/token-market/?view=keys&edit=tm_id";
        for (zh, url, expected) in [
            (
                true,
                Some(link),
                format!(
                    "这个 Key 允许的供应商（OpenAI OAuth）现在没有 m 的卖家。有卖家的供应商：自定义来源。可到 {link} 修改 Key。"
                ),
            ),
            (
                false,
                Some(link),
                format!(
                    "No seller from the suppliers this key allows (OpenAI OAuth) offers m right now. Custom source has sellers. Edit the key at {link}."
                ),
            ),
            (
                true,
                None,
                "供应商（OpenAI OAuth）现在没有 m 的卖家，请换一家。".into(),
            ),
            (
                false,
                None,
                "OpenAI OAuth has no seller of m right now. Choose another supplier.".into(),
            ),
        ] {
            for path in [
                "/v1/responses",
                "/v1/messages",
                "/v1beta/models/m:generateContent",
            ] {
                let AppError::Coded { details, .. } = unavailable_until("m", Some(2002), 1, true)
                else {
                    unreachable!()
                };
                let err = supplier_scope_error(
                    "m",
                    details,
                    &["codex_oauth".into()],
                    &["router_verified".into()],
                    url,
                    zh,
                );
                let response = inference_error(&config, path, err);
                assert_eq!(response.status(), 503);
                assert_eq!(response.headers()[header::RETRY_AFTER], "3");
                assert!(!response.headers().contains_key("x-should-retry"));
                let body = payload(response).await;
                assert_eq!(body["code"], "model_temporarily_unavailable");
                assert_eq!(body["message"], expected);
                assert_eq!(body["error"]["message"], expected);
                assert_eq!(
                    body["details"],
                    json!({"reason":"supplier_scope","allowed":["codex_oauth"],
                    "available":["router_verified"],"retryAfterSeconds":3,"limited":true})
                );
            }
        }
    }

    #[tokio::test]
    async fn excluded_sellers_are_explained_in_every_protocol() {
        let config = crate::proxy::tests::proxy_test_config("excluded-sellers");
        let link = "https://example.org/token-market/?view=usage";
        for (zh, expected) in [
            (
                true,
                format!(
                    "除了你不再用的卖家，现在没有别人能提供 m。可到 {link} 恢复。这次没有收费。"
                ),
            ),
            (
                false,
                format!(
                    "Only sellers you've stopped using can offer m right now. Restore them at {link}. You weren't charged."
                ),
            ),
        ] {
            for path in [
                "/v1/responses",
                "/v1/messages",
                "/v1beta/models/m:generateContent",
            ] {
                let AppError::Coded { details, .. } = unavailable_until("m", Some(2002), 1, true)
                else {
                    unreachable!()
                };
                let err = excluded_sellers_error("m", details, link, zh);
                assert_eq!(refusal_reason(&err), "token_market_excluded_sellers");
                assert!(fallback::unavailable_error(&err));
                let response = inference_error(&config, path, err);
                assert_eq!(response.status(), 503);
                assert_eq!(response.headers()[header::RETRY_AFTER], "3");
                let body = payload(response).await;
                assert_eq!(body["code"], "model_temporarily_unavailable");
                assert_eq!(body["message"], expected);
                assert_eq!(body["error"]["message"], expected);
                assert_eq!(
                    body["details"],
                    json!({"reason":"excluded_sellers","retryAfterSeconds":3,"limited":true})
                );
            }
        }
    }

    #[test]
    fn supplier_names_and_ids_are_bounded_separately() {
        let ids = |s: &str| s.split(',').map(str::to_string).collect::<Vec<_>>();
        for (zh, suffix) in [(true, "等"), (false, " and others")] {
            let AppError::Coded {
                message, details, ..
            } = supplier_scope_error(
                "m",
                json!({}),
                &ids("a,b,c,private1"),
                &ids("d,e,f,private2"),
                Some("link"),
                zh,
            )
            else {
                unreachable!()
            };
            assert!(!message.contains("private"));
            assert_eq!(message.matches(suffix).count(), 2);
            assert_eq!(
                details,
                json!({"reason":"supplier_scope","allowed":["a","b","c"],"available":["d","e","f"]})
            );
        }
    }

    #[tokio::test]
    async fn availability_messages_cover_all_protocols_and_keep_retry_headers() {
        let config = crate::proxy::tests::proxy_test_config("availability");
        for (details, zh, en) in [
            (
                json!({"reason":"market_closed"}),
                "Token 市场暂停接单，请联系站长。这次没有收费，恢复后 Key 照常可用。",
                "The Token Market isn't taking requests right now. Contact the site owner. You weren't charged, and your key works again once it reopens.",
            ),
            (
                json!({"reason":"seller_failed"}),
                "卖家的上游服务出错了，这次没有收费。请重试。",
                "The seller's upstream service failed. You weren't charged. Please try again.",
            ),
            (
                json!({"reason":"busy","retryAfterSeconds":5}),
                "m 的卖家现在都在忙，请过几秒再试。",
                "All sellers of m are busy right now. Retry in a few seconds.",
            ),
            (
                json!({"reason":"no_supply","retryAfterSeconds":3}),
                "m 的卖家刚出过错，约 3 秒后恢复。",
                "Sellers of m are recovering from an error. Try again in about 3 seconds.",
            ),
            (
                json!({"reason":"no_supply","retryAfterSeconds":3,"limited":true}),
                "m 的卖家暂时接不了单，约 3 秒后恢复。",
                "Sellers of m can't take orders right now. Try again in about 3 seconds.",
            ),
            (
                json!({"reason":"no_supply"}),
                "目前没有卖家能提供 m。",
                "No seller of m is available right now.",
            ),
        ] {
            for (lang, expected) in [(None, en), (Some("zh-CN"), zh)] {
                let language = lang.map(|v| v.parse().unwrap());
                for path in [
                    "/v1/responses",
                    "/v1/messages",
                    "/v1beta/models/m:generateContent",
                ] {
                    let err = availability_error(
                        "m",
                        details.clone(),
                        crate::proxy::chinese(language.as_ref()),
                    );
                    let mut response = inference_error(&config, path, err);
                    assert_eq!(response.status(), 503);
                    assert_eq!(
                        response.headers().get(header::RETRY_AFTER).map(|v| v
                            .to_str()
                            .unwrap()
                            .parse::<i64>()
                            .unwrap()),
                        details["retryAfterSeconds"].as_i64()
                    );
                    if details["reason"] == "seller_failed" {
                        keep_open::Order::new(
                            Api::Responses,
                            false,
                            "tm_1",
                            String::new(),
                            "requested",
                        )
                        .add_headers(&mut response);
                        assert_eq!(response.headers()["x-should-retry"], "false");
                    } else {
                        assert!(!response.headers().contains_key("x-should-retry"));
                    }
                    let body = payload(response).await;
                    assert_eq!(body["code"], "model_temporarily_unavailable");
                    assert_eq!(body["details"], details);
                    assert_eq!(body["message"], expected);
                    assert_eq!(body["error"]["message"], expected);
                    match path {
                        "/v1/messages" => assert_eq!(body["error"]["type"], "overloaded_error"),
                        "/v1/responses" => assert_eq!(body["error"]["type"], "api_error"),
                        _ => assert_eq!(body["error"]["status"], "UNAVAILABLE"),
                    }
                }
            }
        }
    }

    #[test]
    fn exhausted_queue_never_turns_busy_trial_sellers_into_a_balance_error() {
        for busy in [true, false] {
            let error = admission_error(unavailable("m", busy), Some(true), false);
            assert!(matches!(error, AppError::Coded {
                status: StatusCode::SERVICE_UNAVAILABLE, code:"model_temporarily_unavailable",
                details, message,
            } if details["trial"] == "busy" && details["retryAfterSeconds"] == 5
                && message.contains("top up $0.10")));
            assert_eq!(
                admission_error(unavailable("m", busy), None, false).code(),
                Some("model_temporarily_unavailable")
            );
        }
        let error = billing::require_price(Some(1000), 1001).unwrap_err();
        assert_eq!(
            admission_error(error, Some(true), false).code(),
            Some("token_market_price_limit")
        );
    }

    #[tokio::test]
    async fn a_trial_keeps_the_paid_retry_advice_when_no_seller_is_ready() {
        let c = fixtures::memory(100);
        let config = crate::proxy::tests::proxy_test_config("trial-retry");
        let ts = now();
        let mut trial = fixtures::offer("trial", "a");
        trial.allow_trial = true;
        let mut paid = fixtures::offer("paid", "b");
        c.execute(
            "INSERT INTO token_market_circuits(scope,until_ms,touched_ms,reason)
             VALUES('account/trial',?1,?2,'model_failed'),('account/paid',?3,?2,'account_busy')",
            params![ts + 9000, ts, ts + 3000],
        )
        .unwrap();
        let t = fixtures::terms(&c);
        let check = |offers: &[scheduler::Offer]| {
            scheduler::require_paid_capacity(
                &c,
                offers,
                "gpt-6.3-astra",
                "b",
                ts,
                None,
                Default::default(),
            )
        };
        for (busy, expected, seconds) in [(false, "no_supply", "3"), (true, "busy", "5")] {
            if busy {
                c.execute(
                    "DELETE FROM token_market_circuits WHERE scope='account/paid'",
                    [],
                )
                .unwrap();
                paid.router_active = paid.share_limit;
            }
            let offers = [trial.clone(), paid.clone()];
            let wallet = fixtures::start(&c, &t, &offers, ts).unwrap_err();
            let error = check(&offers).unwrap_err();
            let response = inference_error(
                &config,
                "/v1/responses",
                admission_error(error, Some(false), false),
            );
            assert_eq!(response.status(), 503);
            assert_eq!(response.headers()[header::RETRY_AFTER], seconds);
            let body = payload(response).await;
            let paid_body = payload(inference_error(&config, "/v1/responses", wallet)).await;
            let mut details = paid_body["details"].clone();
            details["trial"] = json!("busy");
            assert_eq!(body["details"], details);
            assert_eq!(
                body["message"],
                "Sellers offering the free trial are busy. Try again shortly."
            );
            assert_eq!(body["code"], "model_temporarily_unavailable");
            assert_eq!(body["details"]["reason"], expected);
            if !busy {
                assert_eq!(body["details"]["limited"], true);
            }
        }
        paid.router_active = 0;
        assert!(check(&[trial, paid]).is_ok());
    }

    #[test]
    fn a_stale_free_preview_can_never_authorize_a_wallet_debit() {
        let mut h = HeaderMap::new();
        h.insert("x-token-market-consent", "trial".parse().unwrap());
        assert!(check_preview_consent(&h, false).is_err());
        assert!(check_preview_consent(&h, true).is_ok());
        h.insert("x-token-market-consent", "paid".parse().unwrap());
        assert!(check_preview_consent(&h, false).is_ok());
    }

    #[tokio::test]
    async fn paid_balance_errors_preserve_protocol_details_and_round_in_opposite_directions() {
        let state = market_state();
        let url = "http://router.test/account/wallet/";
        let cent = crate::market_common::MONEY_UNITS_PER_MINOR;
        let available = 12 * cent - 1;
        let needed = 64 * cent + 1;
        for path in [
            "/v1/responses",
            "/v1/chat/completions",
            "/v1/messages",
            "/v1beta/models/gemini:generateContent",
        ] {
            for (lang, busy, low) in [
                (
                    "zh-CN",
                    format!(
                        "正在运行的 2 个请求可能会用完余额（可用 $0.11）。等它们结束后会自动重试，也可以先充值：{url}"
                    ),
                    format!(
                        "余额 $0.11 不够这次请求，至少需要 $0.65。请充值，或调低最大输出 token 数：{url}"
                    ),
                ),
                (
                    "en",
                    format!(
                        "Your 2 running requests may use up your balance ($0.11 available). This will retry when they finish, or top up now: {url}"
                    ),
                    format!(
                        "Your balance of $0.11 is too low for this request, which needs at least $0.65. Top up, or lower the max output tokens: {url}"
                    ),
                ),
            ] {
                let mut h = HeaderMap::new();
                h.insert(header::ACCEPT_LANGUAGE, lang.parse().unwrap());
                let mut payment = trial::low(available, None, false);
                if let AppError::Coded { details, .. } = &mut payment {
                    details["neededUnits"] = json!(needed);
                }
                for (error, status, code, message, kind, rpc) in [
                    (
                        billing::balance_busy(available, 2),
                        429,
                        "token_market_balance_busy",
                        busy,
                        "rate_limit_error",
                        "RESOURCE_EXHAUSTED",
                    ),
                    (
                        payment,
                        402,
                        "token_market_balance_low",
                        low,
                        "permission_error",
                        "PERMISSION_DENIED",
                    ),
                ] {
                    assert_eq!(
                        refusal_reason(&error),
                        if status == 429 { "rate_limited" } else { code }
                    );
                    let error = spend::request_error(&state, &h, "key", "m", error);
                    let response = inference_error(&state.config, path, error);
                    assert_eq!(response.status(), status);
                    assert_eq!(
                        response
                            .headers()
                            .get(header::RETRY_AFTER)
                            .map(|v| v.to_str().unwrap()),
                        (status == 429).then_some("5")
                    );
                    let body = payload(response).await;
                    assert_eq!(body["message"], message);
                    assert_eq!(body["error"]["message"], message);
                    assert_eq!(body["code"], code);
                    assert_eq!(body["details"]["availableUnits"], available);
                    assert_eq!(body["details"]["topupUrl"], url);
                    if status == 429 {
                        assert_eq!(body["details"]["runningOrders"], 2);
                    } else {
                        assert_eq!(body["details"]["neededUnits"], needed);
                    }
                    if path.contains("/v1beta/") {
                        assert_eq!(body["error"]["status"], rpc);
                        assert_eq!(body["error"]["code"], status);
                    } else {
                        assert_eq!(body["error"]["type"], kind);
                        assert_eq!(body["error"]["code"], code);
                        if path == "/v1/messages" {
                            assert_eq!(body["type"], "error");
                        }
                    }
                }
            }
        }
        let error = spend::request_error(
            &state,
            &HeaderMap::new(),
            "key",
            "m",
            billing::balance_busy(available, 1),
        );
        assert_eq!(
            error.to_string(),
            format!(
                "Your 1 running request may use up your balance ($0.11 available). This will retry when it finishes, or top up now: {url}"
            )
        );
    }

    #[tokio::test]
    async fn free_trial_errors_reach_every_protocol_in_both_languages() {
        let state = market_state();
        for path in ["/v1/messages", "/v1/responses", "/v1/chat/completions"] {
            for (why, search, zh, en) in [
                (Some("used"), false, "免费试用已用完", "used up"),
                (
                    Some("none_available"),
                    false,
                    "这个模型现在没有卖家提供免费试用。可以换标有「可试用」的模型，或充值 $0.10 以上继续用。",
                    "No seller offers a free trial for this model right now. Try a model marked “Free trial”, or top up $0.10 to continue.",
                ),
                (None, true, "试用不含联网搜索", "web search"),
            ] {
                for (lang, keyword) in [("zh-CN", zh), ("en", en)] {
                    let mut h = HeaderMap::new();
                    h.insert(header::ACCEPT_LANGUAGE, lang.parse().unwrap());
                    let error =
                        spend::request_error(&state, &h, "secret", "m", trial::low(0, why, search));
                    let response = inference_error(&state.config, path, error);
                    assert_eq!(response.status(), 402);
                    let v = payload(response).await;
                    assert_eq!(v["details"]["trial"], json!(why));
                    assert_eq!(v["code"], "token_market_balance_low");
                    assert_eq!(v["error"]["code"], v["code"]);
                    assert_eq!(v["error"]["message"], v["message"]);
                    if why == Some("none_available") {
                        assert_eq!(v["message"], keyword);
                    } else {
                        assert!(v["message"].as_str().unwrap().contains(keyword));
                    }
                    assert!(!v.to_string().contains("secret"));
                }
            }
        }
    }

    #[tokio::test]
    async fn responses_market_spending_window_is_a_limit_but_running_orders_are_retryable() {
        use crate::proxy::limit_reply;
        let state = market_state();
        let (key, _) = issue(&state).await;
        let path = "/v1/responses";
        let day = 86_400_000;
        let today = now() / day;
        let rules =
            serde_json::from_value(json!({"label":"test","limitUnits":1,"limitPeriod":"day"}))
                .unwrap();
        let error = keys::admit_tx(
            &*state.store.conn.lock().await,
            "buyer",
            &key,
            &rules,
            2,
            (today + 1) * day,
            None,
        )
        .unwrap_err();
        let r = inference_error(&state.config, path, error);
        assert_eq!(r.status(), 402);
        let r = limit_reply::finish(r, path, Some(&state.config)).await;
        assert_eq!(r.status(), 429);
        let text = r.headers()["x-codex-promo-message"].to_str().unwrap();
        assert!(text.is_ascii() && text.contains("://") && text.ends_with("/token-market/"));
        let body = payload(r).await;
        assert_eq!(body["error"]["code"], "token_market_key_limit");
        assert_eq!(body["error"]["type"], "usage_limit_reached");
        assert_eq!(body["error"]["resets_at"], (today + 2) * day / 1000);
        for err in [
            limits::too_fast(600, 5, false),
            limits::too_many(64, true),
            trial::busy(false),
            billing::balance_busy(0, 1),
            keys::busy(2, false),
        ] {
            let mut r = inference_error(&state.config, path, err);
            let headers = r.headers().clone();
            let bytes = axum::body::to_bytes(std::mem::take(r.body_mut()), 8192)
                .await
                .unwrap();
            *r.body_mut() = Body::from(bytes.clone());
            let r = limit_reply::finish(r, path, Some(&state.config)).await;
            assert_eq!(r.status(), 429);
            assert_eq!(r.headers(), &headers);
            assert_eq!(
                axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
                bytes
            );
        }
    }

    #[tokio::test]
    async fn buyer_limits_keep_their_messages_and_retry_time_in_every_protocol() {
        let config = crate::proxy::tests::proxy_test_config("buyer-limits");
        for path in [
            "/v1/responses",
            "/v1/chat/completions",
            "/v1/messages",
            "/v1beta/models/gemini:generateContent",
        ] {
            for zh in [true, false] {
                for (error, code, retry, message) in [
                    (
                        keys::busy(5, zh),
                        keys::BUSY,
                        "1",
                        if zh {
                            "这把 Key 的额度正被 5 个进行中的请求占用，请稍后重试。"
                        } else {
                            "5 running requests are using this API key's remaining spending limit. Try again shortly."
                        },
                    ),
                    (
                        limits::too_fast(600, 11, zh),
                        limits::RATE,
                        "11",
                        if zh {
                            "请求太快：每个账号每分钟最多 600 个。请 11 秒后再试。"
                        } else {
                            "Too many requests: each account can send up to 600 per minute. Try again in 11 seconds."
                        },
                    ),
                    (
                        limits::too_many(64, zh),
                        limits::PARALLEL,
                        "5",
                        if zh {
                            "同时进行的请求太多：每个账号最多 64 个。请等前面的请求结束后再试。"
                        } else {
                            "Too many requests at once: each account can run up to 64. Try again after one finishes."
                        },
                    ),
                    (
                        limits::dropped(12, 20, zh),
                        limits::DROP,
                        "20",
                        if zh {
                            "24 小时内有 12 次回答到一半就断开，没有付费，暂时只能同时 1 个、每分钟 6 个请求。减少中途断开后会自动恢复。"
                        } else {
                            "12 answers were cut off unpaid in the last 24 hours, so requests are limited to 1 at a time and 6 per minute for now. This lifts on its own once fewer are cut off."
                        },
                    ),
                ] {
                    assert_eq!(refusal_reason(&error), "rate_limited");
                    assert_eq!(route_reason(&error), code);
                    let response = inference_error(&config, path, error);
                    assert_eq!(response.status(), 429);
                    assert_eq!(response.headers()[header::RETRY_AFTER], retry);
                    let body = payload(response).await;
                    assert_eq!(body["code"], code);
                    assert_eq!(body["message"], message);
                    assert_eq!(body["error"]["message"], message);
                    if path.contains("/v1beta/") {
                        assert_eq!(body["error"]["code"], 429);
                        assert_eq!(body["error"]["status"], "RESOURCE_EXHAUSTED");
                    } else {
                        assert_eq!(body["error"]["type"], "rate_limit_error");
                        assert_eq!(body["error"]["code"], code);
                        if path == "/v1/messages" {
                            assert_eq!(body["type"], "error");
                        } else {
                            assert!(body["error"]["param"].is_null());
                        }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn trial_capacity_errors_are_localized_and_retryable_in_every_protocol() {
        let state = market_state();
        for path in ["/v1/messages", "/v1/responses", "/v1/chat/completions"] {
            for (lang, buyer, sellers, alternative) in [
                (
                    "zh-CN",
                    "前面的免费试用请求还没结束，请稍等几秒再试。",
                    "能免费试用的卖家都在忙，请稍后重试。",
                    "能免费试用的卖家都在忙，请稍后重试。充值 $0.10 以上可以使用其他卖家。",
                ),
                (
                    "en",
                    "Earlier free trial requests are still running. Try again in a few seconds.",
                    "Sellers offering the free trial are busy. Try again shortly.",
                    "Sellers offering the free trial are busy. Try again shortly, or top up $0.10 to use other sellers.",
                ),
            ] {
                let mut h = HeaderMap::new();
                h.insert(header::ACCEPT_LANGUAGE, lang.parse().unwrap());
                let error = spend::request_error(&state, &h, "key", "m", trial::busy(false));
                let response = inference_error(&state.config, path, error);
                assert_eq!(response.status(), 429);
                assert_eq!(response.headers()[header::RETRY_AFTER], "1");
                let body = payload(response).await;
                assert_eq!(body["code"], "token_market_trial_busy");
                assert_eq!(body["message"], buyer);
                assert_eq!(body["error"]["type"], "rate_limit_error");
                assert_eq!(body["error"]["code"], body["code"]);
                assert_eq!(body["error"]["message"], buyer);
                for (ready, expected) in [(false, sellers), (true, alternative)] {
                    let error =
                        admission_error(unavailable("m", true), Some(ready), lang == "zh-CN");
                    let response = inference_error(&state.config, path, error);
                    assert_eq!(response.status(), 503);
                    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
                    let body = payload(response).await;
                    assert_eq!(body["details"]["trial"], "busy");
                    assert_eq!(body["code"], "model_temporarily_unavailable");
                    assert_eq!(body["error"]["code"], body["code"]);
                    assert_eq!(body["message"], expected);
                    assert_eq!(body["error"]["message"], expected);
                }
            }
        }
    }

    #[tokio::test]
    async fn protocol_errors_preserve_retry_advice_details_and_redaction() {
        let config = crate::proxy::tests::proxy_test_config("market-errors");
        let response = inference_error(
            &config,
            "/v1/messages",
            AppError::Unauthorized("inactive".into()),
        );
        assert_eq!(
            response.headers()["x-tokenswitch-error-code"],
            "api_key_invalid"
        );
        let response = inference_error(
            &config,
            "/v1/messages",
            unavailable_until("m", Some(4000), 1000, false),
        );
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "3");
        let json = payload(response).await;
        assert_eq!(json["error"]["type"], "overloaded_error");
        assert_eq!(json["code"], "model_temporarily_unavailable");
        assert_eq!(json["details"]["reason"], "no_supply");
        assert_eq!(
            json["message"],
            "Sellers of m are recovering from an error. Try again in about 3 seconds."
        );
        assert_eq!(json["details"]["retryAfterSeconds"], 3);
        assert!(json["errorId"].is_string());
        let response = inference_error(&config, "/v1/responses", unavailable("m", true));
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "5");
        let json = payload(response).await;
        assert_eq!(json["code"], "model_temporarily_unavailable");
        assert_eq!(json["details"]["reason"], "busy");
        assert_eq!(json["details"]["retryAfterSeconds"], 5);
        assert_eq!(
            json["message"],
            "All sellers of m are busy right now. Retry in a few seconds."
        );
        let response = inference_error(
            &config,
            "/v1beta/models/example",
            AppError::Internal("secret".into()),
        );
        let json = payload(response).await;
        assert_eq!(json["error"]["code"], 500);
        assert_eq!(json["error"]["status"], "INTERNAL");
        assert_eq!(json["error"]["message"], "internal error");
        assert!(!json.to_string().contains("secret"));
    }

    #[tokio::test(start_paused = true)]
    async fn revoking_a_key_while_queued_refuses_the_next_admission() {
        let c = crate::test_support::database().unwrap();
        auth::test_session(&c, "buyer");
        let vault = KeyVault::for_test();
        let rules = serde_json::from_value(json!({"label":"test","limitPeriod":"day"})).unwrap();
        let (id, raw) = keys::create_tx(&c, &vault, "buyer", rules, now()).unwrap();
        let b = principal(&c, &vault, &raw, &hash(&raw)).unwrap().unwrap();
        verify(&c, &b, now()).unwrap();
        let q = queue::Queue::default();
        let slot = q.join(&Default::default(), &b.uid, "m", 60_000).unwrap();
        c.execute(
            "UPDATE token_market_keys SET revoked_ms=?2 WHERE id=?1",
            params![id, now()],
        )
        .unwrap();
        q.released("m");
        assert!(slot.wait().await);
        assert!(matches!(
            atomic(&c, |c| verify(c, &b, now())),
            Err(AppError::Unauthorized(_))
        ));
    }

    #[test]
    fn rotation_fences_a_request_authenticated_before_upload() {
        let c = crate::test_support::database().unwrap();
        let ts = now();
        c.execute(
            "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
                    VALUES('b','buyer@example.org',?1,?1,?1)",
            params![time(ts).unwrap()],
        )
        .unwrap();
        let rules = serde_json::from_value(json!({"label":"test","limitPeriod":"day"})).unwrap();
        let (id, raw) = keys::create_tx(&c, &KeyVault::for_test(), "b", rules, ts).unwrap();
        let authenticate =
            |key: &str| principal(&c, &KeyVault::for_test(), key, &hash(key)).unwrap();
        // Older keys retain their original value, with no plaintext available
        // to the UI until an exact credential authenticates for the first time.
        let vault = KeyVault::for_test();
        c.execute(
            "DELETE FROM token_market_key_secrets WHERE key_id=?1",
            params![id],
        )
        .unwrap();
        assert!(authenticate("tm_live_incorrect").is_err());
        assert!(vault.reveal_tx(&c, "b", &id, ts).unwrap().is_none());
        let before = authenticate(&raw).unwrap();
        assert!(vault.reveal_tx(&c, "b", &id, ts).unwrap().unwrap().as_str() == raw);
        let changes = || {
            c.query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let initial = changes();
        authenticate(&raw).unwrap();
        assert_eq!(changes(), initial);
        verify(&c, &before, ts).unwrap();
        let new = keys::rotate_tx(&c, &KeyVault::for_test(), "b", &id, ts + 1).unwrap();
        assert!(matches!(
            verify(&c, &before, ts + 2),
            Err(AppError::Unauthorized(_))
        ));
        assert!(matches!(authenticate(&raw), Err(KeyError::Invalid)));
        verify(&c, &authenticate(&new).unwrap(), ts + 2).unwrap();
    }

    fn reply(status: u16, code: &str, body: Value) -> Response {
        let mut r = Response::builder().status(status);
        if !code.is_empty() {
            r = r.header("x-tokenswitch-error-code", code);
        }
        r.body(Body::from(body.to_string())).unwrap()
    }
    async fn judge(r: Response, client: bool, sent: bool) -> (Effect, bool) {
        let v = classify(r, client, sent, now() + 2000).await;
        (v.effect, v.retry)
    }

    #[tokio::test]
    async fn upstream_faults_keep_retry_after_without_authorizing_replay() {
        for status in [408, 500, 503, 504] {
            let mut r = reply(status, "", json!({}));
            r.headers_mut()
                .insert(header::RETRY_AFTER, "90".parse().unwrap());
            let v = classify(r, true, true, now() + 2000).await;
            assert_eq!((v.effect, v.retry, v.after), (Effect::Model, false, 90));
        }
    }

    #[tokio::test]
    async fn schedule_refusals_are_neutral_only_with_local_proof() {
        let mut before = reply(409, "", json!({}));
        before
            .extensions_mut()
            .insert(ScheduleRejected("schedule_changed"));
        let local = classify(before, false, false, now() + 1000).await;
        assert_eq!(
            (local.effect, local.reason, local.retry),
            (Effect::Neutral, "schedule_changed", true)
        );
        let code = "token_market_permit_expired";
        let mut trusted = reply(409, "", json!({}));
        trusted.extensions_mut().insert(ClientSignals {
            local_code: Some(code.into()),
            capacity: None,
        });
        let v = classify(trusted, true, true, now() + 1000).await;
        assert_eq!(
            (v.effect, v.reason, v.retry),
            (Effect::Neutral, "schedule_closed", true)
        );
        let native = reply(409, code, json!({"error":{"code":code}}));
        assert!(!judge(native, true, true).await.1);
        let mut ambiguous = reply(503, "", json!({}));
        ambiguous
            .extensions_mut()
            .insert(ScheduleRejected("schedule_closed"));
        assert_eq!(
            judge(ambiguous, false, true).await,
            (Effect::Suspect, false)
        );
    }

    #[tokio::test]
    async fn market_policy_feedback_never_schedules_a_second_pool() {
        let mut r = reply(403, "", json!({"error":{"code":"model_access_denied"}}));
        r.extensions_mut()
            .insert(crate::request_moderation::feedback::Signal::code("cyber_policy").unwrap());
        assert_eq!(judge(r, true, true).await, (Effect::Neutral, false));
        for code in [
            "cyber_policy",
            "moderation_blocked",
            "content_filter",
            "safety_violation",
        ] {
            let r = reply(403, "", json!({"error":{"code":code}}));
            assert_eq!(judge(r, true, true).await, (Effect::Neutral, false));
        }
    }

    #[tokio::test]
    async fn market_legacy_policy_body_cannot_override_unrelated_http_status() {
        for (status, expected) in [
            (401, (Effect::Account, false)),
            (429, (Effect::Throttled, false)),
            (503, (Effect::Model, false)),
        ] {
            let r = reply(status, "", json!({"error":{"code":"cyber_policy"}}));
            assert_eq!(judge(r, true, true).await, expected);
        }
    }

    #[tokio::test]
    async fn only_proven_refusals_move_to_another_pool() {
        for (status, code, effect, retry) in [
            (500, "", Effect::Model, false),
            (502, "", Effect::Model, false),
            (400, "context_length_exceeded", Effect::Neutral, false),
            (404, "model_not_found", Effect::Denied, false),
            (404, "", Effect::Suspect, false),
            (403, "", Effect::Suspect, false),
            (409, "", Effect::Suspect, false),
            (
                409,
                "tokenswitch_user_concurrency_limit_exceeded",
                Effect::Grant,
                false,
            ),
            (503, "tokenswitch_timeout", Effect::Model, false),
            // What the Client sends for a cooling account and a lost login.
            (429, "tokenswitch_rate_limited", Effect::Account, false),
            (401, "tokenswitch_auth_error", Effect::Account, true),
            (401, "", Effect::Account, true),
            (403, "account_deactivated", Effect::Account, true),
            (402, "", Effect::Account, true),
            (429, "", Effect::Throttled, false),
            (429, "rate_limit_exceeded", Effect::Model, true),
            (429, "rate_limit_error", Effect::Model, true),
            (429, "model_at_capacity", Effect::Model, true),
            (429, "usage_limit_reached", Effect::Account, true),
            // The same words without the status, or a status without them.
            (400, "rate_limit_exceeded", Effect::Model, false),
            (402, "insufficient_quota", Effect::Account, true),
            (429, "model_not_found", Effect::Denied, false),
            (429, "tokenswitch_timeout", Effect::Model, false),
            (429, "something_else", Effect::Throttled, false),
            (503, "server_is_overloaded", Effect::Model, false),
        ] {
            assert_eq!(
                judge(reply(status, code, json!({})), true, true).await,
                (effect, retry),
                "{status} {code}"
            );
        }
        // Only a lost login or a ban asks the seller to act.
        for (status, code, reason) in [
            (401, "", "account_refused"),
            (401, "tokenswitch_auth_error", "account_refused"),
            (403, "account_deactivated", "account_refused"),
            (402, "", "account_unavailable"),
            (402, "insufficient_quota", "account_unavailable"),
            (429, "usage_limit_reached", "account_unavailable"),
        ] {
            let v = classify(reply(status, code, json!({})), true, true, now() + 2000).await;
            assert_eq!(v.reason, reason, "{status} {code}");
        }
        let v = classify(
            reply(403, "", json!({"error":{"code":"model_access_denied"}})),
            true,
            true,
            now() + 2000,
        )
        .await;
        assert_eq!(
            (v.effect, v.reason, v.retry),
            (Effect::Denied, "model_denied", false)
        );
        // A closed account behind the code of a bad request still has to rest.
        let closed = json!({"error":{"type":"invalid_request_error","message":"This organization has been disabled."}});
        let v = classify(reply(400, "", closed), true, true, now() + 2000).await;
        assert_eq!((v.effect, v.retry), (Effect::Account, true));
        assert_eq!(v.refusal.map(|r| r.kind), Some("banned"));
    }

    #[tokio::test]
    async fn local_signals_cannot_be_supplied_in_a_body_or_malformed_header() {
        let mut h = HeaderMap::new();
        h.insert("x-tokenswitch-internal-market-load", "7/8".parse().unwrap());
        h.insert(
            "x-tokenswitch-internal-market-error",
            "value_quota_busy".parse().unwrap(),
        );
        let signals = ClientSignals::read(&h);
        assert_eq!(signals.capacity, Some((7, 8)));
        assert_eq!(signals.local_code.as_deref(), Some("value_quota_busy"));
        h.append("x-tokenswitch-internal-market-load", "1/1".parse().unwrap());
        h.insert(
            "x-tokenswitch-internal-market-error",
            "not a code".parse().unwrap(),
        );
        assert!(ClientSignals::read(&h).capacity.is_none());
        assert!(ClientSignals::read(&h).local_code.is_none());
        for v in ["0/0", "-1/2", "not a ratio", "4294967296/4"] {
            h.insert("x-tokenswitch-internal-market-load", v.parse().unwrap());
            assert!(ClientSignals::read(&h).capacity.is_none());
        }
        for (code, effect, safe) in [
            ("provider_requested_model_filtered", Effect::Binding, true),
            ("tokenswitch_client_capacity", Effect::Client, true),
            (
                "tokenswitch_request_memory_exhausted",
                Effect::Client,
                false,
            ),
            ("tokenswitch_upstream_capacity_shed", Effect::Model, false),
            ("value_quota_busy", Effect::Grant, true),
        ] {
            let mut r = reply(503, "", json!({"error":{"code":code}}));
            assert!(
                !judge(reply(503, "", json!({"error":{"code":code}})), true, true)
                    .await
                    .1
            );
            r.extensions_mut().insert(ClientSignals {
                capacity: None,
                local_code: Some(code.to_owned()),
            });
            assert_eq!(judge(r, true, true).await, (effect, safe));
        }
        let mut filtered = reply(403, "provider_requested_model_filtered", json!({}));
        filtered
            .headers_mut()
            .insert("x-tokenswitch-upstream-sent", "0".parse().unwrap());
        filtered
            .headers_mut()
            .insert("x-tokenswitch-error-scope", "provider".parse().unwrap());
        assert_eq!(judge(filtered, true, true).await, (Effect::Binding, false));
    }

    #[tokio::test]
    async fn the_original_usage_limit_body_sets_the_recovery_time() {
        // The first refusal is relayed as is: a type, no code and no header.
        let body =
            json!({"error":{"type":"usage_limit_reached","message":"x","resets_in_seconds":7200}});
        let v = classify(reply(429, "", body), true, true, now() + 2000).await;
        assert_eq!((v.effect, v.retry, v.after), (Effect::Account, true, 7200));
        let detail = json!({"detail":"The 'm' model is not supported when using Codex with a ChatGPT account."});
        assert_eq!(
            judge(reply(400, "", detail), true, true).await,
            (Effect::Denied, false)
        );
    }

    #[tokio::test]
    async fn router_failures_depend_on_whether_the_request_left() {
        for status in [404, 502, 503] {
            assert_eq!(
                judge(reply(status, "", json!({})), false, false).await,
                (Effect::Client, true)
            );
        }
        for status in [503, 504] {
            assert_eq!(
                judge(reply(status, "", json!({})), false, true).await,
                (Effect::Suspect, false)
            );
        }
        let mut r = reply(502, "", json!({}));
        r.extensions_mut().insert(IngressRejected);
        assert_eq!(judge(r, false, true).await, (Effect::Neutral, true));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_wait_releases_its_per_buyer_slot() {
        let held: Vec<_> = (0..3).map(|_| Waiter::acquire("one").unwrap()).collect();
        let pending = tokio::spawn(capacity_wait("one", 500, 1));
        tokio::task::yield_now().await;
        assert!(Waiter::acquire("one").is_none());
        assert!(Waiter::acquire("two").is_some());
        pending.abort();
        let _ = pending.await;
        assert!(Waiter::acquire("one").is_some());
        drop(held);
        assert!(!QUEUED.lock().unwrap().contains_key("one"));
    }

    #[test]
    fn a_stop_reaches_only_its_running_order() {
        let token = CancellationToken::new();
        RUNNING
            .lock()
            .unwrap()
            .insert("tm_stop_test".into(), token.clone());
        notify_stop("tm_other");
        assert!(!token.is_cancelled());
        notify_stop("tm_stop_test");
        assert!(token.is_cancelled());
        RUNNING.lock().unwrap().remove("tm_stop_test");
    }
}

pub(super) fn quote(t: &pricing::Terms, model: &str, supplier: &str, api: Api) -> Result<String> {
    Ok(hash(encode(&json!([
        model,
        api,
        supplier,
        t.price_key,
        t.product_revision,
        t.commission_version,
        t.commission_bps,
        t.coefficient_ppm,
        t.tier,
        t.price,
        evidence::STOP_LIMIT
    ]))?))
}
fn cancelled(c: &Connection, buyer: &str, key: &str, idem: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_stopped_intents WHERE buyer=?1 AND key_id=?2 AND idem=?3)",params![buyer,key,idem],|r|r.get(0))?)
}
pub(super) fn cancel_report(
    c: &Connection,
    buyer: &str,
    key: Option<&str>,
    id: &str,
    ts: i64,
) -> Result<Value> {
    let accepted = billing::cancel_tx(c, buyer, key, id, ts)?;
    let raw:String=c.query_row("SELECT json_object('orderId',o.id,'status',o.status,'reason',o.reason,
     'paidUnits',cast(o.paid_units as text),'trialValueUnits',cast(o.trial_value_units AS TEXT),'feePolicyVersion',CASE WHEN t.order_id IS NULL THEN 1 ELSE 2 END,
     'revision',coalesce(r.revision,0),'stopCeilingUnits',cast(t.stop_limit as text),
     'chargeSource',json_extract(t.stop_json,'$.basis'),'stopState',CASE
       WHEN o.cancel_ms IS NOT NULL AND (o.status IN ('active','buyer_cancelled') OR t.stop_json IS NOT NULL) THEN 'accepted'
       WHEN o.status='active' AND t.candidate_ms IS NULL THEN 'expired'
       WHEN o.status IN ('active','awaiting_usage') THEN 'completing' ELSE 'finished' END)
     FROM token_market_orders o LEFT JOIN token_market_contracts t ON t.order_id=o.id
     LEFT JOIN token_market_reviews r ON r.order_id=o.id WHERE o.id=?1",params![id],|r|r.get(0))?;
    let mut report: Value = decode(&raw)?;
    report["accepted"] = json!(accepted);
    Ok(report)
}
pub(super) fn intent_tx(
    c: &Connection,
    h: &HeaderMap,
    buyer: &str,
    key: &str,
    action: &str,
    ts: i64,
) -> Result<Value> {
    if !matches!(action, "lookup" | "cancel") {
        return Err(invalid("unknown intent action"));
    }
    let nonce =
        header_text(h, "idempotency-key")?.ok_or_else(|| invalid("Idempotency-Key required"))?;
    let idem = hash(json!([key, nonce]).to_string());
    let order = c
        .query_row(
            "SELECT id, CASE WHEN status IN ('failed','interrupted') AND paid_units=0 AND cancel_ms IS NULL
                THEN EXISTS(SELECT 1 FROM token_market_keys WHERE id=?2 AND fallback_model IS NOT NULL)
                ELSE 0 END
             FROM token_market_orders WHERE buyer=?1 AND key_id=?2 AND idem IN (?3,?4)
             ORDER BY status IN ('failed','interrupted'), idem=?4 DESC LIMIT 1",
            params![buyer, key, idem, billing::fallback_idem(&idem)],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_,bool>(1)?)),
        )
        .optional()?;
    if let Some((id, between_orders)) = order {
        if action == "cancel" {
            if between_orders {
                // The second admission checks this same marker under the write lock.
                c.execute(
                    "INSERT OR IGNORE INTO token_market_stopped_intents VALUES(?1,?2,?3,?4)",
                    params![buyer, key, idem, ts],
                )?;
                return Ok(json!({"orderId":id,"status":"stopped","accepted":true}));
            }
            return cancel_report(c, buyer, Some(key), &id, ts);
        }
        let accepted = false;
        let (status, paid, trial): (String, i64, Option<i64>) = c.query_row(
            "SELECT status,paid_units,trial_value_units FROM token_market_orders WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let mut v =
            json!({"orderId":id,"status":status,"accepted":accepted,"paidUnits":paid.to_string()});
        if let Some(value) = trial {
            v["trialValueUnits"] = json!(value.to_string());
        }
        return Ok(v);
    }
    let mut stopped = cancelled(c, buyer, key, &idem)?;
    if !stopped && action == "cancel" {
        if c.query_row("SELECT count(*)>=4096 OR count(*) FILTER(WHERE created_ms>?2)>=120 FROM token_market_stopped_intents WHERE buyer=?1",params![buyer,ts-60000],|r|r.get::<_,bool>(0))? {
    return Err(AppError::RateLimited{message:"Too many pre-admission cancellations".into(),retry_after_secs:60})
   }
        c.execute(
            "INSERT INTO token_market_stopped_intents VALUES(?1,?2,?3,?4)",
            params![buyer, key, idem, ts],
        )?;
        stopped = true;
    }
    Ok(json!({"status":if stopped{"stopped"}else{"unknown"},"accepted":stopped}))
}
pub(super) fn wake(v: &Value) {
    if v["accepted"] == true
        && let Some(id) = v["orderId"].as_str()
    {
        notify_stop(id)
    }
}
