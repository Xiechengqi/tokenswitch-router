use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::ServerState;
use crate::db::{OptionalExtension, params};
use crate::error::AppError;
use crate::market_access;
use crate::market_provider_rank as rank;
use crate::share_daily::supply::{self, DailySupply};
use crate::token_market::listing_notices::ReadyShares;

const PUBLIC_CACHE_CONTROL: &str = "public, max-age=60, stale-while-revalidate=300";
const OFFERS_CACHE_CONTROL: &str = "public, max-age=5";
const GENERATION_STALE_AFTER_SECS: i64 =
    2 * crate::market_provider_rank::REFRESH_INTERVAL_SECS as i64;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderRankGenerationView {
    pub id: String,
    pub ranked_count: i64,
    pub algorithm_version: String,
    pub published_at: String,
    pub stale: bool,
    pub weights: MarketProviderRankWeightsView,
    pub minimum_independent_buyers: i64,
    pub minimum_observation_days: i64,
    pub windows: MarketProviderRankWindowsView,
    pub refresh_interval_secs: u64,
}

/// How far back each signal looks, so the method view can say it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderRankWindowsView {
    pub share_quality_days: i64,
    pub host_quality_days: i64,
    pub effective_choice_days: i64,
    pub fulfillment_days: i64,
    pub performance_days: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderRankWeightsView {
    pub service_quality: u8,
    pub effective_choice: u8,
    pub fulfillment: u8,
    pub supply_breadth: u8,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderRankComponentsView {
    pub service_quality_bps: i64,
    pub effective_choice_bps: i64,
    pub fulfillment_bps: i64,
    pub supply_breadth_bps: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MarketProviderInventoryView {
    pub daily_share_count: i64,
    pub daily_available_count: i64,
    pub token_share_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_ready_count: Option<i64>,
    pub has_token_market: bool,
    pub active_share_count: i64,
    pub available_share_seats: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub seats_retired: bool,
    pub host_total: i64,
    pub idle_host_total: i64,
    pub country_count: i64,
    pub app_count: i64,
    pub has_share_market: bool,
    pub has_client_market: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ClientReclaims {
    pub(crate) reclaimed: i64,
    pub(crate) rentals: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderQualityView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_buyer_count: Option<i64>,
    pub share_probe_successes: i64,
    pub share_probe_total: i64,
    pub share_service_seconds: i64,
    pub share_down_seconds: i64,
    pub host_online_samples: i64,
    pub host_observed_samples: i64,
    pub fulfillment_successes: i64,
    pub fulfillment_total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced_refunds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) client_reclaims: Option<ClientReclaims>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderPerformanceView {
    pub average_ttft_ms: Option<f64>,
    pub average_tps: Option<f64>,
    pub sample_count: i64,
    pub display_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderView {
    pub id: String,
    pub display_name: String,
    pub official: bool,
    pub status: String,
    pub rank_state: String,
    pub rank_position: Option<i64>,
    /// Places gained (positive) or lost since the generation a day earlier
    /// under the same algorithm; absent when either generation left the
    /// Provider unranked, or no comparable generation exists yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank_change: Option<i64>,
    pub score_bps: Option<i64>,
    pub components: MarketProviderRankComponentsView,
    pub independent_buyer_count: i64,
    pub observation_days: i64,
    pub inventory: MarketProviderInventoryView,
    pub quality: MarketProviderQualityView,
    pub performance: MarketProviderPerformanceView,
    pub exploration: bool,
    pub joined_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderListView<'a> {
    pub generation: MarketProviderRankGenerationView,
    /// Borrowed from the shared list cache; serialized without copying it.
    pub providers: &'a [MarketProviderView],
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderShareSupplyView {
    pub listing_id: String,
    /// Public catalog key, so a row can open the same Share in Share Market.
    pub share_id: String,
    pub share_name: String,
    pub apps: Vec<String>,
    /// Which model provider the Share serves, so the detail can group by logo.
    pub provider_identity: crate::provider_presentation::PublicProviderIdentity,
    pub available_seats: i64,
    pub total_seats: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderClientSupplyView {
    pub country_code: String,
    pub idle_hosts: i64,
    pub total_hosts: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClientOffer {
    country_code: String,
    cycle_price_minor: i64,
    free_days: Option<i64>,
    trial_hours: i64,
    needs_approval: bool,
    idle_hosts: i64,
    total_hosts: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketProviderDetailView {
    #[serde(flatten)]
    pub provider: MarketProviderView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) seller_record: Option<crate::share_daily::SellerRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) client_record: Option<crate::online_client_market::RentalRecord>,
    pub daily_supply: Vec<DailySupply>,
    pub share_supply: Vec<MarketProviderShareSupplyView>,
    pub client_supply: Vec<MarketProviderClientSupplyView>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredMetrics {
    #[serde(default)]
    paid_buyer_count: Option<i64>,
    #[serde(default)]
    share_probe_successes: i64,
    #[serde(default)]
    share_probe_total: i64,
    #[serde(default)]
    share_service_seconds: i64,
    #[serde(default)]
    share_down_seconds: i64,
    #[serde(default)]
    host_online_samples: i64,
    #[serde(default)]
    host_observed_samples: i64,
    #[serde(default)]
    fulfillment_successes: i64,
    #[serde(default)]
    fulfillment_total: i64,
    #[serde(default)]
    forced_refunds: Option<i64>,
    #[serde(default)]
    client_reclaims: Option<ClientReclaims>,
    #[serde(flatten)]
    inventory: MarketProviderInventoryView,
    #[serde(default)]
    performance_samples: i64,
}

#[derive(Debug, Clone)]
struct InternalProviderView {
    public: MarketProviderView,
}

pub fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/market-providers", get(list_market_providers))
        .route("/v1/market-providers/offers", get(market_provider_offers))
        .route("/v1/market-providers/:id", get(get_market_provider))
        .route("/v1/account/market-provider", get(get_my_market_provider))
        .route(
            "/v1/account/market-provider/display-name",
            put(update_my_display_name),
        )
}

fn map_db(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

// Count the published entries before filtering out profiles retired since publication.
const LATEST_PUBLISHED: &str = "SELECT g.id, g.algorithm_version, g.published_at,
        (SELECT COUNT(*) FROM market_provider_rank_entries
         WHERE generation_id = g.id AND rank_state = 'ranked') AS ranked_count
    FROM market_provider_rank_generations g
    WHERE g.state = 'published' ORDER BY g.published_at DESC, g.created_at DESC LIMIT 1";
const PUBLIC_PROFILE: &str = "profile.status IN ('active', 'paused')";

pub(crate) fn latest_generation_row(
    conn: &crate::db::Connection,
) -> Result<Option<(String, String, String, i64)>, AppError> {
    conn.query_row(LATEST_PUBLISHED, [], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })
    .optional()
    .map_err(map_db("read public Market Provider generation"))
}

fn latest_generation_view(
    conn: &crate::db::Connection,
    now: DateTime<Utc>,
) -> Result<MarketProviderRankGenerationView, AppError> {
    let row = latest_generation_row(conn)?.ok_or_else(|| AppError::Coded {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "provider_rank_not_ready",
        message: "Market Provider rank is not ready".into(),
        details: serde_json::Value::Null,
    })?;
    let stale = parse_timestamp(&row.2)
        .is_none_or(|published| now - published > Duration::seconds(GENERATION_STALE_AFTER_SECS));
    Ok(MarketProviderRankGenerationView {
        id: row.0,
        algorithm_version: row.1,
        published_at: row.2,
        ranked_count: row.3,
        stale,
        weights: MarketProviderRankWeightsView {
            service_quality: rank::RANK_WEIGHTS.service_quality,
            effective_choice: rank::RANK_WEIGHTS.effective_choice,
            fulfillment: rank::RANK_WEIGHTS.fulfillment,
            supply_breadth: rank::RANK_WEIGHTS.supply_breadth,
        },
        minimum_independent_buyers: rank::MIN_INDEPENDENT_BUYERS,
        minimum_observation_days: rank::MIN_OBSERVATION_DAYS,
        windows: MarketProviderRankWindowsView {
            share_quality_days: rank::SHARE_QUALITY_WINDOW_DAYS,
            host_quality_days: rank::HOST_QUALITY_WINDOW_DAYS,
            effective_choice_days: rank::SELECTION_WINDOW_DAYS,
            fulfillment_days: rank::FULFILLMENT_WINDOW_DAYS,
            performance_days: rank::PERFORMANCE_WINDOW_DAYS,
        },
        refresh_interval_secs: rank::REFRESH_INTERVAL_SECS,
    })
}

fn provider_not_found() -> AppError {
    AppError::Coded {
        status: StatusCode::NOT_FOUND,
        code: "provider_not_found",
        message: "Market Provider not found".into(),
        details: serde_json::Value::Null,
    }
}

pub(crate) fn public_provider_display_name(profile_id: &str, stored: &str) -> String {
    let stored = stored.trim();
    if !stored.is_empty() && stored.chars().count() <= 80 && !stored.contains('@') {
        return stored.to_string();
    }
    crate::market_provider_identity::default_display_name(profile_id)
}

pub(crate) fn provider_name(
    id: &str,
    stored: &str,
    email: &str,
    official_email: Option<&str>,
) -> (String, bool) {
    if official_email == Some(email) {
        ("Official Provider".into(), true)
    } else {
        (public_provider_display_name(id, stored), false)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SellerProfile {
    id: String,
    display_name: String,
    official: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    rank_position: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ranked_count: Option<i64>,
}

/// Read after the page snapshot has closed. A failed optional read then
/// rolls back on its own, without any more work on that transaction.
pub(crate) async fn public_seller_profiles<'a>(
    state: &ServerState,
    sellers: impl IntoIterator<Item = &'a str>,
) -> HashMap<String, SellerProfile> {
    let sellers = sellers.into_iter().collect::<HashSet<_>>();
    if sellers.is_empty() {
        return HashMap::new();
    }
    let ids = json!(sellers).to_string();
    let official_email = state
        .config
        .official_provider_email()
        .map(|s| s.trim().to_ascii_lowercase());
    state
        .store
        .read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "WITH latest AS MATERIALIZED ({LATEST_PUBLISHED})
             SELECT profile.user_id, profile.id, profile.display_name, profile.canonical_email,
                    CASE WHEN entry.rank_state = 'ranked' THEN entry.rank_position END,
                    latest.ranked_count
             FROM latest
             JOIN market_provider_rank_entries entry ON entry.generation_id = latest.id
             JOIN market_provider_profiles profile ON profile.id = entry.market_provider_id
             WHERE {PUBLIC_PROFILE} AND profile.user_id IN (SELECT value FROM json_each(?1))"
            ))?;
            let rows = stmt.query_map(params![ids], |row| {
                let id = row.get::<_, String>(1)?;
                let rank_position = row.get(4)?;
                let ranked_count: i64 = row.get(5)?;
                let (display_name, official) = provider_name(
                    &id,
                    &row.get::<_, String>(2)?,
                    &row.get::<_, String>(3)?,
                    official_email.as_deref(),
                );
                Ok((
                    row.get(0)?,
                    SellerProfile {
                        id,
                        display_name,
                        official,
                        rank_position,
                        ranked_count: rank_position.map(|_| ranked_count),
                    },
                ))
            })?;
            Ok(rows.collect::<crate::db::Result<_>>()?)
        })
        .await
        .unwrap_or_else(|_| {
            tracing::warn!("public Share seller profiles unavailable");
            HashMap::new()
        })
}

fn internal_provider_views(
    conn: &crate::db::Connection,
    generation_id: &str,
    official_email: Option<&str>,
) -> Result<Vec<InternalProviderView>, AppError> {
    let official_email = official_email.map(|value| value.trim().to_ascii_lowercase());
    let rows = conn
        .prepare(&format!(
            "SELECT profile.id, profile.user_id, profile.canonical_email,
                    profile.display_name, profile.status, profile.created_at,
                    entry.rank_state, entry.rank_position, entry.score_bps,
                    entry.service_quality_bps, entry.effective_choice_bps,
                    entry.fulfillment_bps, entry.supply_breadth_bps,
                    entry.independent_buyer_count, entry.observation_days,
                    entry.ttft_ms, entry.tps, entry.metrics_json,
                    previous.rank_position
             FROM market_provider_rank_entries entry
             JOIN market_provider_profiles profile ON profile.id = entry.market_provider_id
             LEFT JOIN market_provider_rank_entries previous
               ON previous.market_provider_id = entry.market_provider_id
              AND previous.rank_state = 'ranked'
              AND previous.generation_id = (
                  SELECT earlier.id FROM market_provider_rank_generations earlier
                  JOIN market_provider_rank_generations current ON current.id = ?1
                  WHERE earlier.state = 'published'
                    AND earlier.algorithm_version = current.algorithm_version
                    AND julianday(earlier.published_at)
                        <= julianday(current.published_at) - 1.0
                  ORDER BY earlier.published_at DESC LIMIT 1
              )
             WHERE entry.generation_id = ?1
               AND {PUBLIC_PROFILE}
             ORDER BY CASE WHEN entry.rank_state = 'ranked' THEN 0 ELSE 1 END,
                      entry.rank_position, profile.id"
        ))
        .and_then(|mut statement| {
            statement
                .query_map(params![generation_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<i64>>(7)?,
                        row.get::<_, Option<i64>>(8)?,
                        row.get::<_, i64>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, i64>(12)?,
                        row.get::<_, i64>(13)?,
                        row.get::<_, i64>(14)?,
                        row.get::<_, Option<f64>>(15)?,
                        row.get::<_, Option<f64>>(16)?,
                        row.get::<_, String>(17)?,
                        row.get::<_, Option<i64>>(18)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(map_db("read public Market Provider rank"))?;
    let mut providers = Vec::with_capacity(rows.len());
    for row in rows {
        let mut metrics = serde_json::from_str::<StoredMetrics>(&row.17).map_err(|error| {
            AppError::Internal(format!(
                "decode published Market Provider metrics failed: {error}"
            ))
        })?;
        metrics.inventory.update_market_flags();
        let (display_name, official) =
            provider_name(&row.0, &row.3, &row.2, official_email.as_deref());
        providers.push(InternalProviderView {
            public: MarketProviderView {
                id: row.0,
                display_name,
                official,
                status: row.4,
                rank_change: match (row.18, row.7) {
                    (Some(previous), Some(current)) if row.6 == "ranked" => {
                        Some(previous - current)
                    }
                    _ => None,
                },
                rank_state: row.6,
                rank_position: row.7,
                score_bps: row.8,
                components: MarketProviderRankComponentsView {
                    service_quality_bps: row.9,
                    effective_choice_bps: row.10,
                    fulfillment_bps: row.11,
                    supply_breadth_bps: row.12,
                },
                independent_buyer_count: row.13,
                observation_days: row.14,
                inventory: metrics.inventory,
                quality: MarketProviderQualityView {
                    paid_buyer_count: metrics.paid_buyer_count,
                    share_probe_successes: metrics.share_probe_successes,
                    share_probe_total: metrics.share_probe_total,
                    share_service_seconds: metrics.share_service_seconds,
                    share_down_seconds: metrics.share_down_seconds,
                    host_online_samples: metrics.host_online_samples,
                    host_observed_samples: metrics.host_observed_samples,
                    fulfillment_successes: metrics.fulfillment_successes,
                    fulfillment_total: metrics.fulfillment_total,
                    forced_refunds: metrics.forced_refunds,
                    client_reclaims: metrics.client_reclaims,
                },
                performance: MarketProviderPerformanceView {
                    average_ttft_ms: row.15,
                    average_tps: row.16,
                    sample_count: metrics.performance_samples,
                    display_only: true,
                },
                exploration: false,
                joined_at: row.5,
            },
        });
    }
    Ok(providers)
}

fn exploration_key(generation_id: &str, provider_id: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(generation_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(provider_id.as_bytes());
    hasher.finalize().into()
}

/// The name Share Market cards show (the subdomain). A Share's own name is
/// free text that is often its owner's email, so it never leaves here; a
/// Share without a subdomain gets a stable anonymous label instead.
pub(crate) fn public_share_name(listing_id: &str, subdomain: &str) -> String {
    let subdomain = subdomain.trim();
    if !subdomain.is_empty() && !subdomain.contains('@') {
        return subdomain.to_string();
    }
    let digest = Sha256::digest(listing_id.as_bytes());
    format!("Share {}", &hex::encode(digest)[..8].to_ascii_uppercase())
}

/// Formal rank first, with a few collecting Providers given exploration slots
/// so new supply can earn its first buyers. Paused Providers keep their rank
/// number but move to the end: they are not taking new buyers right now.
fn recommended_order(
    generation_id: &str,
    providers: Vec<InternalProviderView>,
) -> Vec<InternalProviderView> {
    let (open, paused): (Vec<_>, Vec<_>) = providers
        .into_iter()
        .partition(|provider| provider.public.status != "paused");
    let (mut ranked, mut collecting): (Vec<_>, Vec<_>) = open
        .into_iter()
        .partition(|provider| provider.public.rank_state == "ranked");
    collecting.sort_by_key(|provider| exploration_key(generation_id, &provider.public.id));
    let exploration_count = collecting.len().min(ranked.len().div_ceil(5).max(1));
    for (index, mut provider) in collecting.drain(..exploration_count).enumerate() {
        provider.public.exploration = true;
        let insertion = (3 + index * 6).min(ranked.len());
        ranked.insert(insertion, provider);
    }
    ranked.extend(collecting);
    ranked.extend(paused);
    ranked
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderListKey {
    generation_id: String,
    official_email: Option<String>,
    profile_count: i64,
    profiles_updated_at: String,
    seats_retired: bool,
}

/// The list also tracks the live seat policy between rank generations.
/// Anonymous traffic reuses it without re-reading every rank entry.
static PROVIDER_LIST_CACHE: Mutex<Option<(ProviderListKey, Arc<Vec<MarketProviderView>>)>> =
    Mutex::new(None);

fn published_providers(
    conn: &crate::db::Connection,
    generation_id: &str,
    official_email: Option<&str>,
) -> Result<Arc<Vec<MarketProviderView>>, AppError> {
    let (profile_count, profiles_updated_at, seats_retired) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(MAX(updated_at), ''),
                    (SELECT sales_enabled FROM share_daily_policy WHERE id=1)
             FROM market_provider_profiles",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(map_db("read Market Provider profile revision"))?;
    let key = ProviderListKey {
        generation_id: generation_id.to_string(),
        official_email: official_email.map(|value| value.trim().to_ascii_lowercase()),
        profile_count,
        profiles_updated_at,
        seats_retired,
    };
    if let Some((cached_key, providers)) = PROVIDER_LIST_CACHE
        .lock()
        .ok()
        .and_then(|cache| cache.clone())
        && cached_key == key
    {
        return Ok(providers);
    }
    let providers = Arc::new(
        recommended_order(
            generation_id,
            internal_provider_views(conn, generation_id, official_email)?,
        )
        .into_iter()
        .map(|mut provider| {
            provider.public.inventory.seats_retired = seats_retired;
            provider.public
        })
        .collect::<Vec<_>>(),
    );
    if let Ok(mut cache) = PROVIDER_LIST_CACHE.lock() {
        *cache = Some((key, providers.clone()));
    }
    Ok(providers)
}

fn if_none_match_matches(raw: &str, etag: &str) -> bool {
    raw.split(',').any(|candidate| {
        let candidate = candidate.trim();
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
    })
}

fn public_json<T: Serialize>(headers: &HeaderMap, value: &T) -> Result<Response, AppError> {
    let body = serde_json::to_vec(value).map_err(|error| {
        AppError::Internal(format!("encode public Provider response failed: {error}"))
    })?;
    let digest = Sha256::digest(&body);
    let etag = format!("\"{}\"", hex::encode(digest));
    if headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| if_none_match_matches(value, &etag))
    {
        let mut response = Response::new(axum::body::Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(PUBLIC_CACHE_CONTROL),
        );
        response.headers_mut().insert(
            header::ETAG,
            HeaderValue::from_str(&etag)
                .map_err(|_| AppError::Internal("invalid Provider ETag".into()))?,
        );
        return Ok(response);
    }
    let mut response = Response::new(axum::body::Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(PUBLIC_CACHE_CONTROL),
    );
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag)
            .map_err(|_| AppError::Internal("invalid Provider ETag".into()))?,
    );
    Ok(response)
}

async fn list_market_providers(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let conn = state.store.conn.lock().await;
    let generation = latest_generation_view(&conn, Utc::now())?;
    let providers = published_providers(
        &conn,
        &generation.id,
        state.config.official_provider_email(),
    )?;
    drop(conn);
    public_json(
        &headers,
        &MarketProviderListView {
            generation,
            providers: &providers,
        },
    )
}

async fn market_provider_offers(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let store = &state.store;
    let slot = {
        let mut cache = store.market_provider_offers.lock().await;
        if let Some((at, _)) = cache.get()
            && at.elapsed() >= std::time::Duration::from_secs(5)
        {
            *cache = Default::default();
        }
        cache.clone()
    };
    let (_, value) = slot
        .get_or_try_init(|| async {
            let market = store.market_email.clone();
            let value = store
                .read(move |c| {
                    let now = Utc::now();
                    let generation = latest_generation_view(c, now)?;
                    let ts = now.timestamp_millis();
                    let offers = supply::for_providers(c, &generation.id, ts)?;
                    // Classify the public model IDs once using the market guide's rules.
                    // In particular, a relay's declared provider says nothing about its models.
                    let families: BTreeMap<_, _> = offers
                        .values()
                        .flatten()
                        .flat_map(|item| &item.models)
                        .filter_map(|id| {
                            crate::market_guide::model_family(&id.to_ascii_lowercase())
                                .map(|family| (id, family))
                        })
                        .collect();
                    let mut view = json!({"offers": offers, "modelFamilies": families});
                    crate::share_daily::source::attach(c, &market, &mut view, ts)?;
                    attach_client_offers(c, &generation.id, None, &mut view);
                    Ok(view)
                })
                .await?;
            Ok::<_, AppError>((std::time::Instant::now(), value))
        })
        .await?;
    offers_json(&headers, value)
}

fn offers_json(headers: &HeaderMap, value: &serde_json::Value) -> Result<Response, AppError> {
    let mut response = public_json(headers, value)?;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(OFFERS_CACHE_CONTROL),
    );
    Ok(response)
}

fn share_supply(
    conn: &crate::db::Connection,
    profile_id: &str,
) -> Result<Vec<MarketProviderShareSupplyView>, AppError> {
    conn.prepare(
        "SELECT listing.id, share.share_id, COALESCE(share.subdomain, ''),
                EXISTS(SELECT 1 FROM share_bindings binding
                       WHERE binding.share_id = listing.share_id
                         AND binding.app_type = 'claude'
                         AND COALESCE(share.enabled_claude, 0) != 0),
                EXISTS(SELECT 1 FROM share_bindings binding
                       WHERE binding.share_id = listing.share_id
                         AND binding.app_type = 'codex'
                         AND COALESCE(share.enabled_codex, 0) != 0),
                EXISTS(SELECT 1 FROM share_bindings binding
                       WHERE binding.share_id = listing.share_id
                         AND binding.app_type = 'gemini'
                         AND COALESCE(share.enabled_gemini, 0) != 0),
                COUNT(DISTINCT CASE WHEN seat.status = 'available'
                                         AND seat.retired_at IS NULL
                                    THEN seat.id END),
                COUNT(DISTINCT CASE
                    WHEN seat.status IN ('available', 'reserved', 'occupied', 'revoking')
                         AND seat.retired_at IS NULL THEN seat.id END),
                COALESCE(share.bindings_json, '{}'), share.app_providers_json
         FROM share_market_listings listing
         JOIN shares share ON share.share_id = listing.share_id
         LEFT JOIN share_market_seats seat ON seat.listing_id = listing.id
         WHERE listing.market_provider_id = ?1
           AND listing.status = 'active' AND listing.deleted_at IS NULL
           AND share.share_status = 'active'
           AND lower(COALESCE(share.owner_email, '')) = lower(listing.owner_email)
           AND EXISTS (
               SELECT 1 FROM share_market_seats visible_seat
               WHERE visible_seat.listing_id = listing.id
                 AND visible_seat.retired_at IS NULL
                 AND visible_seat.status IN ('available', 'reserved', 'occupied', 'revoking')
           )
         GROUP BY listing.id, share.share_id, share.subdomain,
                  share.enabled_claude, share.enabled_codex, share.enabled_gemini,
                  share.bindings_json, share.app_providers_json
         ORDER BY listing.created_at, listing.id",
    )
    .and_then(|mut statement| {
        statement
            .query_map(params![profile_id], |row| {
                let listing_id = row.get::<_, String>(0)?;
                let subdomain = row.get::<_, String>(2)?;
                let mut apps = Vec::new();
                if row.get::<_, i64>(3)? != 0 {
                    apps.push("claude".into());
                }
                if row.get::<_, i64>(4)? != 0 {
                    apps.push("codex".into());
                }
                if row.get::<_, i64>(5)? != 0 {
                    apps.push("gemini".into());
                }
                let bindings_json = row.get::<_, String>(8)?;
                let app_providers_json = row.get::<_, Option<String>>(9)?;
                Ok(MarketProviderShareSupplyView {
                    share_name: public_share_name(&listing_id, &subdomain),
                    share_id: row.get(1)?,
                    listing_id,
                    apps,
                    provider_identity: crate::provider_presentation::identity_from_json(
                        &bindings_json,
                        app_providers_json.as_deref(),
                    ),
                    available_seats: row.get(6)?,
                    total_seats: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
    })
    .map_err(map_db("read Market Provider Share supply"))
}

fn client_supply(
    conn: &crate::db::Connection,
    profile_id: &str,
) -> Result<Vec<MarketProviderClientSupplyView>, AppError> {
    conn.prepare(
        "SELECT COALESCE(NULLIF(upper(trim(l.country_code)), ''), '—') AS country,
                SUM(l.availability='available'),COUNT(*)
           FROM online_client_supply l JOIN market_provider_profiles p ON p.user_id=l.seller_id
          WHERE p.id=?1 AND l.state='listed' GROUP BY country ORDER BY country",
    )
    .and_then(|mut statement| {
        statement
            .query_map(params![profile_id], |row| {
                Ok(MarketProviderClientSupplyView {
                    country_code: row.get(0)?,
                    idle_hosts: row.get(1)?,
                    total_hosts: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
    })
    .map_err(map_db("read Market Provider Client supply"))
}

// Approval depends only on the seller and whether the price is zero, so each
// SQL group has one policy. Keep this read out of the rank inventory path.
fn client_offers(
    conn: &crate::db::Connection,
    generation: &str,
    only: Option<&str>,
) -> Result<BTreeMap<String, Vec<ClientOffer>>, AppError> {
    let rows = conn.prepare(
        "SELECT p.id,l.seller_id,COALESCE(NULLIF(upper(trim(l.country_code)), ''), '—') AS country,
                l.cycle_price_minor,l.free_days,l.trial_hours,SUM(l.availability='available'),COUNT(*)
           FROM online_client_supply l JOIN market_provider_profiles p ON p.user_id=l.seller_id
           JOIN market_provider_rank_entries e ON e.market_provider_id=p.id
          WHERE e.generation_id=?1 AND p.status IN ('active','paused') AND l.state='listed'
            AND (?2 IS NULL OR p.id=?2)
          GROUP BY p.id,l.seller_id,country,l.cycle_price_minor,l.free_days,l.trial_hours
          ORDER BY country,l.free_days,l.trial_hours",
    )?
    .query_map(params![generation, only], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?,
            r.get::<_, i64>(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
    })?
    .collect::<crate::db::Result<Vec<_>>>()?;
    let page = conn.page();
    page.page_keys(crate::db::By::Seller, rows.iter().map(|r| r.1.as_str()));
    let mut groups = BTreeMap::<String, Vec<ClientOffer>>::new();
    for (id, seller, country_code, price, free_days, trial_hours, idle_hosts, total_hosts) in rows {
        let mode = market_access::product_policy_mode_tx(
            &page,
            &seller,
            market_access::PRODUCT_CLIENT_HOST,
            market_access::pricing_kind_for_rate((price > 0).then_some(price)),
        )?;
        groups.entry(id).or_default().push(ClientOffer {
            country_code,
            cycle_price_minor: price,
            free_days,
            trial_hours,
            needs_approval: mode == market_access::MODE_WHITELIST,
            idle_hosts,
            total_hosts,
        });
    }
    for offers in groups.values_mut() {
        // Stable ties retain the country and term order from SQL.
        offers.sort_by_key(|o| (o.idle_hosts == 0, o.cycle_price_minor, o.needs_approval));
    }
    Ok(groups)
}

fn attach_client_offers(
    conn: &crate::db::Connection,
    generation: &str,
    only: Option<&str>,
    view: &mut serde_json::Value,
) {
    match client_offers(conn, generation, only) {
        Ok(mut groups) => match only {
            Some(id) => {
                if let Some(offers) = groups.remove(id) {
                    view["clientOffers"] = json!(offers);
                }
            }
            None => view["clients"] = json!(groups),
        },
        Err(error) => tracing::warn!(%error, "Client offers unavailable for Market Providers"),
    }
}

async fn get_market_provider(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let conn = state.store.conn.lock().await;
    let now = Utc::now();
    let generation = latest_generation_view(&conn, now)?;
    let provider = published_providers(
        &conn,
        &generation.id,
        state.config.official_provider_email(),
    )?
    .iter()
    .find(|provider| provider.id == id)
    .cloned()
    .ok_or_else(provider_not_found)?;
    let ts = now.timestamp_millis();
    let ready = state.store.token_market_readiness.snapshot(ts);
    let mut detail = json!(
        live_supply(&conn, Some(&id), ts, ready.as_deref())?
            .remove(&id)
            .ok_or_else(provider_not_found)?
            .detail(&conn, provider, ts)?
    );
    crate::share_daily::source::attach(&conn, &state.store.market_email, &mut detail, ts)?;
    attach_client_offers(&conn, &generation.id, Some(&id), &mut detail);
    drop(conn);
    offers_json(&headers, &detail)
}

#[derive(Default)]
pub(crate) struct LiveSupply {
    pub seller_id: Option<String>,
    pub inventory: MarketProviderInventoryView,
    pub token_only: i64,
    daily: Vec<DailySupply>,
    seats: Vec<MarketProviderShareSupplyView>,
    clients: Vec<MarketProviderClientSupplyView>,
}

impl LiveSupply {
    fn detail(
        self,
        conn: &crate::db::Connection,
        mut provider: MarketProviderView,
        ts: i64,
    ) -> Result<MarketProviderDetailView, AppError> {
        let client_record = self
            .seller_id
            .as_deref()
            .filter(|_| self.inventory.has_client_market)
            .and_then(|id| {
                crate::online_client_market::rental_records(conn, [id], ts / 1000).remove(id)
            });
        let seller_record = match self.seller_id {
            Some(id) => crate::share_daily::provider_record(conn, &id, ts, !self.daily.is_empty())?,
            None => None,
        };
        // The list already read the live policy. Keep it out of rank metrics.
        provider.inventory = MarketProviderInventoryView {
            seats_retired: provider.inventory.seats_retired,
            ..self.inventory
        };
        Ok(MarketProviderDetailView {
            provider,
            seller_record,
            client_record,
            daily_supply: self.daily,
            share_supply: self.seats,
            client_supply: self.clients,
        })
    }
}

impl MarketProviderInventoryView {
    // Older generations store only the seat and host counts.
    fn update_market_flags(&mut self) {
        self.has_share_market = self.active_share_count > 0 || self.daily_share_count > 0;
        self.has_client_market = self.host_total > 0;
        self.has_token_market = self.token_share_count > 0;
    }
}

/// Read live offers once for the generation, or only the requested seller in
/// detail. Group by Share before counting Token listings that add a supply unit.
pub(crate) fn live_supply(
    conn: &crate::db::Connection,
    only: Option<&str>,
    ts: i64,
    ready: Option<&ReadyShares>,
) -> Result<HashMap<String, LiveSupply>, AppError> {
    let mut stmt = conn.prepare(
        "WITH listed(profile,share_id,daily,token) AS (
            SELECT p.id,o.share_id,1,0 FROM share_daily_offers o
            JOIN market_provider_profiles p ON p.user_id=o.provider_user_id
            WHERE (?1 IS NULL OR p.id=?1) AND o.status='active'
              AND (SELECT sales_enabled FROM share_daily_policy WHERE id=1)
            UNION ALL
            SELECT p.id,l.share_id,0,1 FROM token_market_listings l
            JOIN market_provider_profiles p ON p.user_id=l.seller
            WHERE (?1 IS NULL OR p.id=?1) AND l.retired_ms IS NULL AND l.applied_ms IS NOT NULL
              AND l.applied_ms<=?2 AND (l.expires_ms IS NULL OR l.expires_ms>?2)
              AND (SELECT enabled FROM token_market_settings WHERE id=1)
        ), items AS (
            SELECT profile,share_id,MAX(daily) AS daily,MAX(token) AS token
            FROM listed GROUP BY profile,share_id
        )
        SELECT p.id,p.user_id,MAX(i.daily),
               json_group_array(DISTINCT i.share_id) FILTER (WHERE i.token),
               COUNT(DISTINCT CASE WHEN i.token AND NOT i.daily THEN i.share_id END),
               GROUP_CONCAT(DISTINCT b.app_type)
        FROM market_provider_profiles p
        LEFT JOIN items i ON i.profile=p.id
        LEFT JOIN shares s ON s.share_id=i.share_id
        LEFT JOIN share_bindings b ON b.share_id=s.share_id AND (
            (b.app_type='claude' AND s.enabled_claude!=0)
            OR (b.app_type='codex' AND s.enabled_codex!=0)
            OR (b.app_type='gemini' AND s.enabled_gemini!=0))
        WHERE p.status IN ('active','paused') AND (?1 IS NULL OR p.id=?1)
          AND (?1 IS NOT NULL OR i.profile IS NOT NULL
               OR EXISTS (SELECT 1 FROM share_market_listings l WHERE l.market_provider_id=p.id
                          AND l.status='active' AND l.deleted_at IS NULL)
               OR EXISTS (SELECT 1 FROM online_client_supply c WHERE c.seller_id=p.user_id AND c.state='listed'))
        GROUP BY p.id")?;
    let mut result = HashMap::new();
    for row in stmt.query_map(params![only, ts], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<bool>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })? {
        let (id, seller, has_daily, token_ids, token_only, apps) = row?;
        let tokens: Vec<String> = serde_json::from_str(&token_ids)
            .map_err(|e| AppError::Internal(format!("decode listed Token Shares failed: {e}")))?;
        let token_share_count = tokens.len() as i64;
        let seats = share_supply(conn, &id)?;
        let clients = client_supply(conn, &id)?;
        let daily = match seller.as_deref().filter(|_| has_daily == Some(true)) {
            Some(seller) => supply::for_seller(conn, seller, ts, only.is_some())?,
            None => Vec::new(),
        };
        if only.is_none()
            && seats.is_empty()
            && clients.is_empty()
            && daily.is_empty()
            && token_share_count == 0
        {
            continue;
        }
        let mut inventory = MarketProviderInventoryView {
            daily_share_count: daily.len() as i64,
            daily_available_count: daily.iter().filter(|d| d.available).count() as i64,
            token_share_count,
            token_ready_count: ready
                .map(|set| tokens.iter().filter(|id| set.contains(*id)).count() as i64),
            ..Default::default()
        };
        apply_live_inventory(&mut inventory, &seats, &clients, apps.as_deref());
        result.insert(
            id,
            LiveSupply {
                seller_id: seller,
                inventory,
                token_only,
                daily,
                seats,
                clients,
            },
        );
    }
    Ok(result)
}

fn apply_live_inventory(
    inventory: &mut MarketProviderInventoryView,
    share_supply: &[MarketProviderShareSupplyView],
    client_supply: &[MarketProviderClientSupplyView],
    apps: Option<&str>,
) {
    inventory.active_share_count = share_supply.len() as i64;
    inventory.available_share_seats = share_supply.iter().map(|row| row.available_seats).sum();
    inventory.app_count = share_supply
        .iter()
        .flat_map(|row| row.apps.iter().map(String::as_str))
        .chain(apps.into_iter().flat_map(|a| a.split(',')))
        .collect::<HashSet<_>>()
        .len() as i64;
    inventory.host_total = client_supply.iter().map(|row| row.total_hosts).sum();
    inventory.idle_host_total = client_supply.iter().map(|row| row.idle_hosts).sum();
    inventory.country_count = client_supply
        .iter()
        .filter(|row| row.country_code != "—")
        .count() as i64;
    inventory.update_market_flags();
}

const DISPLAY_NAME_MIN_CHARS: usize = 2;
const DISPLAY_NAME_MAX_CHARS: usize = 32;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MyMarketProviderProfileView {
    id: String,
    display_name: String,
    default_display_name: String,
    status: String,
    official: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MyMarketProviderView {
    profile: Option<MyMarketProviderProfileView>,
    /// The Provider's row in the latest generation; absent until it has live
    /// supply to rank.
    standing: Option<MarketProviderView>,
    downtime: Vec<rank::ShareDowntime>,
    generation: Option<MarketProviderRankGenerationView>,
    display_name_min_chars: usize,
    display_name_max_chars: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateDisplayNameRequest {
    display_name: String,
}

fn display_name_error(code: &'static str, message: &str) -> AppError {
    AppError::Coded {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        code,
        message: message.into(),
        details: serde_json::json!({
            "minChars": DISPLAY_NAME_MIN_CHARS,
            "maxChars": DISPLAY_NAME_MAX_CHARS,
        }),
    }
}

/// A public name must identify a Provider without impersonating the operator,
/// another Provider's generated name, or leaking contact details. An empty
/// name restores the generated default.
fn normalize_display_name(raw: &str, own_default: &str) -> Result<String, AppError> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Ok(own_default.to_string());
    }
    let length = name.chars().count();
    if !(DISPLAY_NAME_MIN_CHARS..=DISPLAY_NAME_MAX_CHARS).contains(&length) {
        return Err(display_name_error(
            "provider_name_length",
            "display name length is out of range",
        ));
    }
    let lower = name.to_lowercase();
    if name.chars().any(char::is_control)
        || name.contains('@')
        || lower.contains("://")
        || lower.starts_with("www.")
    {
        return Err(display_name_error(
            "provider_name_invalid",
            "display name must not contain contact details or links",
        ));
    }
    let generated = lower.strip_prefix("provider ").is_some_and(|suffix| {
        (6..=8).contains(&suffix.len()) && suffix.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if lower.contains("official")
        || name.contains("官方")
        || (generated && !name.eq_ignore_ascii_case(own_default))
    {
        return Err(display_name_error(
            "provider_name_reserved",
            "display name is reserved",
        ));
    }
    Ok(name)
}

fn my_profile(
    conn: &crate::db::Connection,
    user_id: &str,
    official_email: Option<&str>,
) -> Result<Option<MyMarketProviderProfileView>, AppError> {
    let official_email = official_email.map(|value| value.trim().to_ascii_lowercase());
    conn.query_row(
        "SELECT id, display_name, status, canonical_email
         FROM market_provider_profiles
         WHERE user_id = ?1 AND claim_state = 'claimed'
           AND status IN ('active', 'paused')",
        params![user_id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        },
    )
    .optional()
    .map_err(map_db("read own Market Provider profile"))
    .map(|row| {
        row.map(|(id, stored, status, email)| MyMarketProviderProfileView {
            display_name: public_provider_display_name(&id, &stored),
            default_display_name: crate::market_provider_identity::default_display_name(&id),
            official: official_email.as_deref() == Some(email.to_ascii_lowercase().as_str()),
            id,
            status,
        })
    })
}

async fn require_session(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<crate::models::AuthSession, AppError> {
    crate::api::resolve_router_session(state, headers)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}

fn my_market_provider_view(
    conn: &crate::db::Connection,
    user_id: &str,
    official_email: Option<&str>,
) -> Result<MyMarketProviderView, AppError> {
    let profile = my_profile(conn, user_id, official_email)?;
    let now = Utc::now();
    let generation = match latest_generation_view(conn, now) {
        Ok(generation) => Some(generation),
        Err(AppError::Coded {
            code: "provider_rank_not_ready",
            ..
        }) => None,
        Err(error) => return Err(error),
    };
    let standing = match (&profile, &generation) {
        (Some(profile), Some(generation)) => {
            published_providers(conn, &generation.id, official_email)?
                .iter()
                .find(|provider| provider.id == profile.id)
                .cloned()
        }
        _ => None,
    };
    let downtime = if standing
        .as_ref()
        .is_some_and(|s| s.quality.share_down_seconds > 0)
    {
        rank::seller_downtime(conn, user_id, now)?
    } else {
        Vec::new()
    };
    Ok(MyMarketProviderView {
        profile,
        standing,
        downtime,
        generation,
        display_name_min_chars: DISPLAY_NAME_MIN_CHARS,
        display_name_max_chars: DISPLAY_NAME_MAX_CHARS,
    })
}

async fn get_my_market_provider(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    let view = my_market_provider_view(
        &conn,
        &session.user_id,
        state.config.official_provider_email(),
    )?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}

fn update_display_name_conn(
    conn: &crate::db::Connection,
    user_id: &str,
    raw: &str,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let (profile_id, previous): (String, String) = conn
        .query_row(
            "SELECT id, display_name FROM market_provider_profiles
             WHERE user_id = ?1 AND claim_state = 'claimed'
               AND status IN ('active', 'paused')",
            params![user_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_db("read own Market Provider profile"))?
        .ok_or_else(|| AppError::Coded {
            status: StatusCode::NOT_FOUND,
            code: "provider_profile_missing",
            message: "no claimed Market Provider profile".into(),
            details: serde_json::Value::Null,
        })?;
    let own_default = crate::market_provider_identity::default_display_name(&profile_id);
    let name = normalize_display_name(raw, &own_default)?;
    if name == previous {
        return Ok(());
    }
    let taken: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM market_provider_profiles
                           WHERE id != ?1 AND lower(display_name) = lower(?2))",
            params![profile_id, name],
            |row| row.get(0),
        )
        .map_err(map_db("check Market Provider display name"))?;
    if taken {
        return Err(display_name_error(
            "provider_name_taken",
            "another Provider already uses this display name",
        ));
    }
    let timestamp = now.to_rfc3339();
    conn.execute(
        "UPDATE market_provider_profiles SET display_name = ?2, updated_at = ?3 WHERE id = ?1",
        params![profile_id, name, timestamp],
    )
    .map_err(map_db("update Market Provider display name"))?;
    conn.execute(
        "INSERT INTO market_provider_identity_events (
            id, market_provider_id, event_kind, detail_json, created_at
         ) VALUES (?1, ?2, 'display_name_changed', ?3, ?4)",
        params![
            uuid::Uuid::new_v4().to_string(),
            profile_id,
            serde_json::json!({ "from": previous, "to": name }).to_string(),
            timestamp,
        ],
    )
    .map_err(map_db("audit Market Provider display name"))?;
    Ok(())
}

async fn update_my_display_name(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<UpdateDisplayNameRequest>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    let conn = state.store.conn.lock().await;
    update_display_name_conn(&conn, &session.user_id, &input.display_name, Utc::now())?;
    let view = my_market_provider_view(
        &conn,
        &session.user_id,
        state.config.official_provider_email(),
    )?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> crate::db::Connection {
        let conn = crate::test_support::database().expect("copy Provider test database");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("enable foreign keys");
        conn
    }

    fn provider(id: &str, rank_state: &str) -> InternalProviderView {
        InternalProviderView {
            public: MarketProviderView {
                id: id.into(),
                display_name: id.into(),
                official: false,
                status: "active".into(),
                rank_state: rank_state.into(),
                rank_position: (rank_state == "ranked").then_some(1),
                rank_change: None,
                score_bps: (rank_state == "ranked").then_some(5_000),
                components: MarketProviderRankComponentsView {
                    service_quality_bps: 5_000,
                    effective_choice_bps: 5_000,
                    fulfillment_bps: 5_000,
                    supply_breadth_bps: 5_000,
                },
                independent_buyer_count: 3,
                observation_days: 7,
                inventory: MarketProviderInventoryView {
                    active_share_count: 1,
                    available_share_seats: 1,
                    host_total: 0,
                    idle_host_total: 0,
                    country_count: 0,
                    app_count: 1,
                    has_share_market: true,
                    has_client_market: false,
                    ..Default::default()
                },
                quality: MarketProviderQualityView {
                    paid_buyer_count: Some(1),
                    share_probe_successes: 1,
                    share_probe_total: 1,
                    share_service_seconds: 0,
                    share_down_seconds: 0,
                    host_online_samples: 0,
                    host_observed_samples: 0,
                    fulfillment_successes: 1,
                    fulfillment_total: 1,
                    forced_refunds: None,
                    client_reclaims: None,
                },
                performance: MarketProviderPerformanceView {
                    average_ttft_ms: None,
                    average_tps: None,
                    sample_count: 0,
                    display_only: true,
                },
                exploration: false,
                joined_at: "now".into(),
            },
        }
    }

    #[test]
    fn public_provider_shape_never_serializes_private_identity() {
        assert!(!public_provider_display_name("mp_public", "seller@example.com").contains('@'));
        let internal = provider("mp_public", "ranked");
        let json = serde_json::to_value(&internal.public).expect("serialize provider");
        fn assert_public_keys(value: &serde_json::Value) {
            match value {
                serde_json::Value::Object(object) => {
                    for (key, value) in object {
                        let key = key.to_ascii_lowercase();
                        assert!(!key.contains("email"), "public key leaks email: {key}");
                        assert!(!key.contains("userid"), "public key leaks user id: {key}");
                        assert!(!key.contains("reason"), "public key leaks reason: {key}");
                        assert!(
                            !key.contains("buyer")
                                || matches!(
                                    key.as_str(),
                                    "independentbuyercount" | "paidbuyercount"
                                )
                        );
                        assert_ne!(key, "downtime");
                        assert!(!key.contains("funding"), "public key leaks funding: {key}");
                        assert!(!key.contains("balance"), "public key leaks balance: {key}");
                        assert!(!key.contains("credit"), "public key leaks credit: {key}");
                        assert_public_keys(value);
                    }
                }
                serde_json::Value::Array(values) => {
                    for value in values {
                        assert_public_keys(value);
                    }
                }
                _ => {}
            }
        }
        assert_public_keys(&json);
    }

    #[test]
    fn exploration_is_deterministic_and_does_not_change_formal_rank() {
        let input = vec![
            provider("rank-1", "ranked"),
            provider("rank-2", "ranked"),
            provider("rank-3", "ranked"),
            provider("rank-4", "ranked"),
            provider("rank-5", "ranked"),
            provider("new-a", "collecting"),
            provider("new-b", "collecting"),
        ];
        let first = recommended_order("generation", input.clone());
        let second = recommended_order("generation", input);
        assert_eq!(
            first
                .iter()
                .map(|provider| &provider.public.id)
                .collect::<Vec<_>>(),
            second
                .iter()
                .map(|provider| &provider.public.id)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            first
                .iter()
                .filter(|provider| provider.public.exploration)
                .count(),
            1
        );
        assert!(
            first
                .iter()
                .filter(|provider| provider.public.exploration)
                .all(|provider| {
                    provider.public.rank_state == "collecting"
                        && provider.public.rank_position.is_none()
                })
        );
    }

    #[test]
    fn v2_inventory_defaults_new_counts_to_zero() {
        let saved: StoredMetrics =
            serde_json::from_str(r#"{"activeShareCount":2,"availableShareSeats":1,"hostTotal":3}"#)
                .unwrap();
        assert_eq!(saved.forced_refunds, None);
        assert!(saved.client_reclaims.is_none());
        assert_eq!(
            (saved.share_service_seconds, saved.share_down_seconds),
            (0, 0)
        );
        let mut inventory = saved.inventory;
        inventory.update_market_flags();
        assert!(!inventory.seats_retired);
        assert!(json!(inventory).get("seatsRetired").is_none());
        assert_eq!(inventory.daily_share_count, 0);
        assert_eq!(inventory.daily_available_count, 0);
        assert_eq!(inventory.token_share_count, 0);
        assert_eq!(inventory.token_ready_count, None);
        assert!(!inventory.has_token_market);
        assert!(inventory.has_share_market && inventory.has_client_market);
    }

    #[test]
    fn seat_policy_is_live_for_list_and_detail_without_per_provider_queries() {
        let mut c = database();
        let now = Utc::now();
        c.execute_batch(
            "UPDATE token_market_settings SET enabled=1;
             UPDATE share_daily_policy SET sales_enabled=1;",
        )
        .unwrap();
        for (start, size) in [(0, 1), (1, 10)] {
            for n in start..size {
                let seller = format!("seller-{n}");
                rank::tests::insert_profile(&c, &format!("mp_{n}"), Some(&seller));
                rank::tests::token_listing(&c, &seller, &format!("token-{n}"));
            }
            let at = now + Duration::seconds(size);
            assert_eq!(rank::generate_conn(&c, at, None).unwrap(), size as usize);
            let generation = latest_generation_view(&c, at).unwrap();
            let metrics: String = c.query_row(
                "SELECT metrics_json FROM market_provider_rank_entries WHERE generation_id=?1 LIMIT 1",
                params![generation.id], |r| r.get(0),
            ).unwrap();
            assert!(!metrics.contains("seatsRetired"));
            for enabled in [true, false, true] {
                c.execute(
                    "UPDATE share_daily_policy SET sales_enabled=?1",
                    params![enabled],
                )
                .unwrap();
                c.query_log = Some(Default::default());
                let list = published_providers(&c, &generation.id, None).unwrap();
                let log = c.query_log.take().unwrap();
                assert_eq!(log.lock().unwrap().len(), 2);
                assert_eq!(list.len(), size as usize);
                assert!(list.iter().all(|p| p.inventory.seats_retired == enabled));
                let provider = list[0].clone();
                let ts = at.timestamp_millis();
                let detail = live_supply(&c, Some(&provider.id), ts, None)
                    .unwrap()
                    .remove(&provider.id)
                    .unwrap()
                    .detail(&c, provider, ts)
                    .unwrap();
                for inventory in [json!(list[0].inventory), json!(detail.provider.inventory)] {
                    assert_eq!(
                        inventory.get("seatsRetired"),
                        enabled.then_some(json!(true)).as_ref()
                    );
                }
            }
        }
    }

    #[test]
    fn token_counts_are_public_but_samples_and_stopped_shares_are_private() {
        use crate::token_market::listing_notices::Readiness;
        let c = database();
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let ts = now.timestamp_millis();
        rank::tests::insert_profile(&c, "mp_tokens", Some("seller"));
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        for id in ["token-a", "token-b", "stopped-secret", "offline-secret"] {
            rank::tests::token_listing(&c, "seller", id);
        }
        let samples = Readiness::default();
        let detail = |at| {
            let ready = samples.snapshot(at);
            let live = live_supply(&c, Some("mp_tokens"), at, ready.as_deref())
                .unwrap()
                .remove("mp_tokens")
                .unwrap();
            let detail = live
                .detail(&c, provider("mp_tokens", "collecting").public, at)
                .unwrap();
            serde_json::to_value(detail).unwrap()
        };
        assert!(detail(ts)["inventory"].get("tokenReadyCount").is_none());
        samples.sample(
            ts,
            vec![
                ("token-a".into(), "ready"),
                ("token-b".into(), "busy"),
                ("stopped-secret".into(), "usage_rejected"),
                ("offline-secret".into(), "offline"),
                ("unlisted".into(), "ready"),
            ],
        );
        rank::generate_conn(&c, now, samples.snapshot(ts).as_deref()).unwrap();
        let generation = latest_generation_view(&c, now).unwrap();
        let list = published_providers(&c, &generation.id, None).unwrap();
        for public in [
            serde_json::to_value(&list[0]).unwrap(),
            detail(ts + 300_000),
        ] {
            assert_eq!(public["inventory"]["tokenShareCount"], 4);
            assert_eq!(public["inventory"]["tokenReadyCount"], 2);
            let json = public.to_string();
            for private in [
                "stopped-secret",
                "offline-secret",
                "usage_rejected",
                "token-a",
                "token-b",
                "reason",
            ] {
                assert!(!json.contains(private), "{private}");
            }
        }
        assert!(
            detail(ts + 300_001)["inventory"]
                .get("tokenReadyCount")
                .is_none()
        );
        samples.sample(ts + 300_001, vec![("token-b".into(), "offline")]);
        let inventory = &detail(ts + 300_001)["inventory"];
        assert_eq!(inventory["tokenReadyCount"], 0);
        assert_eq!(inventory["hasTokenMarket"], true);
        assert_eq!(list[0].inventory.token_ready_count, Some(2));
    }

    #[test]
    fn daily_detail_only_exposes_public_offer_fields_and_token_count() {
        let c = database();
        c.execute_batch("INSERT INTO users(id,email_normalized,created_at,last_login_at)
            VALUES('private-user','owner@example.org','now','now');
            INSERT INTO market_provider_profiles(id,user_id,canonical_email,display_name,claim_state,status,created_at,updated_at)
            VALUES('mp_public','private-user','owner@example.org','Shop','claimed','active','now','now');
            UPDATE share_daily_policy SET sales_enabled=1,min_daily_usd=15;
            UPDATE token_market_settings SET enabled=1;
            INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,subdomain,owner_email,app_type,
                token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
            VALUES('internal-share','pool','device','owner@example.org','name@example.org','owner@example.org','claude',
                -1,0,0,'active','now','9999-12-31T23:59:59Z','now');
            INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
                total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
            VALUES('offer','internal-share','device','private-user','owner@example.org','claude','anthropic',100,5,200,'active',1,1);
            INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
            VALUES('private-operation','token-secret','device','owner@example.org','private-user','market','pool','[]',0,1);").unwrap();
        let detail = |ts| {
            live_supply(&c, Some("mp_public"), ts, None)
                .unwrap()
                .remove("mp_public")
                .unwrap()
                .detail(&c, provider("mp_public", "ranked").public, ts)
                .unwrap()
        };
        let new = detail(1000);
        let record = &serde_json::to_value(&new).unwrap()["sellerRecord"];
        assert!(record["sellingDays"].is_null());
        assert_eq!(record["claims"]["total"], 0);
        assert_eq!(new.daily_supply[0].uptime_milli, None);
        assert!(new.daily_supply[0].steady);
        c.execute(
            "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason)
            VALUES('internal-share',1,1800001,'private-reason')",
            [],
        )
        .unwrap();
        let response = detail(10_000_001);
        let json = serde_json::to_string(&response).unwrap();
        for private in [
            "@",
            "private-user",
            "userId",
            "buyer",
            "internal-share",
            "token-secret",
            "private-operation",
            "private-reason",
            "reason",
            "downtime",
            "income",
        ] {
            assert!(!json.contains(private), "{private}");
        }
        assert_eq!(response.daily_supply.len(), 1);
        assert_eq!(
            response.daily_supply[0].share_name,
            public_share_name("offer", "")
        );
        assert_eq!(response.daily_supply[0].min_daily_usd, 15);
        assert_eq!(response.daily_supply[0].uptime_milli, Some(820));
        assert!(!response.daily_supply[0].steady);
        assert!(!response.daily_supply[0].available);
        assert_eq!(response.provider.inventory.token_share_count, 1);
        assert_eq!(response.provider.inventory.active_share_count, 0);
        assert!(response.provider.inventory.has_share_market);
        c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
            .unwrap();
        let response = detail(10_000_001);
        assert!(response.daily_supply.is_empty());
        assert!(!response.provider.inventory.has_share_market);
        assert!(response.provider.inventory.has_token_market);
        assert!(
            serde_json::to_value(response)
                .unwrap()
                .get("sellerRecord")
                .is_none()
        );
    }

    #[test]
    fn provider_snapshots_and_live_detail_follow_the_catalog_claims() {
        use rank::tests::{daily_listing, insert_profile, settled_days};
        use serde_json::json;
        let c = database();
        let now = Utc::now();
        let ts = now.timestamp_millis();
        let first = ts / 86_400_000 - 7;
        insert_profile(&c, "mp_shop", Some("private-seller"));
        daily_listing(&c, "private-seller", "shop");
        c.execute("UPDATE shares SET subdomain=share_id", [])
            .unwrap();
        c.execute("UPDATE share_daily_policy SET sales_enabled=1", [])
            .unwrap();
        for buyer in ["private-a", "private-b"] {
            settled_days(&c, "shop", buyer, "paid", first, 7, (86_400, 0));
        }
        let claim = |buyer: &str, day: i64, response: &str| {
            let id = format!("{buyer}-{day}");
            c.execute(
                "INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms,resolved_ms,resolution)
                 VALUES(?1,?2,?2,?3,'private-reason',?4-1000,
                    CASE WHEN ?5!='waiting' THEN ?4 END,
                    CASE WHEN ?5 NOT IN ('waiting','withdrawn') THEN 'refund' END)",
                params![id, buyer, first+day, ts, response],
            ).unwrap();
            c.execute(
                "INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms,response,facts_json)
                 VALUES('share',?1,'private-seller',?2,?3,'{\"amountUnits\":987654321}')",
                params![id, ts, response],
            ).unwrap();
        };
        let check =
            |second, expected: Option<i64>| {
                let at = now + Duration::seconds(second);
                rank::generate_conn(&c, at, None).unwrap();
                let generation = latest_generation_view(&c, at).unwrap();
                let provider = internal_provider_views(&c, &generation.id, None)
                    .unwrap()
                    .remove(0)
                    .public;
                let metrics: String = c.query_row(
                "SELECT metrics_json FROM market_provider_rank_entries WHERE generation_id=?1",
                params![generation.id], |r| r.get(0),
            ).unwrap();
                let metrics: serde_json::Value = serde_json::from_str(&metrics).unwrap();
                let list = json!(provider);
                assert_eq!(list["rankState"], "collecting");
                assert_eq!(
                    metrics.get("forcedRefunds"),
                    expected.map(|n| json!(n)).as_ref()
                );
                assert_eq!(
                    list["quality"].get("forcedRefunds"),
                    metrics.get("forcedRefunds")
                );
                assert!(list.get("sellerRecord").is_none());
                let live = live_supply(&c, Some("mp_shop"), at.timestamp_millis(), None)
                    .unwrap()
                    .remove("mp_shop")
                    .unwrap();
                let detail = json!(live.detail(&c, provider, at.timestamp_millis()).unwrap());
                let catalog =
                    crate::share_daily::views::catalog(&c, None, 30, None, at.timestamp_millis())
                        .unwrap();
                assert_eq!(detail["sellerRecord"], catalog["items"][0]["sellerRecord"]);
                for body in [list.to_string(), detail.to_string()] {
                    for secret in [
                        "private-",
                        "@",
                        "userId",
                        "buyer",
                        "reason",
                        "amountUnits",
                        "987654321",
                        "claimId",
                    ] {
                        assert!(!body.contains(secret), "{secret}");
                    }
                }
                detail["sellerRecord"]["claims"].clone()
            };
        claim("private-b", 0, "withdrawn");
        claim("private-a", 0, "waiting");
        assert_eq!(check(0, None), json!({"pending":true}));
        c.execute("UPDATE share_daily_claims SET resolved_ms=?1,resolution='refund' WHERE resolved_ms IS NULL", params![ts]).unwrap();
        assert_eq!(check(1, None), json!({"pending":false}));
        claim("private-b", 1, "refund");
        claim("private-b", 2, "timeout");
        let claims = check(2, Some(2));
        assert_eq!(claims["total"], 3);
        assert_eq!(claims["sellerRefunds"], 1);
        assert_eq!(claims["adminRefunds"], 1);
        assert_eq!(claims["timeouts"], 1);
    }

    #[test]
    fn downtime_is_private_grouped_by_share_and_limited_to_the_sellers_worst_three() {
        use rank::tests::{daily_listing, insert_profile, settled_days};
        let c = database();
        let now = Utc::now();
        let today = now.timestamp() / 86_400;
        c.execute("UPDATE share_daily_policy SET sales_enabled=1", [])
            .unwrap();
        for (id, seller) in [
            ("mp_a", "private-a"),
            ("mp_b", "private-b"),
            ("mp_c", "private-c"),
        ] {
            insert_profile(&c, id, Some(seller));
        }
        for (seller, share, service, down) in [
            ("private-a", "alpha", 86_400, 900),
            ("private-a", "beta", 86_400, 1_000),
            ("private-a", "gamma", 86_400, 500),
            ("private-a", "delta", 86_400, 700),
            ("private-b", "other", 86_400, 60_000),
            ("private-c", "short", 2_411, 2_000),
        ] {
            daily_listing(&c, seller, share);
            settled_days(
                &c,
                share,
                &format!("hidden-buyer-{share}"),
                "paid",
                today,
                1,
                (service, down),
            );
        }
        c.execute("UPDATE shares SET subdomain=share_id", [])
            .unwrap();
        settled_days(&c, "alpha", "second-buyer", "paid", today, 1, (86_400, 900));
        c.execute(
            "INSERT INTO share_daily_outages VALUES
            ('alpha',?1,?1+100000,?2),('alpha',?1+100000,?1+200000,?3)",
            params![
                today * 86_400_000,
                crate::share_daily::outage::ROUTER_GAP,
                crate::share_daily::outage::ROUTER_RESTART
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO share_daily_events(subject,actor,kind,detail_json,created_ms)
            VALUES('router','router','router_started',?1,?2)",
            params![
                serde_json::json!({"lastSeenMs":1,"online":{"private-client":"private-seller"}})
                    .to_string(),
                now.timestamp_millis()
            ],
        )
        .unwrap();
        settled_days(
            &c,
            "gamma",
            "trial-buyer",
            "trial",
            today,
            1,
            (86_400, 86_400),
        );
        assert_eq!(rank::generate_conn(&c, now, None).unwrap(), 3);

        let mine = |user| my_market_provider_view(&c, user, None).unwrap();
        let a = mine("private-a");
        assert_eq!(
            serde_json::to_value(&a.downtime).unwrap(),
            serde_json::json!([
                {"shareName":"alpha","serviceSeconds":172800,"downSeconds":1400},
                {"shareName":"beta","serviceSeconds":86400,"downSeconds":1000},
                {"shareName":"delta","serviceSeconds":86400,"downSeconds":700}
            ])
        );
        let b = mine("private-b");
        assert_eq!(
            serde_json::to_value(&b.downtime).unwrap(),
            serde_json::json!([
                {"shareName":"other","serviceSeconds":86400,"downSeconds":60000}
            ])
        );
        assert!(mine("hidden-buyer-alpha").downtime.is_empty());
        let short = mine("private-c");
        assert!(short.downtime.is_empty());
        let quality = short.standing.unwrap().quality;
        assert_eq!(
            (quality.share_service_seconds, quality.share_down_seconds),
            (0, 0)
        );

        let generation = a.generation.unwrap();
        let providers = published_providers(&c, &generation.id, None).unwrap();
        let list = MarketProviderListView {
            generation,
            providers: &providers,
        };
        let detail = live_supply(&c, Some("mp_a"), now.timestamp_millis(), None)
            .unwrap()
            .remove("mp_a")
            .unwrap()
            .detail(&c, a.standing.unwrap(), now.timestamp_millis())
            .unwrap();
        let detail = serde_json::to_value(detail).unwrap();
        assert_eq!(detail["quality"]["shareServiceSeconds"], 5 * 86_400);
        assert_eq!(detail["quality"]["shareDownSeconds"], 3_600);
        for public in [serde_json::to_string(&list).unwrap(), detail.to_string()] {
            for secret in [
                "@",
                "private-",
                "userId",
                "hidden-buyer",
                "second-buyer",
                "router_started",
                "lastSeenMs",
                "buyerId",
                "reason",
                "downtime",
            ] {
                assert!(!public.contains(secret), "{secret}");
            }
        }
    }

    #[test]
    fn public_share_detail_uses_the_same_live_supply_boundary_as_the_catalog() {
        let conn = database();
        conn.execute_batch(
            "INSERT INTO market_provider_profiles (
                id, canonical_email, display_name, claim_state,
                status, created_at, updated_at
             ) VALUES ('mp_supply', 'supplier@example.com', 'Supplier',
                       'unclaimed', 'active', 'now', 'now');
             INSERT INTO shares (
                share_id, capacity_pool_id, installation_id, share_name,
                owner_email, app_type, enabled_claude, token_limit,
                parallel_limit, tokens_used, requests_count, share_status,
                created_at, expires_at, user_grants_json, bindings_json,
                supported_user_token_periods_json, config_revision, updated_at
             ) VALUES ('share-supply', 'pool-supply', 'installation-supply',
                       'supplier@example.com', 'supplier@example.com', 'claude', 1, -1, 3,
                       0, 0, 'active', 'now', '9999-12-31T23:59:59Z', '{}',
                       '{\"claude\":\"provider-test\"}', '[]', 1, 'now');
             INSERT INTO share_market_listings (
                id, share_id, installation_id, owner_user_id, owner_email,
                status, created_at, updated_at, market_provider_id
             ) VALUES ('listing-supply', 'share-supply', 'installation-supply',
                       'supplier', 'supplier@example.com', 'active', 'now', 'now',
                       'mp_supply');
             INSERT INTO share_bindings (share_id, app_type, provider_id)
             VALUES ('share-supply', 'claude', 'provider-test');
             INSERT INTO share_market_seats (
                id, listing_id, position, status, token_period_json,
                offer_revision, created_at, updated_at
             ) VALUES ('seat-supply', 'listing-supply', 1, 'available', '{}',
                       1, 'now', 'now');",
        )
        .expect("seed public Share supply");
        let initial = share_supply(&conn, "mp_supply").unwrap();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].apps, vec!["claude"]);
        assert!(initial[0].share_name.starts_with("Share "));
        assert!(!initial[0].share_name.contains('@'));
        assert!(
            !serde_json::to_string(&initial)
                .expect("serialize public Share supply")
                .contains("supplier@example.com")
        );

        conn.execute(
            "DELETE FROM share_bindings WHERE share_id = 'share-supply'",
            [],
        )
        .expect("remove stale Share binding");
        assert!(share_supply(&conn, "mp_supply").unwrap()[0].apps.is_empty());
        conn.execute(
            "INSERT INTO share_bindings (share_id, app_type, provider_id)
             VALUES ('share-supply', 'claude', 'provider-test')",
            [],
        )
        .expect("restore Share binding");

        conn.execute(
            "UPDATE shares SET share_status = 'paused' WHERE share_id = 'share-supply'",
            [],
        )
        .expect("pause public Share");
        assert!(share_supply(&conn, "mp_supply").unwrap().is_empty());

        conn.execute_batch(
            "UPDATE shares SET share_status = 'active' WHERE share_id = 'share-supply';
             UPDATE share_market_seats SET retired_at = 'now' WHERE id = 'seat-supply';",
        )
        .expect("retire public Share seat");
        assert!(share_supply(&conn, "mp_supply").unwrap().is_empty());
    }

    #[test]
    fn public_client_detail_omits_disabled_hosts() {
        let conn = database();
        conn.execute_batch(
            "INSERT INTO users(id,email_normalized,status,created_at,last_login_at)
             VALUES('client-supplier','client-supplier@example.com','active','now','now');
             INSERT INTO market_provider_profiles (
                id, canonical_email, display_name, claim_state,
                status, created_at, updated_at
             ) VALUES ('mp_client_supply', 'client-supplier@example.com',
                       'Client Supplier', 'unclaimed', 'active', 'now', 'now');
             UPDATE market_provider_profiles SET user_id='client-supplier' WHERE id='mp_client_supply';",
        ).unwrap();
        crate::test_support::online_listing(
            &conn,
            "client-disabled",
            "client-supplier",
            "client-supplier@example.com",
        );
        conn.execute(
            "UPDATE online_client_listings SET state='unlisted',country_code='US'",
            [],
        )
        .unwrap();
        assert!(client_supply(&conn, "mp_client_supply").unwrap().is_empty());

        conn.execute(
            "UPDATE online_client_listings SET state='listed' WHERE installation_id='client-disabled'",
            [],
        )
        .expect("enable public Client supply");
        let supply = client_supply(&conn, "mp_client_supply").unwrap();
        let live = live_supply(
            &conn,
            Some("mp_client_supply"),
            Utc::now().timestamp_millis(),
            None,
        )
        .unwrap()
        .remove("mp_client_supply")
        .unwrap();
        let detail = live
            .detail(
                &conn,
                provider("mp_client_supply", "collecting").public,
                Utc::now().timestamp_millis(),
            )
            .unwrap();
        assert!(
            serde_json::to_value(detail)
                .unwrap()
                .get("sellerRecord")
                .is_none()
        );
        assert_eq!(supply.len(), 1);
        assert_eq!(supply[0].country_code, "US");
        assert_eq!(supply[0].idle_hosts, 1);
        assert_eq!(supply[0].total_hosts, 1);

        conn.execute(
            "UPDATE online_client_listings SET check_json=NULL WHERE installation_id='client-disabled'",
            [],
        ).unwrap();
        let legacy = client_supply(&conn, "mp_client_supply").unwrap();
        assert_eq!(legacy[0].total_hosts, 1);
        assert_eq!(legacy[0].idle_hosts, 0);

        conn.execute(
            "UPDATE online_client_listings SET country_code=NULL WHERE installation_id='client-disabled'",
            [],
        )
        .expect("clear Client Host country");
        let unknown = client_supply(&conn, "mp_client_supply").unwrap();
        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].country_code, "—");
    }

    #[test]
    fn public_responses_are_cacheable_and_private_funding_is_not() {
        let initial = public_json(&HeaderMap::new(), &serde_json::json!({ "id": "mp_public" }))
            .expect("build public response");
        assert_eq!(initial.status(), StatusCode::OK);
        assert_eq!(
            initial.headers().get(header::CACHE_CONTROL).unwrap(),
            PUBLIC_CACHE_CONTROL
        );
        let etag = initial
            .headers()
            .get(header::ETAG)
            .cloned()
            .expect("public ETag");
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, etag.clone());
        let revalidated = public_json(&headers, &serde_json::json!({ "id": "mp_public" }))
            .expect("revalidate public response");
        assert_eq!(revalidated.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(revalidated.headers().get(header::ETAG), Some(&etag));

        let mut weak_headers = HeaderMap::new();
        weak_headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("W/{}", etag.to_str().unwrap())).unwrap(),
        );
        assert_eq!(
            public_json(&weak_headers, &serde_json::json!({ "id": "mp_public" }))
                .expect("weakly revalidate public response")
                .status(),
            StatusCode::NOT_MODIFIED
        );

        let mut wildcard_headers = HeaderMap::new();
        wildcard_headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert_eq!(
            public_json(&wildcard_headers, &serde_json::json!({ "id": "mp_public" }))
                .expect("wildcard revalidate public response")
                .status(),
            StatusCode::NOT_MODIFIED
        );

        let mut repeated_headers = HeaderMap::new();
        repeated_headers.append(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"not-this-one\""),
        );
        repeated_headers.append(header::IF_NONE_MATCH, etag.clone());
        assert_eq!(
            public_json(&repeated_headers, &serde_json::json!({ "id": "mp_public" }))
                .expect("revalidate across repeated headers")
                .status(),
            StatusCode::NOT_MODIFIED
        );
    }
    #[test]
    fn paused_providers_trail_and_never_take_exploration_slots() {
        let mut paused_ranked = provider("paused-ranked", "ranked");
        paused_ranked.public.status = "paused".into();
        let mut paused_new = provider("paused-new", "collecting");
        paused_new.public.status = "paused".into();
        let order = recommended_order(
            "generation",
            vec![
                paused_ranked,
                provider("rank-1", "ranked"),
                paused_new,
                provider("new-a", "collecting"),
            ],
        );
        let ids = order
            .iter()
            .map(|provider| provider.public.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(&ids[..2], &["rank-1", "new-a"]);
        assert_eq!(&ids[2..], &["paused-ranked", "paused-new"]);
        assert!(order[1].public.exploration);
        assert!(
            order[2..]
                .iter()
                .all(|provider| !provider.public.exploration)
        );
    }

    #[test]
    fn public_share_names_reuse_the_catalog_subdomain_but_never_an_email() {
        assert_eq!(public_share_name("listing-a", " team-gpu "), "team-gpu");
        assert!(public_share_name("listing-a", "").starts_with("Share "));
        assert!(public_share_name("listing-a", "seller@example.com").starts_with("Share "));
        assert_eq!(
            public_share_name("listing-a", ""),
            public_share_name("listing-a", "")
        );
    }

    #[test]
    fn live_inventory_replaces_the_generation_snapshot_in_detail() {
        let mut inventory = provider("mp_live", "ranked").public.inventory;
        inventory.available_share_seats = 3;
        apply_live_inventory(
            &mut inventory,
            &[MarketProviderShareSupplyView {
                listing_id: "listing".into(),
                share_id: "share".into(),
                share_name: "share".into(),
                apps: vec!["claude".into(), "codex".into()],
                provider_identity: crate::provider_presentation::identity_from_json("{}", None),
                available_seats: 0,
                total_seats: 2,
            }],
            &[
                MarketProviderClientSupplyView {
                    country_code: "US".into(),
                    idle_hosts: 1,
                    total_hosts: 2,
                },
                MarketProviderClientSupplyView {
                    country_code: "—".into(),
                    idle_hosts: 0,
                    total_hosts: 1,
                },
            ],
            None,
        );
        assert_eq!(inventory.available_share_seats, 0);
        assert_eq!(inventory.active_share_count, 1);
        assert_eq!(inventory.app_count, 2);
        assert_eq!(inventory.host_total, 3);
        assert_eq!(inventory.idle_host_total, 1);
        assert_eq!(inventory.country_count, 1);
        assert!(inventory.has_share_market && inventory.has_client_market);
    }

    fn error_code(error: AppError) -> &'static str {
        match error {
            AppError::Coded { code, .. } => code,
            other => panic!("expected a coded error, got {other:?}"),
        }
    }

    #[test]
    fn display_names_reject_contact_details_and_impersonation() {
        let own = "Provider ABC123";
        assert_eq!(
            normalize_display_name("  Fast   GPU  ", own).unwrap(),
            "Fast GPU"
        );
        assert_eq!(normalize_display_name("   ", own).unwrap(), own);
        assert_eq!(
            normalize_display_name("provider abc123", own).unwrap(),
            "provider abc123"
        );
        assert_eq!(
            normalize_display_name("东京稳定节点", own).unwrap(),
            "东京稳定节点"
        );
        for (raw, code) in [
            ("x", "provider_name_length"),
            (
                &"长".repeat(DISPLAY_NAME_MAX_CHARS + 1)[..],
                "provider_name_length",
            ),
            ("me@example.com", "provider_name_invalid"),
            ("https://spam.example", "provider_name_invalid"),
            ("www.spam.example", "provider_name_invalid"),
            ("Router Official", "provider_name_reserved"),
            ("官方直营", "provider_name_reserved"),
            ("Provider FFFFFF", "provider_name_reserved"),
        ] {
            assert_eq!(
                error_code(normalize_display_name(raw, own).unwrap_err()),
                code,
                "{raw}"
            );
        }
    }

    #[test]
    fn display_name_updates_are_unique_audited_and_owner_scoped() {
        let conn = database();
        conn.execute_batch(
            "INSERT INTO users (id, email_normalized, status, created_at, last_login_at)
             VALUES ('seller', 'seller@example.com', 'active', 'now', 'now');
             INSERT INTO market_provider_profiles (
                id, user_id, canonical_email, display_name, claim_state,
                status, created_at, updated_at, claimed_at
             ) VALUES ('mp_seller', 'seller', 'seller@example.com', 'Provider SELLER',
                       'claimed', 'active', 'now', 'now', 'now');
             INSERT INTO market_provider_profiles (
                id, canonical_email, display_name, claim_state,
                status, created_at, updated_at
             ) VALUES ('mp_other', 'other@example.com', 'Tokyo GPU',
                       'unclaimed', 'active', 'now', 'now');",
        )
        .expect("seed Provider profiles");
        let now = Utc::now();
        assert_eq!(
            error_code(update_display_name_conn(&conn, "seller", "tokyo gpu", now).unwrap_err()),
            "provider_name_taken"
        );
        assert_eq!(
            error_code(update_display_name_conn(&conn, "nobody", "Osaka GPU", now).unwrap_err()),
            "provider_profile_missing"
        );
        update_display_name_conn(&conn, "seller", "Osaka GPU", now).expect("rename Provider");
        let (name, events): (String, i64) = conn
            .query_row(
                "SELECT display_name,
                        (SELECT COUNT(*) FROM market_provider_identity_events
                         WHERE market_provider_id = 'mp_seller'
                           AND event_kind = 'display_name_changed')
                 FROM market_provider_profiles WHERE id = 'mp_seller'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read renamed Provider");
        assert_eq!((name.as_str(), events), ("Osaka GPU", 1));
        let mine = my_market_provider_view(&conn, "seller", None).expect("read own Provider");
        assert_eq!(mine.profile.expect("own profile").display_name, "Osaka GPU");
        assert!(mine.generation.is_none() && mine.standing.is_none());
    }
    #[test]
    fn ranked_count_retains_a_retired_leader_in_the_published_generation() {
        let c = database();
        let now = rank::tests::tied_sellers(&c);
        rank::generate_conn(&c, now, None).unwrap();
        let generation = latest_generation_view(&c, now).unwrap();
        assert_eq!(generation.ranked_count, 2);
        let mine = json!(my_market_provider_view(&c, "b", None).unwrap());
        assert_eq!(mine["generation"]["rankedCount"], 2);
        assert_eq!(mine["standing"]["quality"]["paidBuyerCount"], 3);
        assert_eq!(mine["standing"]["scoreBps"], 4668);
        assert_eq!(mine["standing"]["rankPosition"], 2);

        c.execute("UPDATE market_provider_profiles SET status='retired',updated_at='retired' WHERE id='mp_a'", []).unwrap();
        let current = latest_generation_view(&c, now).unwrap();
        assert_eq!(current.id, generation.id);
        assert_eq!(current.ranked_count, 2);
        let list = published_providers(&c, &current.id, None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].rank_position, Some(2));
        assert!(list[0].rank_position.unwrap() <= current.ranked_count);
    }

    #[test]
    fn rank_change_compares_a_day_earlier_under_the_same_algorithm() {
        let conn = database();
        let now = Utc::now();
        let generation = |id: &str, version: &str, published: DateTime<Utc>| {
            conn.execute(
                "INSERT INTO market_provider_rank_generations (
                    id, algorithm_version, state, observed_from, observed_to,
                    provider_count, created_at, published_at
                 ) VALUES (?1, ?2, 'published', ?3, ?3, 2, ?3, ?3)",
                params![id, version, published.to_rfc3339()],
            )
            .expect("insert rank generation");
        };
        let entry = |generation_id: &str, provider_id: &str, position: Option<i64>| {
            conn.execute(
                "INSERT INTO market_provider_rank_entries (
                    generation_id, market_provider_id, rank_position, rank_state,
                    score_bps, service_quality_bps, effective_choice_bps,
                    fulfillment_bps, supply_breadth_bps, independent_buyer_count,
                    observation_days, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, 0, 0, 3, 7, 'now')",
                params![
                    generation_id,
                    provider_id,
                    position,
                    if position.is_some() {
                        "ranked"
                    } else {
                        "collecting"
                    },
                    position.map(|_| 5_000),
                ],
            )
            .expect("insert rank entry");
        };
        conn.execute_batch(
            "INSERT INTO market_provider_profiles (
                id, canonical_email, display_name, claim_state, status, created_at, updated_at
             ) VALUES ('mp_riser', 'riser@example.com', 'Riser', 'unclaimed', 'active', 'now', 'now'),
                      ('mp_faller', 'faller@example.com', 'Faller', 'unclaimed', 'active', 'now', 'now'),
                      ('mp_new', 'new@example.com', 'Newcomer', 'unclaimed', 'active', 'now', 'now');",
        )
        .expect("seed ranked Providers");
        assert_eq!(rank::ALGORITHM_VERSION, "provider-rank-v5");
        generation("older-v4", "provider-rank-v4", now - Duration::days(3));
        entry("older-v4", "mp_riser", Some(1));
        entry("older-v4", "mp_faller", Some(2));
        generation(
            "yesterday",
            rank::ALGORITHM_VERSION,
            now - Duration::hours(30),
        );
        entry("yesterday", "mp_riser", Some(3));
        entry("yesterday", "mp_faller", Some(1));
        entry("yesterday", "mp_new", None);
        generation("recent", rank::ALGORITHM_VERSION, now - Duration::hours(2));
        entry("recent", "mp_riser", Some(2));
        entry("recent", "mp_faller", Some(3));
        generation("current", rank::ALGORITHM_VERSION, now);
        entry("current", "mp_riser", Some(1));
        entry("current", "mp_faller", Some(2));
        entry("current", "mp_new", Some(3));

        // These pre-count entries have the default empty metrics JSON.
        for row in internal_provider_views(&conn, "current", None).unwrap() {
            assert!(json!(row.public)["quality"].get("paidBuyerCount").is_none());
        }

        let change = |generation_id: &str, provider_id: &str| {
            internal_provider_views(&conn, generation_id, None)
                .expect("read rank views")
                .into_iter()
                .find(|provider| provider.public.id == provider_id)
                .expect("ranked Provider")
                .public
                .rank_change
        };
        // Compared with the generation at least a day old, not the latest one.
        assert_eq!(change("current", "mp_riser"), Some(2));
        assert_eq!(change("current", "mp_faller"), Some(-1));
        assert_eq!(change("current", "mp_new"), None);
        // The only older generation ran another algorithm: nothing to compare.
        assert_eq!(change("yesterday", "mp_riser"), None);
    }
}
