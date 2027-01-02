use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::db::{Connection, TransactionBehavior, params};
use crate::error::AppError;
use crate::market_providers::ClientReclaims;
use crate::share_daily::outage::PLATFORM_JSON;
use crate::store::AppStore;
use crate::token_market::listing_notices::ReadyShares;

/// Only compare positions from generations scored the same way.
pub(crate) const ALGORITHM_VERSION: &str = "provider-rank-v5";
pub(crate) const REFRESH_INTERVAL_SECS: u64 = 15 * 60;
const STARTUP_GRACE: Duration = Duration::minutes(3);
pub(crate) const SELECTION_WINDOW_DAYS: i64 = 90;
pub(crate) const SHARE_QUALITY_WINDOW_DAYS: i64 = SELECTION_WINDOW_DAYS;
pub(crate) const HOST_QUALITY_WINDOW_DAYS: i64 = 30;
pub(crate) const FULFILLMENT_WINDOW_DAYS: i64 = 90;
pub(crate) const PERFORMANCE_WINDOW_DAYS: i64 = 30;
pub(crate) const GENERATION_RETENTION_DAYS: i64 = 30;
pub(crate) const MIN_INDEPENDENT_BUYERS: i64 = 3;
pub(crate) const MIN_OBSERVATION_DAYS: i64 = 7;
const PAID_CHOICE_WEIGHT_MILLIS: i64 = 1_000;
const FREE_CHOICE_WEIGHT_MILLIS: i64 = 250;

/// Score weights in percent. The public method view publishes these exact
/// values, so the explanation cannot drift from the arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RankWeights {
    pub service_quality: u8,
    pub effective_choice: u8,
    pub fulfillment: u8,
    pub supply_breadth: u8,
}

pub(crate) const RANK_WEIGHTS: RankWeights = RankWeights {
    service_quality: 45,
    effective_choice: 30,
    fulfillment: 15,
    supply_breadth: 10,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RankProjection {
    pub rank_state: String,
    pub rank_position: Option<i64>,
    pub score_bps: Option<i64>,
}

/// Read only the last fully published generation. Failed or partially built
/// generations must never affect buyer-facing market projections.
pub(crate) fn latest_rank_projections(
    conn: &Connection,
) -> Result<HashMap<String, RankProjection>, AppError> {
    let rows = conn
        .prepare(
            "SELECT entry.market_provider_id, entry.rank_state,
                    entry.rank_position, entry.score_bps
             FROM market_provider_rank_entries entry
             JOIN market_provider_profiles profile
               ON profile.id = entry.market_provider_id
             WHERE entry.generation_id = (
                 SELECT id FROM market_provider_rank_generations
                 WHERE state = 'published'
                 ORDER BY published_at DESC, created_at DESC LIMIT 1
             )
               AND profile.status IN ('active', 'paused')",
        )
        .and_then(|mut statement| {
            statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        RankProjection {
                            rank_state: row.get(1)?,
                            rank_position: row.get(2)?,
                            score_bps: row.get(3)?,
                        },
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(map_db("read latest Market Provider rank projections"))?;
    Ok(rows.into_iter().collect())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RankSignals {
    pub service_quality: f64,
    pub effective_choice: f64,
    pub fulfillment: f64,
    pub supply_breadth: f64,
    pub independent_buyers: i64,
    pub observation_days: i64,
}

impl RankSignals {
    pub(crate) fn eligible(self) -> bool {
        self.independent_buyers >= MIN_INDEPENDENT_BUYERS
            && self.observation_days >= MIN_OBSERVATION_DAYS
    }

    pub(crate) fn score(self) -> f64 {
        let weight = |percent: u8| f64::from(percent) / 100.0;
        (weight(RANK_WEIGHTS.service_quality) * self.service_quality
            + weight(RANK_WEIGHTS.effective_choice) * self.effective_choice
            + weight(RANK_WEIGHTS.fulfillment) * self.fulfillment
            + weight(RANK_WEIGHTS.supply_breadth) * self.supply_breadth)
            .clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    profile_id: String,
    signals: RankSignals,
    service_quality_bps: i64,
    effective_choice_bps: i64,
    fulfillment_bps: i64,
    supply_breadth_bps: i64,
    share_probe_count: i64,
    ttft_ms: Option<f64>,
    tps: Option<f64>,
    metrics_json: String,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderMetrics {
    share_probe_successes: i64,
    share_probe_total: i64,
    share_service_seconds: i64,
    share_down_seconds: i64,
    host_online_samples: i64,
    host_observed_samples: i64,
    fulfillment_successes: i64,
    fulfillment_total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    forced_refunds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_reclaims: Option<ClientReclaims>,
    effective_choice_weight_millis: i64,
    paid_buyer_count: i64,
    #[serde(flatten)]
    inventory: crate::market_providers::MarketProviderInventoryView,
    performance_samples: i64,
}

fn map_db(context: &'static str) -> impl FnOnce(crate::db::Error) -> AppError {
    move |error| AppError::Internal(format!("{context} failed: {error}"))
}

fn bps(value: f64) -> i64 {
    (value.clamp(0.0, 1.0) * 10_000.0).round() as i64
}

/// 95% Wilson lower confidence bound. Sparse perfect histories should not
/// outrank a well-observed Provider merely because their raw ratio is 100%.
pub(crate) fn wilson_lower_bound(successes: i64, total: i64) -> f64 {
    if total <= 0 || successes < 0 {
        return 0.0;
    }
    let successes = successes.min(total) as f64;
    let total = total as f64;
    let z = 1.959_963_984_540_054_f64;
    let proportion = successes / total;
    let denominator = 1.0 + z * z / total;
    let centre = proportion + z * z / (2.0 * total);
    let margin = z * ((proportion * (1.0 - proportion) + z * z / (4.0 * total)) / total).sqrt();
    ((centre - margin) / denominator).clamp(0.0, 1.0)
}

fn blended_quality(m: &ProviderMetrics) -> f64 {
    let uptime = (m.share_service_seconds > 0)
        .then(|| 1.0 - m.share_down_seconds as f64 / m.share_service_seconds as f64);
    let share = if m.share_probe_total > 0 {
        Some(
            wilson_lower_bound(m.share_probe_successes, m.share_probe_total)
                * uptime.unwrap_or(1.0),
        )
    } else {
        uptime
    };
    let client = (m.host_observed_samples > 0)
        .then(|| wilson_lower_bound(m.host_online_samples, m.host_observed_samples));
    match (share, client) {
        (Some(s), Some(c)) => 0.7 * s + 0.3 * c,
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => 0.0,
    }
}

fn choice_score(weight_millis: i64) -> f64 {
    // Eight fully weighted independent buyers reaches roughly 63%; additional
    // buyers still matter but no single popularity wave can dominate quality.
    1.0 - (-(weight_millis.max(0) as f64 / 8_000.0)).exp()
}

fn breadth_score(apps: i64, countries: i64, supply_units: i64) -> f64 {
    let apps = (apps.max(0) as f64 / 3.0).min(1.0);
    let countries = (countries.max(0) as f64 / 5.0).min(1.0);
    let supply = (supply_units.max(0) as f64 / 10.0).min(1.0);
    0.5 * apps + 0.25 * countries + 0.25 * supply
}

fn validate_share_windows_tx(tx: &Connection) -> Result<(), AppError> {
    let invalid_timestamp: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM market_provider_share_windows
                WHERE julianday(starts_at) IS NULL
                   OR (ends_at IS NOT NULL AND julianday(ends_at) IS NULL)
                   OR (ends_at IS NOT NULL
                       AND julianday(ends_at) < julianday(starts_at))
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_db("validate Market Provider Share window timestamps"))?;
    if invalid_timestamp {
        return Err(AppError::Internal(
            "Market Provider Share window contains an invalid or reversed timestamp".into(),
        ));
    }
    let overlap: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1
                FROM market_provider_share_windows left_window
                JOIN market_provider_share_windows right_window
                  ON right_window.listing_id = left_window.listing_id
                 AND right_window.id > left_window.id
                WHERE julianday(left_window.starts_at) <
                      COALESCE(julianday(right_window.ends_at), 5373484.499999)
                  AND julianday(right_window.starts_at) <
                      COALESCE(julianday(left_window.ends_at), 5373484.499999)
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_db("validate Market Provider Share window overlap"))?;
    if overlap {
        return Err(AppError::Internal(
            "Market Provider Share windows overlap".into(),
        ));
    }
    let lifecycle_drift: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1
                FROM share_market_listings listing
                LEFT JOIN market_provider_share_windows open_window
                  ON open_window.listing_id = listing.id
                 AND open_window.ends_at IS NULL
                WHERE (
                    listing.status = 'active' AND listing.deleted_at IS NULL
                    AND listing.market_provider_id IS NOT NULL
                    AND (open_window.id IS NULL
                         OR open_window.market_provider_id != listing.market_provider_id)
                ) OR (
                    (listing.status != 'active' OR listing.deleted_at IS NOT NULL
                     OR listing.market_provider_id IS NULL)
                    AND open_window.id IS NOT NULL
                )
             )",
            [],
            |row| row.get(0),
        )
        .map_err(map_db("validate Market Provider Share window lifecycle"))?;
    if lifecycle_drift {
        return Err(AppError::Internal(
            "Market Provider Share window lifecycle drift detected".into(),
        ));
    }
    Ok(())
}

// The same paid settlement rows feed buyer counts, uptime and the seller's breakdown.
// Bind the inclusive UTC day range at ?2 and ?3. Only buyer counts require delivery.
macro_rules! with_paid_daily {
    // Only quality and the seller's breakdown deduct platform downtime.
    // Intervals never overlap, so at most one earlier start can reach this day.
    (scored, $query:expr) => {
        with_paid_daily!(concat!(",
        service AS (
            SELECT d.*,max(d.day*86400000,coalesce(l.applied_ms,0)) AS start_ms
            FROM paid_daily d CROSS JOIN share_daily_lots l ON l.id=d.lot_id
        ), scored_daily AS (
            SELECT d.*,CASE WHEN d.down_seconds>0 THEN max(0,d.down_seconds-coalesce((
                SELECT sum(min(o.ended_ms,d.start_ms+d.service_seconds*1000)
                           -max(o.started_ms,d.start_ms))/1000
                FROM share_daily_outages o
                WHERE o.share_id=d.share_id AND o.reason IN (SELECT value FROM json_each(?4))
                  AND o.started_ms>=coalesce((SELECT max(prev.started_ms) FROM share_daily_outages prev
                       WHERE prev.share_id=d.share_id AND prev.started_ms<=d.start_ms),d.start_ms)
                  AND o.started_ms<d.start_ms+d.service_seconds*1000 AND o.ended_ms>d.start_ms
            ),0)) ELSE 0 END AS seller_down
            FROM service d
        ) ", $query))
    };
    ($query:expr) => {
        concat!("WITH paid_daily AS (
            SELECT s.provider_user_id AS seller,s.buyer_user_id AS buyer,s.share_id,s.offer_id,s.installation_id,
                   d.lot_id,d.day,d.service_seconds,d.down_seconds
            FROM share_daily_subscriptions s
            CROSS JOIN share_daily_settlements d ON d.subscription_id=s.id
            WHERE s.kind='paid' AND s.buyer_user_id!=s.provider_user_id
              AND d.service_seconds>0 AND d.day BETWEEN ?2 AND ?3
        ) ", $query)
    };
}

fn paid_days(now: DateTime<Utc>) -> (i64, i64) {
    let today = now.timestamp().div_euclid(86_400);
    (today - SHARE_QUALITY_WINDOW_DAYS + 1, today)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareDowntime {
    share_name: String,
    service_seconds: i64,
    down_seconds: i64,
}

pub(crate) fn seller_downtime(
    conn: &Connection,
    seller: &str,
    now: DateTime<Utc>,
) -> Result<Vec<ShareDowntime>, AppError> {
    let (first, today) = paid_days(now);
    let mut stmt = conn.prepare(with_paid_daily!(scored,
        "SELECT MIN(d.offer_id),COALESCE(MAX(s.subdomain),''),SUM(d.service_seconds),SUM(d.seller_down) AS down
         FROM scored_daily d LEFT JOIN shares s ON s.share_id=d.share_id AND s.installation_id=d.installation_id
         WHERE d.seller=?1 GROUP BY d.share_id HAVING down>0
         ORDER BY down DESC,d.share_id LIMIT 3"
    ))?;
    let rows = stmt.query_map(params![seller, first, today, PLATFORM_JSON.as_str()], |r| {
        Ok(ShareDowntime {
            share_name: crate::market_providers::public_share_name(
                &r.get::<_, String>(0)?,
                &r.get::<_, String>(1)?,
            ),
            service_seconds: r.get(2)?,
            down_seconds: r.get(3)?,
        })
    })?;
    rows.collect::<crate::db::Result<_>>()
        .map_err(map_db("read seller downtime"))
}

// Share purchases share bit 1, Client is bit 2. Both projections use the
// highest weight per buyer from this snapshot, even on a first publication.
macro_rules! with_selections {
    ($query:literal) => {
        with_paid_daily!(scored, concat!(", selections(profile, buyer, first_at, last_at, source, weight) AS (
            SELECT w.market_provider_id, s.renter_user_id, s.activated_at, s.activated_at, 1,
                   CASE WHEN s.daily_rate_minor IS NULL AND s.cycle_price_minor IS NULL
                        THEN ?13 ELSE ?12 END
            FROM share_market_subscriptions s
            JOIN market_provider_share_windows w ON w.listing_id=s.listing_id
             AND julianday(s.activated_at)>=julianday(w.starts_at)
             AND (w.ends_at IS NULL OR julianday(s.activated_at)<julianday(w.ends_at))
            JOIN market_provider_profiles p ON p.id=w.market_provider_id
            WHERE s.activated_at>=?9
              AND (p.user_id IS NULL OR s.renter_user_id!=p.user_id)
              AND lower(trim(s.renter_email))!=p.canonical_email
              AND (s.status!='released' OR
                   julianday(COALESCE(s.released_at,s.updated_at))-julianday(s.activated_at)>=1.0)
            UNION ALL
            SELECT p.id, r.buyer_id,
                   strftime('%Y-%m-%dT%H:%M:%SZ',r.activated_at,'unixepoch'),
                   strftime('%Y-%m-%dT%H:%M:%SZ',r.activated_at,'unixepoch'), 2,
                   CASE WHEN coalesce(c.cycle_price_minor,q.cycle_price_minor)=0 THEN ?13 ELSE ?12 END
            FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
            LEFT JOIN market_platform_contracts c ON c.product_kind='client_host' AND c.product_ref=r.id
            JOIN market_provider_profiles p ON p.user_id=r.seller_id
            JOIN client_market_rental_identities a ON a.installation_id=r.id
            WHERE r.activated_at>=unixepoch(?9) AND r.buyer_id!=r.seller_id
              AND lower(trim(r.tenant_email)) NOT IN (p.canonical_email,lower(trim(a.provider_email)))
              AND (r.cutoff_at IS NULL OR r.cutoff_at-r.activated_at>=86400)
            UNION ALL
            SELECT p.id, d.buyer,
                   strftime('%Y-%m-%dT00:00:00Z',MIN(d.day)*86400,'unixepoch'),
                   strftime('%Y-%m-%dT00:00:00Z',MAX(d.day)*86400,'unixepoch'), 1, ?12
            FROM paid_daily d JOIN market_provider_profiles p ON p.user_id=d.seller
            WHERE d.service_seconds>d.down_seconds
            GROUP BY p.id,d.buyer
            UNION ALL
            SELECT p.id, o.buyer,
                   strftime('%Y-%m-%dT%H:%M:%SZ',MIN(o.started_ms)/1000,'unixepoch'),
                   strftime('%Y-%m-%dT%H:%M:%SZ',MAX(o.started_ms)/1000,'unixepoch'), 1, ?12
            FROM token_market_orders o INDEXED BY token_market_orders_history
            JOIN market_provider_profiles p ON p.user_id=o.seller
            WHERE o.started_ms BETWEEN ?10 AND ?11 AND o.status='success' AND o.paid_units>0
              AND o.buyer!=o.seller
            GROUP BY p.id,o.buyer
            HAVING MIN(o.started_ms)/86400000 != MAX(o.started_ms)/86400000
        ), effective(profile,buyer,first_at,last_at,mask,weight) AS (
            SELECT profile,buyer,MIN(first_at),MAX(last_at),MIN(source) | MAX(source),MAX(weight)
            FROM selections GROUP BY profile,buyer
        ) ", $query))
    };
}

// Pack the rows on the reader so replacing the projection takes one bulk
// insert. A merge can remove a profile while we wait for the writer.
fn selections(conn: &Connection, now: DateTime<Utc>) -> Result<String, AppError> {
    conn.query_row(with_selections!(
        "SELECT json_group_array(json_array(profile,buyer,first_at,last_at,mask,weight)) FROM effective"
    ), history_params(now), |r| r.get(0)).map_err(map_db("read Market Provider effective choices"))
}

fn replace_selections_tx(tx: &Connection, rows: &str, timestamp: &str) -> Result<(), AppError> {
    tx.execute("DELETE FROM market_provider_effective_selections", [])?;
    tx.execute(
        "INSERT INTO market_provider_effective_selections (
            market_provider_id,buyer_user_id,first_selected_at,last_selected_at,
            source_mask,weight_millis,refreshed_at
         )
         SELECT p.id, r.value->>1, r.value->>2, r.value->>3, r.value->>4, r.value->>5, ?2
         FROM json_each(?1) r CROSS JOIN market_provider_profiles p ON p.id=r.value->>0",
        params![rows, timestamp],
    )?;
    Ok(())
}

// Resolve ownership once per generation. CROSS JOIN keeps each indexed range
// lookup on the inside, even before SQLite has statistics for a new database.
const HISTORY_SQL: &str = with_selections!( ",
windows(profile,share_id,installation_id,starts,ends) AS MATERIALIZED (
    SELECT w.market_provider_id,l.share_id,l.installation_id,unixepoch(w.starts_at),unixepoch(w.ends_at)
    FROM market_provider_share_windows w JOIN share_market_listings l ON l.id=w.listing_id
    UNION ALL
    SELECT p.id,o.share_id,o.installation_id,o.created_ms/1000,
           CASE WHEN o.status='closed' THEN o.updated_ms/1000 END
    FROM share_daily_offers o JOIN market_provider_profiles p ON p.user_id=o.provider_user_id
    UNION ALL
    SELECT p.id,l.share_id,l.installation,l.applied_ms/1000,
           COALESCE(MIN(l.retired_ms,l.expires_ms),l.retired_ms,l.expires_ms)/1000
    FROM token_market_listings l JOIN market_provider_profiles p ON p.user_id=l.seller
    WHERE l.applied_ms IS NOT NULL
), probes AS (
    SELECT DISTINCT w.profile,o.observation_id,o.slot_start,o.outcome='success' AS healthy
    FROM windows w
    CROSS JOIN share_model_health_slots slot ON slot.share_id=w.share_id
     AND slot.slot_start>=MAX(?1,w.starts) AND slot.slot_start<COALESCE(w.ends,9223372036854775807)
    CROSS JOIN share_model_probe_observations o ON o.observation_id=slot.observation_id
     AND o.slot_start=slot.slot_start AND o.installation_id=w.installation_id
), quality AS (
    SELECT profile,SUM(share_ok) AS successes,COUNT(share_ok) AS probes,
           SUM(host_ok) AS online,COUNT(host_ok) AS observed,COUNT(DISTINCT at/86400) AS days
    FROM (
        SELECT profile,slot_start AS at,healthy AS share_ok,NULL AS host_ok FROM probes
        UNION ALL
        SELECT p.id,h.checked_at,NULL,h.healthy FROM market_provider_profiles p
        CROSS JOIN online_client_probes h ON h.seller_id=p.user_id AND h.checked_at>=unixepoch(?7)
    ) GROUP BY profile
), paid_time AS (
    SELECT seller,SUM(service_seconds) AS service,SUM(seller_down) AS down
    FROM scored_daily GROUP BY seller HAVING SUM(service_seconds)>=86400
), requests AS (
    SELECT DISTINCT w.profile,l.request_id,l.first_token_ms,
           CASE WHEN lower(l.usage_state)='observed' AND l.output_tokens>0
                THEN l.output_tokens*1000.0/l.latency_ms END AS tps
    FROM windows w
    CROSS JOIN share_request_logs l INDEXED BY idx_share_request_logs_share_id
      ON l.share_id=w.share_id AND l.installation_id=w.installation_id
     AND l.created_at>=MAX(?8,w.starts) AND l.created_at<COALESCE(w.ends,9223372036854775807)
    WHERE l.status_code BETWEEN 200 AND 299 AND l.is_health_check=0
      AND l.is_streaming!=0 AND lower(l.stream_status)='completed'
      AND l.first_token_ms>0 AND l.latency_ms>l.first_token_ms
), speed AS (
    SELECT profile,AVG(first_token_ms) AS ttft,AVG(tps) AS tps,COUNT(*) AS samples
    FROM requests GROUP BY profile
), outcomes AS (
    SELECT w.market_provider_id AS profile,s.activated_at IS NOT NULL AS success
    FROM share_market_subscriptions s
    JOIN market_provider_share_windows w ON w.listing_id=s.listing_id
     AND julianday(COALESCE(s.activated_at,s.created_at))>=julianday(w.starts_at)
     AND (w.ends_at IS NULL OR julianday(COALESCE(s.activated_at,s.created_at))<julianday(w.ends_at))
    JOIN market_provider_profiles p ON p.id=w.market_provider_id
    WHERE (p.user_id IS NULL OR s.renter_user_id!=p.user_id)
      AND lower(trim(s.renter_email))!=p.canonical_email
      AND (s.activated_at IS NOT NULL OR s.status='grant_failed')
      AND julianday(COALESCE(s.activated_at,s.created_at))>=julianday(?5)
    UNION ALL
    SELECT p.id,r.activated_at IS NOT NULL FROM online_client_leases r
    JOIN market_provider_profiles p ON p.user_id=r.seller_id
    JOIN client_market_rental_identities a ON a.installation_id=r.id
    WHERE r.created_at>=unixepoch(?5) AND (r.activated_at IS NOT NULL OR r.released_at IS NOT NULL)
      AND r.buyer_id!=r.seller_id AND lower(trim(r.tenant_email)) NOT IN (p.canonical_email,lower(trim(a.provider_email)))
    UNION ALL
    SELECT p.id,l.status IN ('active','closed') FROM share_daily_lots l
    JOIN share_daily_subscriptions s ON s.id=l.subscription_id
    JOIN market_provider_profiles p ON p.user_id=l.provider_user_id
    WHERE s.kind='paid' AND l.kind='base' AND l.buyer_user_id!=l.provider_user_id AND l.created_ms>=?6
      AND (l.status IN ('active','closed') OR
           (l.status='failed' AND l.failure IN ('client_refused','client_silent','start_unavailable')))
), fulfillment AS (
    SELECT profile,SUM(success) AS fulfilled,COUNT(*) AS total FROM outcomes GROUP BY profile
), choices AS (
    SELECT profile,COUNT(*) AS buyers,SUM(weight) AS weight,
           COUNT(*) FILTER (WHERE weight=?12) AS paid_buyers
    FROM effective GROUP BY profile
)
SELECT p.id,COALESCE(q.successes,0),COALESCE(q.probes,0),COALESCE(q.online,0),
       COALESCE(q.observed,0),COALESCE(q.days,0),COALESCE(c.buyers,0),COALESCE(c.weight,0),
       COALESCE(f.fulfilled,0),COALESCE(f.total,0),s.ttft,s.tps,COALESCE(s.samples,0),
       COALESCE(t.service,0),COALESCE(t.down,0),COALESCE(c.paid_buyers,0)
FROM market_provider_profiles p
LEFT JOIN quality q ON q.profile=p.id LEFT JOIN speed s ON s.profile=p.id
LEFT JOIN paid_time t ON t.seller=p.user_id
LEFT JOIN choices c ON c.profile=p.id LEFT JOIN fulfillment f ON f.profile=p.id
WHERE p.status IN ('active','paused')");

fn history_params(now: DateTime<Utc>) -> impl crate::db::Params {
    let fulfillment = now - Duration::days(FULFILLMENT_WINDOW_DAYS);
    let selection = now - Duration::days(SELECTION_WINDOW_DAYS);
    let (first, today) = paid_days(now);
    params![
        (now - Duration::days(SHARE_QUALITY_WINDOW_DAYS)).timestamp(),
        first,
        today,
        PLATFORM_JSON.as_str(),
        fulfillment.to_rfc3339(),
        fulfillment.timestamp_millis(),
        (now - Duration::days(HOST_QUALITY_WINDOW_DAYS))
            .format("%Y-%m-%d")
            .to_string(),
        (now - Duration::days(PERFORMANCE_WINDOW_DAYS)).timestamp(),
        selection.to_rfc3339(),
        selection.timestamp_millis(),
        now.timestamp_millis(),
        PAID_CHOICE_WEIGHT_MILLIS,
        FREE_CHOICE_WEIGHT_MILLIS,
    ]
}

fn candidates_tx(
    tx: &Connection,
    now: DateTime<Utc>,
    only: Option<&str>,
    ready: Option<&ReadyShares>,
) -> Result<Vec<Candidate>, AppError> {
    let mut supply = crate::market_providers::live_supply(tx, only, now.timestamp_millis(), ready)?;
    if supply.is_empty() {
        return Ok(Vec::new());
    }
    let refunds = crate::share_daily::forced_refunds(
        tx,
        supply.values().filter_map(|live| live.seller_id.as_deref()),
        now.timestamp_millis(),
    )?;
    let records = crate::online_client_market::rental_records(
        tx,
        supply
            .values()
            .filter(|live| live.inventory.has_client_market)
            .filter_map(|live| live.seller_id.as_deref()),
        now.timestamp(),
    );
    let mut statement = tx.prepare(HISTORY_SQL)?;
    let rows = statement.query_map(history_params(now), |r| {
        let metrics = ProviderMetrics {
            share_probe_successes: r.get(1)?,
            share_probe_total: r.get(2)?,
            share_service_seconds: r.get(13)?,
            share_down_seconds: r.get(14)?,
            host_online_samples: r.get(3)?,
            host_observed_samples: r.get(4)?,
            effective_choice_weight_millis: r.get(7)?,
            paid_buyer_count: r.get(15)?,
            fulfillment_successes: r.get(8)?,
            fulfillment_total: r.get(9)?,
            forced_refunds: None,
            client_reclaims: None,
            performance_samples: r.get(12)?,
            inventory: Default::default(),
        };
        Ok((
            r.get::<_, String>(0)?,
            metrics,
            r.get(5)?,
            r.get(6)?,
            r.get(10)?,
            r.get(11)?,
        ))
    })?;
    let mut candidates = Vec::with_capacity(supply.len());
    for row in rows {
        let (profile_id, mut metrics, observation_days, independent_buyers, ttft_ms, tps) = row?;
        let Some(live) = supply.remove(&profile_id) else {
            continue;
        };
        metrics.inventory = live.inventory;
        let inventory = &metrics.inventory;
        let service_quality = blended_quality(&metrics);
        let effective_choice = choice_score(metrics.effective_choice_weight_millis);
        let fulfillment =
            wilson_lower_bound(metrics.fulfillment_successes, metrics.fulfillment_total);
        let supply_breadth = breadth_score(
            inventory.app_count,
            inventory.country_count,
            inventory.available_share_seats
                + inventory.daily_available_count
                + live.token_only
                + inventory.idle_host_total,
        );
        let signals = RankSignals {
            service_quality,
            effective_choice,
            fulfillment,
            supply_breadth,
            independent_buyers,
            observation_days,
        };
        metrics.forced_refunds = live
            .seller_id
            .as_ref()
            .and_then(|id| refunds.get(id))
            .copied();
        metrics.client_reclaims = live
            .seller_id
            .as_ref()
            .and_then(|id| records.get(id))
            .filter(|record| record.frequent_reclaims)
            .map(|record| ClientReclaims {
                reclaimed: record.reclaimed,
                rentals: record.rentals,
            });
        let metrics_json = serde_json::to_string(&metrics).map_err(|error| {
            AppError::Internal(format!("encode Market Provider metrics failed: {error}"))
        })?;
        candidates.push(Candidate {
            profile_id,
            signals,
            service_quality_bps: bps(service_quality),
            effective_choice_bps: bps(effective_choice),
            fulfillment_bps: bps(fulfillment),
            supply_breadth_bps: bps(supply_breadth),
            share_probe_count: metrics.share_probe_total,
            ttft_ms,
            tps,
            metrics_json,
        });
    }
    Ok(candidates)
}

struct RankSnapshot {
    selections: String,
    candidates: Vec<Candidate>,
}

fn rank_snapshot(
    tx: &Connection,
    now: DateTime<Utc>,
    ready: Option<&ReadyShares>,
) -> Result<RankSnapshot, AppError> {
    validate_share_windows_tx(tx)?;
    let selections = selections(tx, now)?;
    let mut candidates = candidates_tx(tx, now, None, ready)?;
    candidates.sort_by(|left, right| {
        right
            .signals
            .eligible()
            .cmp(&left.signals.eligible())
            .then_with(|| {
                right
                    .signals
                    .score()
                    .partial_cmp(&left.signals.score())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left.profile_id.cmp(&right.profile_id))
    });
    Ok(RankSnapshot {
        selections,
        candidates,
    })
}

// Number only surviving profiles. The projection and generation become
// visible together, or the entire publication rolls back.
fn publish(
    conn: &Connection,
    now: DateTime<Utc>,
    generation_id: &str,
    snapshot: RankSnapshot,
) -> Result<usize, AppError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let observed_from = (now - Duration::days(SHARE_QUALITY_WINDOW_DAYS)).to_rfc3339();
    let observed_to = now.to_rfc3339();
    replace_selections_tx(&tx, &snapshot.selections, &observed_to)?;
    tx.execute(
        "INSERT INTO market_provider_rank_generations (
            id, algorithm_version, state, observed_from, observed_to,
            provider_count, created_at
         ) VALUES (?1, ?2, 'building', ?3, ?4, 0, ?4)",
        params![generation_id, ALGORITHM_VERSION, observed_from, observed_to],
    )
    .map_err(map_db("start Market Provider rank generation"))?;
    let mut rank_position = 0i64;
    let mut count = 0;
    for candidate in &snapshot.candidates {
        let eligible = candidate.signals.eligible();
        let inserted = tx
            .execute(
                "INSERT INTO market_provider_rank_entries (
                generation_id, market_provider_id, rank_position, rank_state,
                score_bps, service_quality_bps, effective_choice_bps,
                fulfillment_bps, supply_breadth_bps, independent_buyer_count,
                observation_days, share_probe_count, ttft_ms, tps,
                metrics_json, created_at
             ) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                       ?10, ?11, ?12, ?13, ?14, ?15, ?16
             WHERE EXISTS(SELECT 1 FROM market_provider_profiles WHERE id=?2)",
                params![
                    generation_id,
                    candidate.profile_id,
                    eligible.then_some(rank_position + 1),
                    if eligible { "ranked" } else { "collecting" },
                    eligible.then(|| bps(candidate.signals.score())),
                    candidate.service_quality_bps,
                    candidate.effective_choice_bps,
                    candidate.fulfillment_bps,
                    candidate.supply_breadth_bps,
                    candidate.signals.independent_buyers,
                    candidate.signals.observation_days,
                    candidate.share_probe_count,
                    candidate.ttft_ms,
                    candidate.tps,
                    candidate.metrics_json,
                    observed_to,
                ],
            )
            .map_err(map_db("write Market Provider rank entry"))?;
        count += inserted;
        if inserted != 0 && eligible {
            rank_position += 1;
        }
    }
    tx.execute(
        "UPDATE market_provider_rank_generations
         SET state = 'published', provider_count = ?2, published_at = ?3
         WHERE id = ?1 AND state = 'building'",
        params![
            generation_id,
            i64::try_from(count).unwrap_or(i64::MAX),
            observed_to,
        ],
    )
    .map_err(map_db("publish Market Provider rank generation"))?;
    tx.execute(
        "DELETE FROM market_provider_rank_generations
         WHERE id != ?1 AND created_at < ?2",
        params![
            generation_id,
            (now - Duration::days(GENERATION_RETENTION_DAYS)).to_rfc3339(),
        ],
    )
    .map_err(map_db("prune old Market Provider rank generations"))?;
    tx.commit()?;
    Ok(count)
}

fn finish_generation(
    conn: &Connection,
    now: DateTime<Utc>,
    snapshot: Result<RankSnapshot, AppError>,
) -> Result<usize, AppError> {
    let generation_id = Uuid::new_v4().to_string();
    let result = snapshot.and_then(|rows| publish(conn, now, &generation_id, rows));
    if result.is_err() {
        // Best-effort diagnostic only. A failure never replaces the last
        // published generation, and diagnostic text contains no raw rows.
        let timestamp = now.to_rfc3339();
        let _ = conn.execute(
            "INSERT INTO market_provider_rank_generations (
                    id, algorithm_version, state, observed_from, observed_to,
                    provider_count, failure_summary, created_at
                 ) VALUES (?1, ?2, 'failed', ?3, ?4, 0, ?5, ?4)",
            params![
                generation_id,
                ALGORITHM_VERSION,
                (now - Duration::days(SHARE_QUALITY_WINDOW_DAYS)).to_rfc3339(),
                timestamp,
                "generation_failed",
            ],
        );
        let _ = conn.execute(
            "DELETE FROM market_provider_rank_generations
                 WHERE created_at < ?1
                   AND id NOT IN (
                       SELECT id FROM market_provider_rank_generations
                       WHERE state = 'published'
                       ORDER BY published_at DESC, created_at DESC LIMIT 1
                   )",
            params![(now - Duration::days(GENERATION_RETENTION_DAYS)).to_rfc3339()],
        );
    }
    result
}

#[cfg(test)]
pub(crate) fn generate_conn(
    conn: &Connection,
    now: DateTime<Utc>,
    ready: Option<&ReadyShares>,
) -> Result<usize, AppError> {
    finish_generation(conn, now, rank_snapshot(conn, now, ready))
}

// Keep a compatible generation visible while Clients reconnect. A new
// ranking needs an immediate publication as well as the post-reconnect one.
fn startup_schedule(
    last: Option<(DateTime<Utc>, &str)>,
    started: DateTime<Utc>,
) -> (bool, DateTime<Utc>) {
    let after_grace = started + STARTUP_GRACE;
    match last {
        Some((published, ALGORITHM_VERSION)) if published <= started => (
            false,
            after_grace.max(published + Duration::seconds(REFRESH_INTERVAL_SECS as i64)),
        ),
        Some((_, ALGORITHM_VERSION)) => (false, after_grace),
        _ => (true, after_grace),
    }
}

fn schedule_conn(conn: &Connection, started: DateTime<Utc>) -> (bool, DateTime<Utc>) {
    crate::market_providers::latest_generation_row(conn)
        .and_then(|last| {
            let Some((_, version, published, _)) = last else {
                return Ok(startup_schedule(None, started));
            };
            let at = published.parse().map_err(|_| {
                AppError::Internal("invalid Market Provider publication time".into())
            })?;
            Ok(startup_schedule(Some((at, &version)), started))
        })
        .unwrap_or_else(|error| {
            tracing::warn!(
                check = "rank_schedule",
                category = error.code().unwrap_or("read"),
                %error,
                "Could not read last Market Provider rank, waiting for Clients to reconnect"
            );
            (false, started + STARTUP_GRACE)
        })
}

impl AppStore {
    pub(crate) async fn market_provider_rank_start(&self) -> (bool, tokio::time::Instant) {
        let start = tokio::time::Instant::now();
        let started = Utc::now();
        let (immediate, next) = schedule_conn(&*self.conn.lock().await, started);
        (
            immediate,
            start + (next - started).to_std().unwrap_or_default(),
        )
    }

    async fn read_rank_snapshot(&self, now: DateTime<Utc>) -> Result<RankSnapshot, AppError> {
        let ready = self.token_market_readiness.snapshot(now.timestamp_millis());
        self.read(move |conn| rank_snapshot(conn, now, ready.as_deref()))
            .await
    }

    pub(crate) async fn refresh_market_provider_rank(
        &self,
        now: DateTime<Utc>,
    ) -> Result<usize, (&'static str, AppError)> {
        let identity = {
            let conn = self.conn.lock().await;
            crate::market_provider_identity::reconcile_conn(&conn, now)
        };
        let (snapshot, stage) = match identity {
            Ok(_) => (self.read_rank_snapshot(now).await, "read"),
            Err(error) => (Err(error), "identity"),
        };
        let category = if snapshot.is_ok() { "publish" } else { stage };
        let conn = self.conn.lock().await;
        finish_generation(&conn, now, snapshot).map_err(|error| (category, error))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::share_daily::outage::{PLATFORM_REASONS, ROUTER_GAP, ROUTER_RESTART};

    fn database() -> Connection {
        let conn = crate::test_support::database().expect("copy rank test database");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("enable foreign keys");
        conn
    }

    #[test]
    fn first_publications_allow_clients_to_reconnect() {
        let start = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let grace = start + Duration::minutes(3);
        assert_eq!(startup_schedule(None, start), (true, grace));
        assert_eq!(
            startup_schedule(Some((start, "provider-rank-v4")), start),
            (true, grace)
        );
        for (age, wait) in [(2, 13), (14, 3), (60, 3), (-1, 3)] {
            let last = start - Duration::minutes(age);
            assert_eq!(
                startup_schedule(Some((last, ALGORITHM_VERSION)), start),
                (false, start + Duration::minutes(wait))
            );
        }
    }

    #[test]
    fn an_unreadable_publication_waits_three_minutes() {
        let c = database();
        let start = Utc::now();
        c.execute(
            "INSERT INTO market_provider_rank_generations
            (id,algorithm_version,state,observed_from,observed_to,created_at,published_at)
            VALUES('bad',?1,'published','now','now','now','invalid')",
            params![ALGORITHM_VERSION],
        )
        .unwrap();
        assert_eq!(
            schedule_conn(&c, start),
            (false, start + Duration::minutes(3))
        );
    }

    fn refresh_effective_selections_tx(
        tx: &Connection,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        replace_selections_tx(tx, &selections(tx, now)?, &now.to_rfc3339())
    }

    fn candidate_tx(
        tx: &Connection,
        profile_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Candidate, AppError> {
        Ok(candidates_tx(tx, now, Some(profile_id), None)?
            .pop()
            .expect("test profile"))
    }

    pub(crate) fn insert_profile(conn: &Connection, profile_id: &str, user_id: Option<&str>) {
        if let Some(user_id) = user_id {
            conn.execute(
                "INSERT INTO users (id, email_normalized, status, created_at, last_login_at)
                 VALUES (?1, ?2, 'active', 'now', 'now')",
                params![user_id, format!("{user_id}@example.com")],
            )
            .expect("insert Provider user");
        }
        conn.execute(
            "INSERT INTO market_provider_profiles (
                id, user_id, canonical_email, display_name, claim_state,
                status, created_at, updated_at, claimed_at
             ) VALUES (?1, ?2, ?3, 'Provider test', ?4, 'active', 'now', 'now', ?5)",
            params![
                profile_id,
                user_id,
                format!("{profile_id}@example.com"),
                if user_id.is_some() {
                    "claimed"
                } else {
                    "unclaimed"
                },
                user_id.map(|_| "now"),
            ],
        )
        .expect("insert Market Provider profile");
    }

    fn insert_backing_share(conn: &Connection, share_id: &str, installation_id: &str) {
        conn.execute(
            "INSERT OR IGNORE INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name,
                    owner_email, app_type, enabled_claude, token_limit,
                    parallel_limit, tokens_used, requests_count, share_status,
                    created_at, expires_at, user_grants_json, bindings_json,
                    supported_user_token_periods_json, config_revision, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, 'owner@example.com', 'claude', 1,
                           -1, 3, 0, 0, 'active', '2020-01-01T00:00:00Z',
                           '9999-12-31T23:59:59Z', '{}',
                           '{\"claude\":\"provider-test\"}', '[]', 1,
                           '2020-01-01T00:00:00Z')",
            params![
                share_id,
                format!("pool-{share_id}"),
                installation_id,
                format!("Share {share_id}"),
            ],
        )
        .expect("insert active Share backing row");
        conn.execute(
            "INSERT OR IGNORE INTO share_bindings (share_id, app_type, provider_id)
                 VALUES (?1, 'claude', 'provider-test')",
            params![share_id],
        )
        .expect("insert active Share binding");
    }

    pub(crate) fn daily_listing(c: &Connection, seller: &str, share: &str) {
        insert_backing_share(c, share, share);
        c.execute("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,
            provider_email,app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
            VALUES(?1,?1,?1,?2,'owner@example.com','claude','anthropic',100,5,200,'active',1000,1000)",
            params![share,seller]).unwrap();
    }

    // One subscription and lot per test buyer, with the same times each day.
    pub(crate) fn settled_days(
        c: &Connection,
        share: &str,
        buyer: &str,
        kind: &str,
        first: i64,
        days: i64,
        (service, down): (i64, i64),
    ) {
        let ts = first * 86_400_000;
        c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,
            buyer_user_id,buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
            SELECT ?1,?2,id,share_id,installation_id,?1,?1||'@example.com',provider_user_id,?1,'ended',?3,?3
            FROM share_daily_offers WHERE id=?4",params![buyer,kind,ts,share]).unwrap();
        c.execute("INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,
            daily_usd,rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,
            debit_journal_id,status,applied_ms,created_ms,updated_ms)
            SELECT id,id,id,provider_user_id,1,'base',15,1,?2,?3,15*8640*?3,0,1,id,id,'closed',?4,?4,?4
            FROM share_daily_subscriptions WHERE id=?1",params![buyer,first,days,ts]).unwrap();
        c.execute("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i+1<?3)
            INSERT INTO share_daily_settlements(lot_id,day,subscription_id,fee_units,service_seconds,
                down_seconds,quota_usd,usage_source,refund_units,commission_units,payout,unlock_ms,settled_ms)
            SELECT ?1,?2+i,?1,100,?4,?5,15,'none',CASE WHEN ?4=?5 THEN 100 ELSE 0 END,0,
                CASE WHEN ?4=?5 THEN 'none' ELSE 'pending' END,?6,?6 FROM n",
            params![buyer,first,days,service,down,ts]).unwrap();
    }

    pub(crate) fn token_listing(c: &Connection, seller: &str, share: &str) {
        insert_backing_share(c, share, share);
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
            VALUES(?1,?1,?1,'owner@example.com',?2,'market','pool','[]',0,1000)",params![share,seller]).unwrap();
    }

    fn observe_shares(c: &Connection, at: i64, slots: i64, step: i64) {
        c.execute("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i+1<?2)
            INSERT INTO share_model_probe_observations(observation_id,installation_id,cycle_id,slot_start,
                capacity_pool_id,app_type,api_type,provider_id,health_fingerprint,requested_model,
                actual_model,status,outcome,latency_ms,checked_at,created_at)
            SELECT share_id||'-'||i,installation_id,'cycle-'||i,?1-i*?3,capacity_pool_id,'claude','anthropic',
                'model','fingerprint','model','model','success','success',100,?1-i*?3,?1-i*?3
            FROM shares CROSS JOIN n",params![at,slots,step]).unwrap();
        c.execute("INSERT INTO share_model_health_slots(share_id,slot_start,claim_token,claimed_at,app_type,api_type,
            requested_model,actual_model,status,provider_id,health_fingerprint,observation_id,outcome,evidence_scope,
            evidence_version,checked_at,source,updated_at)
            SELECT installation_id,slot_start,observation_id,slot_start,app_type,api_type,requested_model,actual_model,
                status,provider_id,health_fingerprint,observation_id,outcome,'provider_runtime',2,checked_at,'rank-test',created_at
            FROM share_model_probe_observations",[]).unwrap();
    }

    fn insert_listing(
        conn: &Connection,
        profile_id: &str,
        listing_id: &str,
        share_id: &str,
        installation_id: &str,
        status: &str,
    ) {
        conn.execute(
            "INSERT INTO share_market_listings (
                id, share_id, installation_id, owner_user_id, owner_email,
                status, created_at, updated_at, market_provider_id
             ) VALUES (?1, ?2, ?3, 'owner', 'owner@example.com',
                       ?4, '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z', ?5)",
            params![listing_id, share_id, installation_id, status, profile_id],
        )
        .expect("insert Provider Share listing");
        conn.execute(
            "INSERT INTO market_provider_share_windows (
                id, listing_id, market_provider_id, starts_at, ends_at, created_at
             ) VALUES (?1, ?2, ?3, '2020-01-01T00:00:00Z', ?4,
                       '2020-01-01T00:00:00Z')",
            params![
                format!("window-{listing_id}"),
                listing_id,
                profile_id,
                (status != "active").then_some("2020-01-01T00:00:00Z"),
            ],
        )
        .expect("insert Provider Share window");
        if status == "active" {
            insert_backing_share(conn, share_id, installation_id);
            conn.execute(
                "INSERT INTO share_market_seats (
                    id, listing_id, position, status, token_period_json,
                    offer_revision, created_at, updated_at
                 ) VALUES (?1, ?2, 1, 'available', '{}', 1,
                           '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
                params![format!("seat-{listing_id}"), listing_id],
            )
            .expect("insert active Share seat");
        }
    }

    fn insert_probe_projection(
        conn: &Connection,
        share_id: &str,
        observation_id: &str,
        slot_start: i64,
        outcome: &str,
    ) {
        let (status, failure_domain) = if outcome == "success" {
            ("success", None)
        } else {
            ("failed", Some("upstream"))
        };
        conn.execute(
            "INSERT INTO share_model_health_slots (
                share_id, slot_start, claim_token, claimed_at, app_type, api_type,
                requested_model, actual_model, status, provider_id,
                health_fingerprint, observation_id, outcome, failure_domain,
                evidence_scope, evidence_version, checked_at, source, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?2, 'claude', 'anthropic', 'model-test', 'model-test',
                ?4, 'upstream-test', 'fingerprint-test', ?5, ?6, ?7,
                'provider_runtime', 2, ?2, 'rank-test', ?2
             )",
            params![
                share_id,
                slot_start,
                format!("claim-{share_id}-{slot_start}"),
                status,
                observation_id,
                outcome,
                failure_domain,
            ],
        )
        .expect("insert Share probe projection");
    }

    fn insert_share_subscription(
        conn: &Connection,
        profile_id: &str,
        id: &str,
        status: &str,
        renter_user_id: &str,
        activated_at: Option<&str>,
        daily_rate_minor: Option<i64>,
    ) {
        let listing_id = format!("listing-{id}");
        let share_id = format!("share-{id}");
        let seat_id = format!("seat-{id}");
        conn.execute(
            "INSERT INTO share_market_listings (
                id, share_id, installation_id, owner_user_id, owner_email,
                status, created_at, updated_at, market_provider_id
             ) VALUES (?1, ?2, ?3, 'owner', 'owner@example.com',
                       'active', 'now', 'now', ?4)",
            params![
                listing_id,
                share_id,
                format!("installation-{id}"),
                profile_id
            ],
        )
        .expect("insert ranked Share listing");
        conn.execute(
            "INSERT INTO market_provider_share_windows (
                id, listing_id, market_provider_id, starts_at, ends_at, created_at
             ) VALUES (?1, ?2, ?3, '2020-01-01T00:00:00Z', NULL,
                       '2020-01-01T00:00:00Z')",
            params![format!("window-{listing_id}"), listing_id, profile_id],
        )
        .expect("insert ranked Share window");
        conn.execute(
            "INSERT INTO share_market_seats (
                id, listing_id, position, status, token_period_json,
                daily_rate_minor, offer_revision, created_at, updated_at
             ) VALUES (?1, ?2, 1, 'occupied', '{}', ?3, 1, 'now', 'now')",
            params![seat_id, listing_id, daily_rate_minor],
        )
        .expect("insert ranked Share seat");
        conn.execute(
            "INSERT INTO share_market_subscriptions (
                id, seat_id, listing_id, share_id, installation_id,
                entitlement_id, owner_user_id, owner_email, renter_user_id,
                renter_email, status, token_period_json, daily_rate_minor,
                offer_revision, activated_at, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'owner', 'owner@example.com',
                       ?7, ?8, ?9, '{}', ?10, 1, ?11, 'now', 'now')",
            params![
                id,
                seat_id,
                listing_id,
                share_id,
                format!("installation-{id}"),
                format!("entitlement-{id}"),
                renter_user_id,
                format!("{renter_user_id}@example.com"),
                status,
                daily_rate_minor,
                activated_at,
            ],
        )
        .expect("insert ranked Share subscription");
    }

    #[test]
    fn daily_and_token_listings_independently_publish_a_seller() {
        let c = database();
        let now = Utc::now();
        insert_profile(&c, "mp_daily", Some("daily"));
        insert_profile(&c, "mp_token", Some("token"));
        daily_listing(&c, "daily", "first");
        token_listing(&c, "token", "second");
        c.execute_batch(
            "UPDATE share_daily_policy SET sales_enabled=1;
            UPDATE token_market_settings SET enabled=1;",
        )
        .unwrap();
        assert_eq!(generate_conn(&c, now, None).unwrap(), 2);
        let tx = c.transaction().unwrap();
        for (id, daily, token) in [("mp_daily", 1, 0), ("mp_token", 0, 1)] {
            let candidate = candidate_tx(&tx, id, now).unwrap();
            let metrics: serde_json::Value = serde_json::from_str(&candidate.metrics_json).unwrap();
            assert_eq!(metrics["dailyShareCount"], daily);
            assert_eq!(metrics["tokenShareCount"], token);
            assert_eq!(metrics["hasShareMarket"], daily > 0);
            assert_eq!(metrics["hasTokenMarket"], token > 0);
            assert_eq!(metrics["appCount"], 1);
        }
        drop(tx);
        c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
            .unwrap();
        assert_eq!(
            generate_conn(&c, now + Duration::minutes(1), None).unwrap(),
            1
        );
        assert!(
            !latest_rank_projections(&c)
                .unwrap()
                .contains_key("mp_daily")
        );
        c.execute("UPDATE token_market_settings SET enabled=0", [])
            .unwrap();
        assert_eq!(
            generate_conn(&c, now + Duration::minutes(2), None).unwrap(),
            0
        );
    }

    #[test]
    fn overlapping_offers_count_one_sample_and_stop_at_the_earlier_end() {
        let c = database();
        let now = Utc::now();
        let at = now.timestamp() / 1800 * 1800;
        insert_profile(&c, "mp_both", Some("seller"));
        daily_listing(&c, "seller", "both");
        token_listing(&c, "seller", "both");
        c.execute_batch(
            "UPDATE share_daily_policy SET sales_enabled=1;
            UPDATE token_market_settings SET enabled=1;",
        )
        .unwrap();
        observe_shares(&c, at, 3, 86400);
        c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,
            provider_id,provider_name,app_type,model,request_model,status_code,latency_ms,first_token_ms,
            input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,is_streaming,stream_status,usage_state,
            is_health_check,created_at)
            SELECT observation_id,installation_id,'both','test','up','up','claude','m','m',200,1000,100,1,10,0,0,
                1,'completed','observed',0,slot_start FROM share_model_probe_observations",[]).unwrap();
        let tx = c.transaction().unwrap();
        let check = |n| {
            let candidate = candidate_tx(&tx, "mp_both", now).unwrap();
            let metrics: serde_json::Value = serde_json::from_str(&candidate.metrics_json).unwrap();
            assert_eq!(candidate.signals.observation_days, n);
            assert_eq!(candidate.share_probe_count, n);
            assert_eq!(metrics["performanceSamples"], n);
            assert_eq!(candidate.ttft_ms, Some(100.0));
            assert_eq!(candidate.tps, Some(10.0));
            candidate
        };
        assert_eq!(check(3).signals.supply_breadth, breadth_score(1, 0, 0));
        tx.execute(
            "UPDATE token_market_listings SET expires_ms=?1,retired_ms=?2",
            params![(at - 86400) * 1000, at * 1000],
        )
        .unwrap();
        tx.execute("UPDATE share_daily_offers SET status='paused'", [])
            .unwrap();
        check(3);
        tx.execute(
            "UPDATE share_daily_offers SET status='closed',updated_ms=?1",
            params![(at - 86400) * 1000],
        )
        .unwrap();
        check(1);
        tx.execute(
            "UPDATE token_market_listings SET retired_ms=?1,expires_ms=NULL,installation='another'",
            params![at * 1000],
        )
        .unwrap();
        check(1);
    }

    #[test]
    fn an_unavailable_start_counts_once_and_cancelling_a_wait_does_not() {
        let c = database();
        let now = Utc::now();
        insert_profile(&c, "mp_seller", Some("seller"));
        daily_listing(&c, "seller", "daily");
        for reason in ["start_unavailable", "start_cancelled"] {
            c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,
                buyer_user_id,buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
                VALUES(?1,'paid','daily','daily','daily',?1,?1||'@example.org','seller',?1,'ended',?2,?2)",
                params![reason, now.timestamp_millis()]).unwrap();
            c.execute("INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,
                daily_usd,rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,
                status,failure,created_ms,updated_ms)
                VALUES(?1,?1,?1,'seller',1,'base',15,1,1,30,15*8640*30,0,1,?1,'failed',?1,?2,?2)",
                params![reason, now.timestamp_millis()]).unwrap();
        }
        let outcome: (i64, i64) = c
            .query_row(HISTORY_SQL, history_params(now), |r| {
                Ok((r.get(8)?, r.get(9)?))
            })
            .unwrap();
        assert_eq!(outcome, (0, 1));
    }

    #[test]
    fn paid_delivery_and_two_paid_token_days_count_once_per_buyer() {
        let c = database();
        let now = Utc::now();
        let ts = now.timestamp_millis();
        insert_profile(&c, "mp_seller", Some("seller"));
        daily_listing(&c, "seller", "daily");
        token_listing(&c, "seller", "token");
        c.execute_batch(
            "UPDATE share_daily_policy SET sales_enabled=1;
            UPDATE token_market_settings SET enabled=1;",
        )
        .unwrap();
        observe_shares(&c, now.timestamp() / 1800 * 1800, 7, 86400);
        for (buyer, kind, down) in [
            ("both", "paid", 1),
            ("daily-only", "paid", 0),
            ("seller", "paid", 0),
            ("trial", "trial", 0),
            ("outage", "paid", 60),
        ] {
            settled_days(&c, "daily", buyer, kind, ts / 86_400_000, 1, (60, down));
        }
        // The fully interrupted minute still delivered nothing to "outage".
        c.execute(
            "INSERT INTO share_daily_outages VALUES('daily',?1,?1+60000,?2)",
            params![ts / 86_400_000 * 86_400_000, ROUTER_GAP],
        )
        .unwrap();
        for (reason, kind) in [
            ("client_refused", "base"),
            ("client_silent", "base"),
            ("plan_changed", "base"),
            ("period_over", "base"),
            ("client_silent", "expand"),
        ] {
            c.execute("INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,
                daily_usd,rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,
                status,failure,created_ms,updated_ms)
                VALUES(?1||?2,'both','both','seller',2,?2,15,1,1,1,15*8640,0,1,?1||?2,'failed',?1,?3,?3)",
                params![reason,kind,ts]).unwrap();
        }
        for (i, (buyer, days, paid)) in [
            ("both", 0, 1),
            ("both", 1, 1),
            ("token-only", 1, 1),
            ("token-only", 2, 1),
            ("once", 0, 1),
            ("once", 0, 1),
            ("once", 1, 0),
            ("once", 91, 1),
            ("seller", 0, 1),
            ("seller", 1, 1),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("order-{i}");
            c.execute("INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,
                amount_units,remaining_units,status,created_at,updated_at)
                VALUES(?1,?2,'USD','token_order',?1,'generation',1,0,'captured','now','now')",params![id,buyer]).unwrap();
            c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,
                started_ms,deadline_ms,status,seller,share_id,input_estimate,input_cap,output_cap,reserve_units,
                settlement_seq,paid_units,due_units,unlock_ms,payout)
                VALUES(?1,?2,'key',?1,'req','m','{}',?1,?3,?3,'success','seller','token',0,1,1,1,?4,?5,?5,?3,'credited')",
                params![id,buyer,ts-days*86_400_000_i64,i as i64+1,paid]).unwrap();
        }
        assert_eq!(generate_conn(&c, now, None).unwrap(), 1);
        assert_eq!(
            latest_rank_projections(&c).unwrap()["mp_seller"].rank_position,
            Some(1)
        );
        let buyers = c
            .prepare(
                "SELECT buyer_user_id FROM market_provider_effective_selections
                              WHERE source_mask=1 AND weight_millis=?1 ORDER BY buyer_user_id",
            )
            .unwrap()
            .query_map(params![PAID_CHOICE_WEIGHT_MILLIS], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(buyers, ["both", "daily-only", "token-only"]);
        let candidate = candidate_tx(&c.transaction().unwrap(), "mp_seller", now).unwrap();
        let metrics: serde_json::Value = serde_json::from_str(&candidate.metrics_json).unwrap();
        assert_eq!(candidate.signals.independent_buyers, 3);
        assert_eq!(metrics["paidBuyerCount"], 3);
        assert_eq!(metrics["fulfillmentSuccesses"], 3);
        assert_eq!(metrics["fulfillmentTotal"], 5);
    }

    #[test]
    fn quality_uses_each_available_signal_and_keeps_the_client_weight() {
        let mut m = ProviderMetrics::default();
        assert_eq!(blended_quality(&m), 0.0);
        m.host_online_samples = 80;
        m.host_observed_samples = 100;
        let client = wilson_lower_bound(80, 100);
        assert_eq!(blended_quality(&m), client);
        m.share_service_seconds = 86_400;
        m.share_down_seconds = 21_600;
        assert_eq!(blended_quality(&m), 0.7 * 0.75 + 0.3 * client);
        m.host_observed_samples = 0;
        assert_eq!(blended_quality(&m), 0.75);
        m.share_probe_successes = 95;
        m.share_probe_total = 100;
        let probes = wilson_lower_bound(95, 100);
        assert_eq!(blended_quality(&m), probes * 0.75);
        m.host_observed_samples = 100;
        let interrupted = blended_quality(&m);
        assert_eq!(interrupted, 0.7 * (probes * 0.75) + 0.3 * client);
        m.share_down_seconds = 0;
        assert!(blended_quality(&m) > interrupted);
        m.share_service_seconds = 0;
        assert_eq!(blended_quality(&m), 0.7 * probes + 0.3 * client);
    }

    #[test]
    fn unobserved_outage_counts_after_one_paid_day_without_adding_observations() {
        let c = database();
        let now = Utc::now();
        let today = now.timestamp() / 86_400;
        insert_profile(&c, "mp_seller", Some("seller"));
        daily_listing(&c, "seller", "daily");
        c.execute("UPDATE share_daily_policy SET sales_enabled=1", [])
            .unwrap();
        let slot = now.timestamp() / 1800 * 1800;
        observe_shares(&c, slot, 3, 86400);
        c.execute(
            "UPDATE share_model_health_slots SET observation_id=NULL,outcome='unobserved',
            status='offline',reason_code='control_route_unavailable' WHERE slot_start=?1",
            params![slot],
        )
        .unwrap();
        for (buyer, kind, day, service) in [
            ("trial", "trial", today, 86_400),
            ("seller", "paid", today, 86_400),
            ("tomorrow", "paid", today + 1, 86_400),
            ("refund", "paid", today, 0),
            ("old", "paid", today - 91, 86_400),
            ("outside", "paid", today - 90, 86_400),
        ] {
            settled_days(&c, "daily", buyer, kind, day, 1, (service, service));
        }
        settled_days(
            &c,
            "daily",
            "first",
            "paid",
            today - 89,
            1,
            (86_399, 43_199),
        );
        let read = || candidate_tx(&c.transaction().unwrap(), "mp_seller", now).unwrap();
        let before = read();
        let probes = wilson_lower_bound(2, 2);
        assert_eq!(before.signals.service_quality, probes);
        let metrics: serde_json::Value = serde_json::from_str(&before.metrics_json).unwrap();
        assert_eq!(metrics["shareServiceSeconds"], 0);
        assert_eq!(metrics["shareDownSeconds"], 0);

        // A fully refunded outage still affects quality, even with no probe result.
        settled_days(&c, "daily", "last", "paid", today, 1, (1, 1));
        let after = read();
        assert_eq!(after.share_probe_count, 2);
        assert_eq!(after.signals.observation_days, 2);
        assert_eq!(after.signals.service_quality, probes * 0.5);
        let metrics: serde_json::Value = serde_json::from_str(&after.metrics_json).unwrap();
        assert_eq!(metrics["shareServiceSeconds"], 86_400);
        assert_eq!(metrics["shareDownSeconds"], 43_200);
    }

    #[test]
    fn platform_overlap_is_clipped_per_lot_and_per_utc_day() {
        let c = database();
        let now = Utc::now();
        let (_, today) = paid_days(now);
        let midnight = today * 86_400_000;
        let noon = midnight - 43_200_000;
        insert_profile(&c, "mp_seller", Some("seller"));
        daily_listing(&c, "seller", "daily");
        c.execute("UPDATE share_daily_policy SET sales_enabled=1", [])
            .unwrap();
        settled_days(&c, "daily", "midday", "paid", today - 1, 2, (43_200, 125));
        c.execute(
            "UPDATE share_daily_lots SET applied_ms=?1 WHERE id='midday'",
            params![noon],
        )
        .unwrap();
        // 20 + 60 platform seconds on day one, 100 + 25 on day two.
        c.execute(
            "INSERT INTO share_daily_outages VALUES
            ('daily',?1-10000,?1+20000,?3),('daily',?1+20000,?1+65000,'share_offline'),
            ('daily',?2-60000,?2+100000,?3),('daily',?2+100000,?2+125000,?4),
            ('daily',?2+43200000,?2+43300000,?3)",
            params![noon, midnight, ROUTER_GAP, ROUTER_RESTART],
        )
        .unwrap();
        let read = || candidate_tx(&c.transaction().unwrap(), "mp_seller", now).unwrap();
        let before = read();
        assert_eq!(before.signals.service_quality, 1.0 - 45.0 / 86_400.0);
        let rows = seller_downtime(&c, "seller", now).unwrap();
        assert_eq!(
            (rows[0].service_seconds, rows[0].down_seconds),
            (86_400, 45)
        );
        for cause in PLATFORM_REASONS {
            c.execute(
                "UPDATE share_daily_outages SET reason=?1 WHERE started_ms=?2",
                params![cause, noon + 20000],
            )
            .unwrap();
            let after = read();
            assert!(after.signals.score() > before.signals.score());
            assert_eq!(after.signals.service_quality, 1.0);
            assert!(seller_downtime(&c, "seller", now).unwrap().is_empty());
        }
        // Another buyer recorded less downtime than the overlapping platform interval.
        settled_days(&c, "daily", "short", "paid", today, 1, (60, 1));
        assert!(seller_downtime(&c, "seller", now).unwrap().is_empty());
        let metrics: serde_json::Value = serde_json::from_str(&read().metrics_json).unwrap();
        assert_eq!(metrics["shareServiceSeconds"], 86_460);
        assert_eq!(metrics["shareDownSeconds"], 0);
    }

    fn add_admin_refunds(c: &Connection, seller: Option<&str>) {
        c.execute(
            "INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms,resolved_ms,resolution)
             SELECT id,subscription_id,buyer_user_id,first_day,'slow',created_ms+1,created_ms+2,'refund'
             FROM share_daily_lots WHERE ?1 IS NULL OR provider_user_id=?1",
            params![seller],
        )
        .unwrap();
    }

    pub(crate) fn tied_sellers(c: &Connection) -> DateTime<Utc> {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let (_, today) = paid_days(now);
        for seller in ["a", "b"] {
            insert_profile(c, &format!("mp_{seller}"), Some(seller));
            daily_listing(c, seller, seller);
            for i in 0..3 {
                settled_days(
                    c,
                    seller,
                    &format!("{seller}-{i}"),
                    "paid",
                    today - 7,
                    7,
                    (86_400, 0),
                );
            }
        }
        // One app, no available inventory, seven successful observations per seller.
        c.execute("UPDATE share_daily_policy SET sales_enabled=1", [])
            .unwrap();
        observe_shares(c, now.timestamp(), 7, 86_400);
        now
    }

    #[test]
    fn claims_leave_v5_scores_and_tied_positions_unchanged() {
        let c = database();
        let now = tied_sellers(&c);
        assert_eq!(generate_conn(&c, now, None).unwrap(), 2);
        let before = latest_rank_projections(&c).unwrap();
        assert_eq!(ALGORITHM_VERSION, "provider-rank-v5");
        assert_eq!(before["mp_a"].score_bps, Some(4668));
        assert_eq!(before["mp_a"].rank_position, Some(1));
        assert_eq!(before["mp_b"].rank_position, Some(2));

        add_admin_refunds(&c, Some("a"));
        assert_eq!(
            generate_conn(&c, now + Duration::seconds(1), None).unwrap(),
            2
        );
        assert_eq!(latest_rank_projections(&c).unwrap(), before);
    }

    // All persisted v5 metrics and choices for the tied-seller fixture.
    fn assert_tied_generation(c: &Connection, now: DateTime<Utc>) {
        let (_, today) = paid_days(now);
        let day = |n| {
            DateTime::from_timestamp((today - n) * 86_400, 0)
                .unwrap()
                .format("%Y-%m-%dT00:00:00Z")
                .to_string()
        };
        let mut expected = Vec::new();
        for (seller, position) in [("a", 1), ("b", 2)] {
            let profile = format!("mp_{seller}");
            let raw: String = c
                .query_row(
                    "SELECT json_array(rank_position,rank_state,score_bps,service_quality_bps,
                  effective_choice_bps,fulfillment_bps,supply_breadth_bps,independent_buyer_count,
                  observation_days,share_probe_count,ttft_ms,tps,json(metrics_json))
                FROM market_provider_rank_entries WHERE market_provider_id=?1",
                    params![profile],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&raw).unwrap(),
                serde_json::json!([
                    position,"ranked",4668,6457,3127,4385,1667,3,7,7,null,null,{
                        "shareProbeSuccesses":7,"shareProbeTotal":7,"shareServiceSeconds":1814400,
                        "shareDownSeconds":0,"hostOnlineSamples":0,"hostObservedSamples":0,
                        "fulfillmentSuccesses":3,"fulfillmentTotal":3,"forcedRefunds":0,
                        "effectiveChoiceWeightMillis":3000,"paidBuyerCount":3,"dailyShareCount":1,"dailyAvailableCount":0,
                        "tokenShareCount":0,"hasTokenMarket":false,"activeShareCount":0,"availableShareSeats":0,
                        "hostTotal":0,"idleHostTotal":0,"countryCount":0,"appCount":1,
                        "hasShareMarket":true,"hasClientMarket":false,"performanceSamples":0
                    }
                ])
            );
            for i in 0..3 {
                expected.push(serde_json::json!([
                    profile,
                    format!("{seller}-{i}"),
                    day(7),
                    day(1),
                    1,
                    PAID_CHOICE_WEIGHT_MILLIS,
                    now.to_rfc3339()
                ]));
            }
        }
        let rows = c.prepare("SELECT json_array(market_provider_id,buyer_user_id,first_selected_at,last_selected_at,
            source_mask,weight_millis,refreshed_at) FROM market_provider_effective_selections ORDER BY market_provider_id,buyer_user_id")
            .unwrap().query_map([],|r|r.get::<_,String>(0)).unwrap()
            .map(|row| serde_json::from_str::<serde_json::Value>(&row.unwrap()).unwrap()).collect::<Vec<_>>();
        assert_eq!(rows, expected);
    }

    #[tokio::test]
    async fn rank_reads_while_writer_is_locked_and_ignores_stale_choices_on_both_backends() {
        for memory in [false, true] {
            let store = if memory {
                crate::test_support::in_memory_store()
            } else {
                AppStore::new_in_memory_for_tests().unwrap()
            };
            let c = store.conn.lock().await;
            let now = tied_sellers(&c);
            c.execute("INSERT INTO market_provider_effective_selections VALUES('mp_b','stale','old','old',2,?1,'old')",params![PAID_CHOICE_WEIGHT_MILLIS]).unwrap();
            let guard = (!memory).then_some(c);
            let snapshot = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                store.read_rank_snapshot(now),
            )
            .await
            .expect("rank read waited for the main lock")
            .unwrap();
            drop(guard);
            let c = store.conn.lock().await;
            assert_eq!(finish_generation(&c, now, Ok(snapshot)).unwrap(), 2);
            assert_tied_generation(&c, now);
        }
    }

    #[test]
    fn missing_profile_is_omitted_from_both_projections_before_numbering() {
        let c = database();
        let now = tied_sellers(&c);
        let snapshot = rank_snapshot(&c, now, None).unwrap();
        c.execute("DELETE FROM market_provider_profiles WHERE id='mp_a'", [])
            .unwrap();
        assert_eq!(finish_generation(&c, now, Ok(snapshot)).unwrap(), 1);
        let ranks = latest_rank_projections(&c).unwrap();
        assert_eq!(ranks.len(), 1);
        assert_eq!(ranks["mp_b"].rank_position, Some(1));
        assert_eq!(c.query_row("SELECT COUNT(*) FROM market_provider_effective_selections WHERE market_provider_id='mp_b'",[],|r|r.get::<_,i64>(0)).unwrap(),3);
        assert_eq!(c.query_row("SELECT provider_count FROM market_provider_rank_generations WHERE state='published'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    }

    #[test]
    fn failed_read_or_publication_preserves_the_previous_generation_and_choices() {
        let c = database();
        let now = tied_sellers(&c);
        generate_conn(&c, now, None).unwrap();
        let later = now + Duration::days(1);
        c.execute_batch(
            "CREATE TEMP TRIGGER fail_rank BEFORE INSERT ON market_provider_rank_entries
            BEGIN SELECT RAISE(ABORT,'test'); END;",
        )
        .unwrap();
        assert!(generate_conn(&c, later, None).is_err());
        c.execute_batch("DROP TRIGGER fail_rank; CREATE TEMP VIEW market_provider_share_windows AS SELECT 1 AS missing;").unwrap();
        assert!(generate_conn(&c, later, None).is_err());
        assert_tied_generation(&c, now);
        assert_eq!(
            c.query_row(
                "SELECT COUNT(*) FROM market_provider_rank_generations WHERE state='failed'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
    }

    #[test]
    fn token_readiness_never_changes_v5_scores_or_tied_positions() {
        let c = database();
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let (_, today) = paid_days(now);
        c.execute_batch(
            "UPDATE share_daily_policy SET sales_enabled=0;
            UPDATE token_market_settings SET enabled=1;",
        )
        .unwrap();
        for seller in ["a", "b"] {
            insert_profile(&c, &format!("mp_{seller}"), Some(seller));
            daily_listing(&c, seller, seller);
            for i in 0..3 {
                settled_days(
                    &c,
                    seller,
                    &format!("{seller}-{i}"),
                    "paid",
                    today - 7,
                    7,
                    (86_400, 0),
                );
            }
            for i in 0..4 {
                token_listing(&c, seller, &format!("{seller}-token-{i}"));
            }
        }
        observe_shares(&c, now.timestamp(), 7, 86_400);
        assert_eq!(generate_conn(&c, now, None).unwrap(), 2);
        let before = latest_rank_projections(&c).unwrap();
        assert_eq!(ALGORITHM_VERSION, "provider-rank-v5");
        assert!(before["mp_a"].score_bps.is_some());
        assert_eq!(before["mp_a"].rank_position, Some(1));
        assert_eq!(before["mp_b"].rank_position, Some(2));

        // Only b can take orders. Both still supply four Token-only Shares.
        let ready = ["b-token-0".into(), "b-token-1".into()].into();
        assert_eq!(
            generate_conn(&c, now + Duration::seconds(1), Some(&ready)).unwrap(),
            2
        );
        assert_eq!(latest_rank_projections(&c).unwrap(), before);
        for (id, expected) in [("mp_a", 0), ("mp_b", 2)] {
            let mut stmt = c
                .prepare(
                    "SELECT g.algorithm_version, e.supply_breadth_bps, e.metrics_json
                 FROM market_provider_rank_entries e JOIN market_provider_rank_generations g
                   ON e.generation_id=g.id WHERE e.market_provider_id=?1 ORDER BY g.published_at",
                )
                .unwrap();
            let rows = stmt
                .query_map(params![id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .unwrap()
                .collect::<crate::db::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(rows.len(), 2);
            for ((version, breadth, json), ready) in rows.into_iter().zip([None, Some(expected)]) {
                assert_eq!(version, "provider-rank-v5");
                assert_eq!(breadth, 2667); // one app and four units
                let metrics: serde_json::Value = serde_json::from_str(&json).unwrap();
                assert_eq!(metrics["tokenShareCount"], 4);
                assert_eq!(
                    metrics.get("tokenReadyCount").map(|v| v.as_i64().unwrap()),
                    ready
                );
            }
        }
    }

    #[test]
    fn refresh_200_sellers_and_100k_probes_uses_share_indexes() {
        let c = database();
        let now = Utc::now();
        let tx = c.transaction().unwrap();
        tx.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        let (first, _) = paid_days(now);
        for i in 0..200 {
            let user = format!("seller-{i}");
            let share = format!("share-{i}");
            insert_profile(&tx, &format!("mp_{i}"), Some(&user));
            token_listing(&tx, &user, &share);
            daily_listing(&tx, &user, &share);
            for period in 0..3 {
                let buyer = format!("buyer-{i}-{period}");
                settled_days(
                    &tx,
                    &share,
                    &buyer,
                    "paid",
                    first + 30 * period,
                    30,
                    (86_400, 60),
                );
            }
        }
        add_admin_refunds(&tx, None);
        tx.execute("INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason)
            SELECT s.share_id,d.day*86400000,d.day*86400000+60000,
                CASE d.day%3 WHEN 0 THEN ?1 WHEN 1 THEN ?2 ELSE 'share_offline' END
            FROM share_daily_settlements d JOIN share_daily_subscriptions s ON s.id=d.subscription_id",
            params![ROUTER_GAP,ROUTER_RESTART]).unwrap();
        observe_shares(&tx, now.timestamp() / 1800 * 1800, 500, 1800);
        tx.commit().unwrap();
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {HISTORY_SQL}"))
            .unwrap()
            .query_map(history_params(now), |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        eprintln!("{plan}");
        assert!(plan.contains("SEARCH slot") && plan.contains("idx_share_request_logs_share_id"));
        assert!(plan.lines().any(|line| line.contains("SEARCH o ")
            && line.contains("share_daily_outages")
            && line.contains("started_ms")));
        crate::share_daily::assert_record_indexes(&c, now.timestamp_millis());
        let start = std::time::Instant::now();
        assert_eq!(generate_conn(&c, now, None).unwrap(), 200);
        let elapsed = start.elapsed();
        eprintln!("200 sellers, 100000 probes, 18000 settlements, 600 claims: {elapsed:?}");
        assert_eq!(
            c.query_row(
                "SELECT SUM(share_probe_count),SUM(json_extract(metrics_json,'$.shareServiceSeconds')),
                    SUM(json_extract(metrics_json,'$.shareDownSeconds')),
                    SUM(json_extract(metrics_json,'$.forcedRefunds'))
                 FROM market_provider_rank_entries",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
            )
            .unwrap(),
            (100_000, 18_000 * 86_400, 6_000 * 60, 600)
        );
        // The query plans above guard the speed. CI machines vary several times over,
        // so this limit only catches a scan that grows with sellers times probes.
        assert!(elapsed < std::time::Duration::from_secs(60), "{elapsed:?}");
    }

    #[test]
    fn wilson_bound_rewards_evidence_not_sparse_perfection() {
        assert!(wilson_lower_bound(90, 100) > wilson_lower_bound(1, 1));
        assert!(wilson_lower_bound(99, 100) > wilson_lower_bound(90, 100));
        assert_eq!(wilson_lower_bound(0, 0), 0.0);
    }

    #[test]
    fn rank_requires_both_independent_buyers_and_observation_days() {
        let base = RankSignals {
            service_quality: 1.0,
            effective_choice: 1.0,
            fulfillment: 1.0,
            supply_breadth: 1.0,
            independent_buyers: 3,
            observation_days: 7,
        };
        assert!(base.eligible());
        assert!(
            !RankSignals {
                independent_buyers: 2,
                ..base
            }
            .eligible()
        );
        assert!(
            !RankSignals {
                observation_days: 6,
                ..base
            }
            .eligible()
        );
    }

    #[test]
    fn fulfillment_only_counts_the_recent_window() {
        let conn = database();
        insert_profile(&conn, "mp_window", None);
        conn.execute(
            "UPDATE market_provider_profiles
             SET canonical_email = 'owner@example.com' WHERE id = 'mp_window'",
            [],
        )
        .expect("align windowed Share owner identity");
        let now = Utc::now();
        let recent = (now - Duration::hours(2)).to_rfc3339();
        let expired = (now - Duration::days(FULFILLMENT_WINDOW_DAYS + 30)).to_rfc3339();
        insert_share_subscription(
            &conn,
            "mp_window",
            "recent",
            "active",
            "recent-buyer",
            Some(&recent),
            Some(100),
        );
        insert_share_subscription(
            &conn,
            "mp_window",
            "expired",
            "active",
            "expired-buyer",
            Some(&expired),
            Some(100),
        );
        let tx = conn.transaction().expect("start windowed transaction");
        let candidate = candidate_tx(&tx, "mp_window", now).expect("calculate windowed rank");
        let metrics: serde_json::Value =
            serde_json::from_str(&candidate.metrics_json).expect("decode windowed metrics");
        assert_eq!(metrics["fulfillmentSuccesses"], 1);
        assert_eq!(metrics["fulfillmentTotal"], 1);
        drop(tx);
    }

    #[test]
    fn weights_match_the_published_contract() {
        assert_eq!(
            (
                RANK_WEIGHTS.service_quality,
                RANK_WEIGHTS.effective_choice,
                RANK_WEIGHTS.fulfillment,
                RANK_WEIGHTS.supply_breadth
            ),
            (45, 30, 15, 10)
        );
        assert_eq!((MIN_INDEPENDENT_BUYERS, MIN_OBSERVATION_DAYS), (3, 7));
        assert_eq!(
            u32::from(RANK_WEIGHTS.service_quality)
                + u32::from(RANK_WEIGHTS.effective_choice)
                + u32::from(RANK_WEIGHTS.fulfillment)
                + u32::from(RANK_WEIGHTS.supply_breadth),
            100
        );
        let quality = RankSignals {
            service_quality: 1.0,
            effective_choice: 0.0,
            fulfillment: 0.0,
            supply_breadth: 0.0,
            independent_buyers: 3,
            observation_days: 7,
        };
        let choices = RankSignals {
            service_quality: 0.0,
            effective_choice: 1.0,
            ..quality
        };
        assert!((quality.score() - 0.45).abs() < f64::EPSILON);
        assert!((choices.score() - 0.30).abs() < f64::EPSILON);
    }

    #[test]
    fn share_choice_and_fulfillment_require_real_activation() {
        let conn = database();
        insert_profile(&conn, "mp_share", None);
        conn.execute(
            "UPDATE market_provider_profiles
             SET canonical_email = 'owner@example.com' WHERE id = 'mp_share'",
            [],
        )
        .expect("align ranked Share owner identity");
        let now = Utc::now();
        let activated_at = (now - Duration::hours(2)).to_rfc3339();
        insert_share_subscription(
            &conn,
            "mp_share",
            "pending",
            "grant_pending",
            "pending-buyer",
            None,
            Some(100),
        );
        insert_share_subscription(
            &conn,
            "mp_share",
            "failed",
            "grant_failed",
            "failed-buyer",
            None,
            Some(100),
        );
        insert_share_subscription(
            &conn,
            "mp_share",
            "self",
            "active",
            "owner",
            Some(&activated_at),
            Some(100),
        );
        insert_share_subscription(
            &conn,
            "mp_share",
            "self-email",
            "active",
            "legacy-owner-id",
            Some(&activated_at),
            Some(100),
        );
        conn.execute(
            "UPDATE share_market_subscriptions
             SET renter_email = owner_email WHERE id = 'self-email'",
            [],
        )
        .expect("simulate legacy Share owner id drift");
        insert_share_subscription(
            &conn,
            "mp_share",
            "active",
            "active",
            "active-buyer",
            Some(&activated_at),
            None,
        );

        let tx = conn.transaction().expect("start rank signal transaction");
        refresh_effective_selections_tx(&tx, now).expect("refresh effective choices");
        let selections: Vec<(String, i64)> = tx
            .prepare(
                "SELECT buyer_user_id, weight_millis
                 FROM market_provider_effective_selections ORDER BY buyer_user_id",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()
            })
            .expect("read effective choices");
        assert_eq!(
            selections,
            vec![("active-buyer".into(), FREE_CHOICE_WEIGHT_MILLIS)]
        );

        let candidate = candidate_tx(&tx, "mp_share", now).expect("calculate candidate");
        let metrics: serde_json::Value =
            serde_json::from_str(&candidate.metrics_json).expect("decode candidate metrics");
        assert_eq!(metrics["fulfillmentSuccesses"], 1);
        assert_eq!(metrics["fulfillmentTotal"], 2);
        assert_eq!(
            metrics["effectiveChoiceWeightMillis"],
            FREE_CHOICE_WEIGHT_MILLIS
        );
        assert_eq!(metrics["paidBuyerCount"], 0);
        drop(tx);
    }

    #[test]
    fn share_samples_are_not_multiplied_by_listing_history() {
        let conn = database();
        insert_profile(&conn, "mp_samples", None);
        insert_profile(&conn, "mp_unprojected", None);
        insert_listing(
            &conn,
            "mp_samples",
            "listing-a-old",
            "share-a",
            "installation-samples",
            "closed",
        );
        insert_listing(
            &conn,
            "mp_samples",
            "listing-a-current",
            "share-a",
            "installation-samples",
            "active",
        );
        insert_listing(
            &conn,
            "mp_unprojected",
            "listing-unprojected",
            "share-unprojected",
            "installation-samples",
            "active",
        );
        insert_listing(
            &conn,
            "mp_samples",
            "listing-b",
            "share-b",
            "installation-samples",
            "active",
        );
        let now = Utc::now();
        let slot_start = now.timestamp().div_euclid(1_800) * 1_800;
        conn.execute(
            "INSERT INTO share_model_probe_observations (
                observation_id, installation_id, cycle_id, slot_start,
                capacity_pool_id, app_type, api_type, provider_id,
                health_fingerprint, requested_model, actual_model, status,
                outcome, latency_ms, checked_at, created_at
             ) VALUES (
                'observation-samples', 'installation-samples', 'cycle-samples', ?1,
                'pool-samples', 'claude', 'anthropic', 'upstream-samples',
                'fingerprint-samples', 'model-samples', 'model-samples', 'success',
                'success', 100, ?1, ?1
             )",
            params![slot_start],
        )
        .expect("insert one canonical Provider observation");
        insert_probe_projection(
            &conn,
            "share-a",
            "observation-samples",
            slot_start,
            "success",
        );
        for (request_id, share_id, latency_ms, first_token_ms, output_tokens) in [
            ("request-a", "share-a", 1_000, 100, 10),
            ("request-b", "share-b", 1_000, 100, 30),
            // Output that arrives in one burst at the end still counts over
            // the whole request.
            ("request-burst", "share-b", 1_000, 950, 20),
        ] {
            conn.execute(
                "INSERT INTO share_request_logs (
                    request_id, installation_id, share_id, share_name,
                    provider_id, provider_name, app_type, model, request_model,
                    status_code, latency_ms, first_token_ms, input_tokens,
                    output_tokens, cache_read_tokens, cache_creation_tokens,
                    is_streaming, stream_status, usage_state, is_health_check,
                    created_at
                 ) VALUES (
                    ?1, 'installation-samples', ?2, ?2,
                    'upstream-samples', 'Upstream', 'claude', 'model-samples',
                    'model-samples', 200, ?3, ?4, 1, ?5, 0, 0,
                    1, 'completed', 'observed', 0, ?6
                 )",
                params![
                    request_id,
                    share_id,
                    latency_ms,
                    first_token_ms,
                    output_tokens,
                    now.timestamp(),
                ],
            )
            .expect("insert Provider performance sample");
        }

        let tx = conn
            .transaction()
            .expect("start Provider sample transaction");
        let candidate = candidate_tx(&tx, "mp_samples", now).expect("calculate sample candidate");
        let unprojected = candidate_tx(&tx, "mp_unprojected", now)
            .expect("calculate unprojected Provider candidate");
        assert_eq!(candidate.share_probe_count, 1);
        assert_eq!(unprojected.share_probe_count, 0);
        assert_eq!(candidate.tps, Some(20.0));
        assert!(
            candidate
                .ttft_ms
                .is_some_and(|value| (value - (1_150.0 / 3.0)).abs() < 0.001)
        );
        drop(tx);
    }

    #[test]
    fn share_history_follows_the_listing_ownership_window() {
        let conn = database();
        insert_profile(&conn, "mp_old_owner", None);
        insert_profile(&conn, "mp_new_owner", None);
        insert_listing(
            &conn,
            "mp_new_owner",
            "listing-transfer",
            "share-transfer",
            "installation-transfer",
            "active",
        );
        let now = Utc::now();
        let transfer_at = now - Duration::days(2);
        let reopened_at = now - Duration::days(1);
        conn.execute_batch(
            "DELETE FROM market_provider_share_windows
             WHERE listing_id = 'listing-transfer';",
        )
        .expect("replace default Provider window");
        conn.execute(
            "INSERT INTO market_provider_share_windows (
                id, listing_id, market_provider_id, starts_at, ends_at, created_at
             ) VALUES
                ('window-before-transfer', 'listing-transfer', 'mp_old_owner', ?1, ?2, ?1),
                ('window-after-transfer', 'listing-transfer', 'mp_new_owner', ?3, NULL, ?3)",
            params![
                (now - Duration::days(10)).to_rfc3339(),
                transfer_at.to_rfc3339(),
                reopened_at.to_rfc3339(),
            ],
        )
        .expect("record Provider ownership windows on one stable listing");

        for (suffix, observed_at, outcome, first_token_ms) in [
            ("old", now - Duration::days(3), "failure", 100),
            ("closed-gap", now - Duration::hours(36), "success", 900),
            ("new", now - Duration::hours(12), "success", 300),
        ] {
            let timestamp = observed_at.timestamp();
            let slot_start = timestamp.div_euclid(1_800) * 1_800;
            let status = if outcome == "success" {
                "success"
            } else {
                "failed"
            };
            let failure_domain = (outcome == "failure").then_some("upstream");
            conn.execute(
                "INSERT INTO share_model_probe_observations (
                    observation_id, installation_id, cycle_id, slot_start,
                    capacity_pool_id, app_type, api_type, provider_id,
                    health_fingerprint, requested_model, actual_model, status,
                    outcome, failure_domain, latency_ms, checked_at, created_at
                 ) VALUES (?1, 'installation-transfer', ?2, ?3,
                           'pool-transfer', 'claude', 'anthropic', 'upstream-transfer',
                           'fingerprint-transfer', 'model-transfer', 'model-transfer',
                           ?4, ?5, ?6, 500, ?3, ?3)",
                params![
                    format!("observation-{suffix}"),
                    format!("cycle-{suffix}"),
                    slot_start,
                    status,
                    outcome,
                    failure_domain,
                ],
            )
            .expect("insert ownership-window probe");
            insert_probe_projection(
                &conn,
                "share-transfer",
                &format!("observation-{suffix}"),
                slot_start,
                outcome,
            );
            conn.execute(
                "INSERT INTO share_request_logs (
                    request_id, installation_id, share_id, share_name,
                    provider_id, provider_name, app_type, model, request_model,
                    status_code, latency_ms, first_token_ms, input_tokens,
                    output_tokens, cache_read_tokens, cache_creation_tokens,
                    is_streaming, stream_status, usage_state, is_health_check,
                    created_at
                 ) VALUES (?1, 'installation-transfer', 'share-transfer', 'Transfer',
                           'upstream-transfer', 'Upstream', 'claude', 'model-transfer',
                           'model-transfer', 200, 1300, ?2, 1, 10, 0, 0,
                           1, 'completed', 'observed', 0, ?3)",
                params![format!("request-{suffix}"), first_token_ms, timestamp],
            )
            .expect("insert ownership-window performance sample");
        }
        let activated_before_transfer = (now - Duration::days(3)).to_rfc3339();
        conn.execute(
            "INSERT INTO share_market_subscriptions (
                id, seat_id, listing_id, share_id, installation_id,
                entitlement_id, owner_user_id, owner_email, renter_user_id,
                renter_email, status, token_period_json, daily_rate_minor,
                offer_revision, activated_at, created_at, updated_at
             ) VALUES (
                'subscription-before-transfer', 'seat-listing-transfer',
                'listing-transfer', 'share-transfer', 'installation-transfer',
                'entitlement-before-transfer', 'old-owner', 'old-owner@example.com',
                'buyer-before-transfer', 'buyer-before-transfer@example.com',
                'active', '{}', 100, 1, ?1, ?1, ?1
             )",
            params![activated_before_transfer],
        )
        .expect("insert pre-transfer Share choice and fulfillment");

        let tx = conn
            .transaction()
            .expect("start ownership-window transaction");
        refresh_effective_selections_tx(&tx, now).expect("attribute transfer choices by window");
        let old = candidate_tx(&tx, "mp_old_owner", now).expect("calculate old owner");
        let new = candidate_tx(&tx, "mp_new_owner", now).expect("calculate new owner");
        let old_metrics: serde_json::Value =
            serde_json::from_str(&old.metrics_json).expect("decode old metrics");
        let new_metrics: serde_json::Value =
            serde_json::from_str(&new.metrics_json).expect("decode new metrics");
        assert_eq!(old_metrics["shareProbeTotal"], 1);
        assert_eq!(old_metrics["shareProbeSuccesses"], 0);
        assert_eq!(new_metrics["shareProbeTotal"], 1);
        assert_eq!(new_metrics["shareProbeSuccesses"], 1);
        assert_eq!(old_metrics["fulfillmentSuccesses"], 1);
        assert_eq!(old_metrics["fulfillmentTotal"], 1);
        assert_eq!(new_metrics["fulfillmentTotal"], 0);
        assert_eq!(old.signals.independent_buyers, 1);
        assert_eq!(new.signals.independent_buyers, 0);
        assert_eq!(old.ttft_ms, Some(100.0));
        assert_eq!(new.ttft_ms, Some(300.0));
        drop(tx);
    }

    #[test]
    fn public_share_supply_requires_a_live_share_and_visible_seat() {
        let conn = database();
        insert_profile(&conn, "mp_live_supply", None);
        insert_listing(
            &conn,
            "mp_live_supply",
            "listing-live-supply",
            "share-live-supply",
            "installation-live-supply",
            "active",
        );
        conn.execute(
            "UPDATE shares SET share_status = 'paused' WHERE share_id = 'share-live-supply'",
            [],
        )
        .expect("pause backing Share");
        assert_eq!(
            generate_conn(&conn, Utc::now(), None).expect("generate without live Share"),
            0
        );

        conn.execute_batch(
            "UPDATE shares SET share_status = 'active' WHERE share_id = 'share-live-supply';
             UPDATE share_market_seats SET retired_at = 'now'
             WHERE listing_id = 'listing-live-supply';",
        )
        .expect("retire the only Share seat");
        assert_eq!(
            generate_conn(&conn, Utc::now(), None).expect("generate without visible seat"),
            0
        );

        conn.execute(
            "UPDATE share_market_seats SET retired_at = NULL
             WHERE listing_id = 'listing-live-supply'",
            [],
        )
        .expect("restore visible Share seat");
        conn.execute(
            "UPDATE shares SET enabled_claude = 0 WHERE share_id = 'share-live-supply'",
            [],
        )
        .expect("disable the stale Share binding");
        let tx = conn
            .transaction()
            .expect("start disabled Share app transaction");
        let candidate =
            candidate_tx(&tx, "mp_live_supply", Utc::now()).expect("calculate Share app breadth");
        let metrics: serde_json::Value =
            serde_json::from_str(&candidate.metrics_json).expect("decode Share app metrics");
        assert_eq!(metrics["appCount"], 0);
        drop(tx);
        assert_eq!(
            generate_conn(&conn, Utc::now(), None).expect("generate live Share supply"),
            1
        );
    }

    #[test]
    fn client_entry_marks_do_not_change_the_sellers_rank_signals() {
        let conn = database();
        insert_profile(&conn, "mp_client", Some("seller"));
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        let now = Utc::now();
        crate::test_support::online_lease(
            &conn,
            "lease",
            "physical",
            "seller",
            "buyer",
            &now.to_rfc3339(),
        );
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id)
                    VALUES('physical','lease',?1/300,?1,1,'seller')",params![now.timestamp()]).unwrap();
        let signals = || candidate_tx(&tx, "mp_client", now).unwrap().signals;
        let before = signals();
        tx.execute(
            "INSERT INTO online_client_events(lease_id,event_key,kind,recorded_at)
                    VALUES('lease','entry_down:'||(?1/300),'entry_down',?1)",
            params![now.timestamp()],
        )
        .unwrap();
        assert_eq!(signals(), before);
    }

    #[test]
    fn only_listed_clients_publish_the_provider_and_probes_count_as_observations() {
        let conn = database();
        insert_profile(&conn, "mp_client", Some("seller"));
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        conn.execute("UPDATE online_client_listings SET state='unlisted'", [])
            .unwrap();
        assert_eq!(generate_conn(&conn, Utc::now(), None).unwrap(), 0);
        conn.execute("UPDATE online_client_listings SET state='listed'", [])
            .unwrap();
        assert_eq!(generate_conn(&conn, Utc::now(), None).unwrap(), 1);
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id)
            VALUES('physical','',1,unixepoch(),0,'seller')",[]).unwrap();
        let candidate = candidate_tx(&tx, "mp_client", Utc::now()).unwrap();
        assert_eq!(candidate.signals.observation_days, 1);
    }

    #[test]
    fn choices_and_fulfillment_use_the_seller_at_checkout_and_exclude_self_rentals() {
        let conn = database();
        insert_profile(&conn, "mp_original", Some("seller"));
        insert_profile(&conn, "mp_next", Some("next-seller"));
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        for (id, buyer, email) in [
            ("by-id", "seller", "other@example.test"),
            ("by-email", "other", "seller@example.test"),
            ("external", "buyer", "buyer@example.test"),
        ] {
            conn.execute("INSERT INTO online_client_quotes(id,installation_id,buyer_id,revision,cycle_price_minor,projection_json,expires_at)
                VALUES(?1,'physical',?2,1,0,'{}',0)",params![id,buyer]).unwrap();
            conn.execute("INSERT INTO online_client_leases(id,installation_id,quote_id,buyer_id,tenant_email,seller_id,alias,state,sequence,grant_until,created_at,activated_at,cutoff_at,released_at)
                VALUES(?1,'physical',?1,?2,?3,'seller',?1,'released',2,unixepoch(),unixepoch()-90000,unixepoch()-90000,unixepoch(),unixepoch())",
                params![id,buyer,email]).unwrap();
        }
        conn.execute("UPDATE online_client_listings SET seller_id='next-seller',owner_email='next@example.test'",[]).unwrap();
        let tx = conn.transaction().unwrap();
        let now = Utc::now();
        refresh_effective_selections_tx(&tx, now).unwrap();
        assert_eq!(tx.query_row("SELECT buyer_user_id FROM market_provider_effective_selections WHERE market_provider_id='mp_original'",[],|r|r.get::<_,String>(0)).unwrap(),"buyer");
        for (profile, count) in [("mp_original", 1), ("mp_next", 0)] {
            let candidate = candidate_tx(&tx, profile, now).unwrap();
            let metrics: serde_json::Value = serde_json::from_str(&candidate.metrics_json).unwrap();
            assert_eq!(candidate.signals.independent_buyers, count);
            assert_eq!(metrics["paidBuyerCount"], 0);
            assert_eq!(metrics["fulfillmentSuccesses"], count);
            assert_eq!(metrics["fulfillmentTotal"], count);
        }

        // The same buyer pays for Share after a free Client rental. A self-purchase adds nothing.
        daily_listing(&tx, "seller", "daily");
        for buyer in ["buyer", "seller"] {
            settled_days(&tx, "daily", buyer, "paid", paid_days(now).1, 1, (60, 0));
        }
        refresh_effective_selections_tx(&tx, now).unwrap();
        let choices: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM market_provider_effective_selections
             WHERE market_provider_id='mp_original' AND buyer_user_id='buyer'
               AND source_mask=3 AND weight_millis=?1",
                params![PAID_CHOICE_WEIGHT_MILLIS],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(choices, 1);
        let candidate = candidate_tx(&tx, "mp_original", now).unwrap();
        let metrics: serde_json::Value = serde_json::from_str(&candidate.metrics_json).unwrap();
        assert_eq!(candidate.signals.independent_buyers, 1);
        assert_eq!(metrics["paidBuyerCount"], 1);
        assert_eq!(
            metrics["effectiveChoiceWeightMillis"],
            PAID_CHOICE_WEIGHT_MILLIS
        );
    }

    #[test]
    fn generation_publishes_a_complete_snapshot_and_retains_last_good() {
        let conn = database();
        insert_profile(&conn, "mp_generation", None);
        insert_listing(
            &conn,
            "mp_generation",
            "listing-generation",
            "share-generation",
            "installation-generation",
            "active",
        );
        let now = Utc::now();
        let expired_at = (now - Duration::days(GENERATION_RETENTION_DAYS + 1)).to_rfc3339();
        conn.execute(
            "INSERT INTO market_provider_rank_generations (
                id, algorithm_version, state, observed_from, observed_to,
                provider_count, failure_summary, created_at
             ) VALUES ('expired-failed', ?1, 'failed', ?2, ?2, 0,
                       'generation_failed', ?2)",
            params![ALGORITHM_VERSION, expired_at],
        )
        .expect("insert expired diagnostic generation");
        assert_eq!(
            generate_conn(&conn, now, None).expect("publish generation"),
            1
        );
        let expired_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM market_provider_rank_generations
                 WHERE id = 'expired-failed'",
                [],
                |row| row.get(0),
            )
            .expect("count expired generation");
        assert_eq!(expired_count, 0);

        let published_id: String = conn
            .query_row(
                "SELECT id FROM market_provider_rank_generations
                 WHERE state = 'published'",
                [],
                |row| row.get(0),
            )
            .expect("read published generation");
        let projections = latest_rank_projections(&conn).expect("read published projection");
        assert_eq!(
            projections.get("mp_generation"),
            Some(&RankProjection {
                rank_state: "collecting".into(),
                rank_position: None,
                score_bps: None,
            })
        );
        conn.execute(
            "UPDATE market_provider_profiles
             SET status = 'identity_conflict' WHERE id = 'mp_generation'",
            [],
        )
        .expect("fence published Provider identity");
        assert!(
            !latest_rank_projections(&conn)
                .expect("filter fenced published projection")
                .contains_key("mp_generation")
        );
        conn.execute(
            "UPDATE market_provider_profiles SET status = 'active' WHERE id = 'mp_generation'",
            [],
        )
        .expect("restore Provider identity for last-good test");

        for (id, state, offset) in [
            ("newer-building", "building", 1),
            ("newer-failed", "failed", 2),
        ] {
            let created_at = (now + Duration::seconds(offset)).to_rfc3339();
            conn.execute(
                "INSERT INTO market_provider_rank_generations (
                    id, algorithm_version, state, observed_from, observed_to,
                    provider_count, failure_summary, created_at, published_at
                 ) VALUES (?1, ?2, ?3, ?4, ?4, 0, ?5, ?4, NULL)",
                params![
                    id,
                    ALGORITHM_VERSION,
                    state,
                    created_at,
                    (state == "failed").then_some("generation_failed"),
                ],
            )
            .expect("insert non-published generation");
        }

        let still_published: String = conn
            .query_row(
                "SELECT id FROM market_provider_rank_generations
                 WHERE state = 'published'
                 ORDER BY published_at DESC, created_at DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .expect("read retained generation");
        assert_eq!(still_published, published_id);
        assert_eq!(
            latest_rank_projections(&conn)
                .expect("read retained projection")
                .get("mp_generation")
                .map(|projection| projection.rank_state.as_str()),
            Some("collecting")
        );
    }

    #[test]
    fn generation_fails_closed_on_overlapping_share_windows() {
        let conn = database();
        insert_profile(&conn, "mp_window_drift", None);
        insert_listing(
            &conn,
            "mp_window_drift",
            "listing-window-drift",
            "share-window-drift",
            "installation-window-drift",
            "active",
        );
        conn.execute(
            "INSERT INTO market_provider_share_windows (
                id, listing_id, market_provider_id, starts_at, ends_at, created_at
             ) VALUES (
                'overlapping-window', 'listing-window-drift', 'mp_window_drift',
                '2025-01-01T00:00:00Z', '2030-01-01T00:00:00Z',
                '2025-01-01T00:00:00Z'
             )",
            [],
        )
        .expect("insert corrupt overlapping Provider window");

        assert!(generate_conn(&conn, Utc::now(), None).is_err());
        let states: (i64, i64) = conn
            .query_row(
                "SELECT
                    SUM(CASE WHEN state = 'failed' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN state = 'published' THEN 1 ELSE 0 END)
                 FROM market_provider_rank_generations",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read failed closed generation state");
        assert_eq!(states, (1, 0));
    }

    #[test]
    fn generation_excludes_private_funding_only_identities() {
        let conn = database();
        insert_profile(&conn, "mp_funding_only", None);
        insert_profile(&conn, "mp_public_supply", None);
        insert_listing(
            &conn,
            "mp_public_supply",
            "listing-public-supply",
            "share-public-supply",
            "installation-public-supply",
            "active",
        );

        assert_eq!(
            generate_conn(&conn, Utc::now(), None).expect("publish public supply generation"),
            1
        );
        let projections = latest_rank_projections(&conn).expect("read public supply projection");
        assert!(projections.contains_key("mp_public_supply"));
        assert!(!projections.contains_key("mp_funding_only"));
    }
}
