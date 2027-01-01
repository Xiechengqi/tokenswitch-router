use crate::{
    model_pricing::{ModelPrice, PriceLineKind, ServiceTier, TokenSplit, price_usage},
    models::{AccountUsageBucket, AccountUsageModel, TokenMarketUsage, UsageAmounts, UsageValue},
    share_value_pricing::ValueTokens,
    store::share_value_quotas::owner_prices::PriceBook,
    subscription_usage::{hour_of, price_for},
    supplier_prices::Bindings,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

mod cache;
mod conversations;
mod detail;
mod misses;
mod pages;
mod people;
mod provider;
pub(crate) mod site_users;
mod snapshot;
pub(crate) use cache::Cache;
use conversations::Conversations;
use pages::Request;
#[cfg(test)]
pub(crate) use pages::{consumer_log_sql, provider_queries};
use snapshot::ConsumerView;
#[cfg(test)]
mod account_tests;

use crate::db::{Connection, OptionalExtension, params};
use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::error::AppError;
use crate::models::{
    AccountUsageResponse, GlobalUsageResponse, ProviderInstallationUsage, ProviderShareUsage,
    ProviderUsageResponse, PublicUsageResponse, UpdateUsageCardSettingsRequest, UsageCallerRow,
    UsageCardSettingsResponse, UsageDailyBucket, UsageModelRow, UsageShareRow,
};
use crate::store::AppStore;

const ACTIVE_CLIENT_WINDOW_MINUTES: i64 = 15;
const TOP_MODELS_LIMIT: usize = 32;

struct AccountUsagePeriodWindow {
    period: String,
    bucket_granularity: String,
    days: u32,
    start_at: DateTime<Utc>,
    end: DateTime<Utc>,
    bucket_keys: Vec<String>,
}

fn normalize_account_usage_period(value: &str) -> Result<AccountUsagePeriodWindow, AppError> {
    let now = Utc::now();
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "24h" | "1d" | "1天" => {
            let start_at = now - Duration::hours(24);
            let bucket_keys = account_usage_hour_keys(start_at, now);
            Ok(AccountUsagePeriodWindow {
                period: "24h".to_string(),
                bucket_granularity: "hour".to_string(),
                days: account_usage_date_keys(start_at, now).len() as u32,
                start_at,
                end: now,
                bucket_keys,
            })
        }
        "1w" | "7d" => account_usage_day_window("7d", 7, now),
        "30d" | "30天" => account_usage_day_window("30d", 30, now),
        _ => Err(AppError::BadRequest(
            "usage period must be 24h, 7d, or 30d".into(),
        )),
    }
}

fn account_usage_day_window(
    period: &str,
    days: u32,
    now: DateTime<Utc>,
) -> Result<AccountUsagePeriodWindow, AppError> {
    let today = now.date_naive();
    let start_date = today - Duration::days(i64::from(days.saturating_sub(1)));
    let start_at = start_date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| AppError::Internal("invalid usage start date".into()))?
        .and_utc();
    let date_keys = (0..days)
        .map(|offset| {
            (start_date + Duration::days(i64::from(offset)))
                .format("%Y-%m-%d")
                .to_string()
        })
        .collect::<Vec<_>>();
    Ok(AccountUsagePeriodWindow {
        period: period.to_string(),
        bucket_granularity: "day".to_string(),
        days,
        start_at,
        end: now,
        bucket_keys: date_keys,
    })
}

fn account_usage_hour_keys(start_at: DateTime<Utc>, end_at: DateTime<Utc>) -> Vec<String> {
    let mut bucket = floor_to_utc_hour(start_at);
    let end = floor_to_utc_hour(end_at);
    let mut keys = Vec::new();
    while bucket <= end {
        keys.push(bucket.format("%Y-%m-%dT%H:00:00Z").to_string());
        bucket += Duration::hours(1);
    }
    keys
}

fn floor_to_utc_hour(value: DateTime<Utc>) -> DateTime<Utc> {
    let timestamp = value.timestamp();
    let floored = timestamp - timestamp.rem_euclid(3600);
    DateTime::<Utc>::from_timestamp(floored, 0).unwrap_or(value)
}

fn account_usage_date_keys(start_at: DateTime<Utc>, end_at: DateTime<Utc>) -> Vec<String> {
    let mut date = start_at.date_naive();
    let end = end_at.date_naive();
    let mut keys = Vec::new();
    while date <= end {
        keys.push(date.format("%Y-%m-%d").to_string());
        date += Duration::days(1);
    }
    keys
}

fn normalize_usage_email(value: &str) -> Result<String, AppError> {
    let email = value.trim().to_ascii_lowercase();
    let Some((local, domain)) = email.split_once('@') else {
        return Err(AppError::BadRequest("invalid email".into()));
    };
    if local.is_empty() || domain.is_empty() || !domain.contains('.') {
        return Err(AppError::BadRequest("invalid email".into()));
    }
    if email.len() > 254 {
        return Err(AppError::BadRequest("invalid email".into()));
    }
    Ok(email)
}

fn ensure_user_id(conn: &Connection, email: &str) -> Result<String, AppError> {
    let now = Utc::now().to_rfc3339();
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM users WHERE email_normalized = ?1",
            params![email],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| AppError::Internal(format!("query usage card user failed: {e}")))?
    {
        return Ok(id);
    }
    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO users (id, email_normalized, status, created_at, last_login_at)
         VALUES (?1, ?2, 'active', ?3, ?4)",
        params![id, email, now, now],
    )
    .map_err(|e| AppError::Internal(format!("insert usage card user failed: {e}")))?;
    Ok(id)
}

fn usage_card_settings_response(
    user_id: &str,
    email: &str,
    public_stats_enabled: bool,
) -> UsageCardSettingsResponse {
    UsageCardSettingsResponse {
        user_id: user_id.to_string(),
        email: email.to_string(),
        public_stats_enabled,
    }
}

#[cfg(test)]
fn empty_daily(bucket_keys: &[String]) -> Vec<UsageDailyBucket> {
    bucket_keys
        .iter()
        .map(|date| UsageDailyBucket {
            date: date.clone(),
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            total_tokens: 0,
        })
        .collect()
}

fn count_active_network(conn: &Connection) -> Result<(usize, usize), AppError> {
    let active_cutoff = (Utc::now() - Duration::minutes(ACTIVE_CLIENT_WINDOW_MINUTES)).to_rfc3339();
    let active_shares: i64 = conn
        .query_row(
            "SELECT COUNT(*)
             FROM shares s
             INNER JOIN installations i ON i.id = s.installation_id
             WHERE s.share_status = 'active'
               AND i.lifecycle = 'active'
               AND i.client_activated_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|e| AppError::Internal(format!("count active shares failed: {e}")))?;
    let active_clients: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT i.id)
             FROM installations i
             INNER JOIN shares s ON s.installation_id = i.id
             INNER JOIN installation_notification_state ns ON ns.installation_id = i.id
             WHERE ns.last_heartbeat_at >= ?1
               AND i.lifecycle = 'active'
               AND i.client_activated_at IS NOT NULL
               AND s.share_status = 'active'",
            params![active_cutoff],
            |row| row.get(0),
        )
        .map_err(|e| AppError::Internal(format!("count active clients failed: {e}")))?;
    Ok((
        active_shares.max(0) as usize,
        active_clients.max(0) as usize,
    ))
}

fn installation_label(platform: &str, app_version: &str, subdomain: Option<&str>) -> String {
    if let Some(subdomain) = subdomain.map(str::trim).filter(|value| !value.is_empty()) {
        return subdomain.to_string();
    }
    let platform = platform.trim();
    let app_version = app_version.trim();
    match (platform.is_empty(), app_version.is_empty()) {
        (false, false) => format!("{platform} {app_version}"),
        (false, true) => platform.to_string(),
        (true, false) => app_version.to_string(),
        (true, true) => "installation".to_string(),
    }
}

impl AppStore {
    pub async fn get_usage_card_settings(
        &self,
        email: &str,
    ) -> Result<UsageCardSettingsResponse, AppError> {
        let email = normalize_usage_email(email)?;
        let conn = self.conn.lock().await;
        let user_id = ensure_user_id(&conn, &email)?;
        let public_stats_enabled = conn
            .query_row(
                "SELECT public_stats_enabled FROM users WHERE id = ?1",
                params![user_id],
                |row| Ok(row.get::<_, i64>(0)? != 0),
            )
            .map_err(|e| AppError::Internal(format!("query usage card settings failed: {e}")))?;
        Ok(usage_card_settings_response(
            &user_id,
            &email,
            public_stats_enabled,
        ))
    }

    pub async fn update_usage_card_settings(
        &self,
        email: &str,
        patch: UpdateUsageCardSettingsRequest,
    ) -> Result<UsageCardSettingsResponse, AppError> {
        let email = normalize_usage_email(email)?;
        let conn = self.conn.lock().await;
        let user_id = ensure_user_id(&conn, &email)?;
        conn.execute(
            "UPDATE users SET public_stats_enabled = ?1 WHERE id = ?2",
            params![i64::from(patch.public_stats_enabled), user_id],
        )
        .map_err(|e| AppError::Internal(format!("update usage card settings failed: {e}")))?;
        Ok(usage_card_settings_response(
            &user_id,
            &email,
            patch.public_stats_enabled,
        ))
    }

    pub async fn usage_consumer(
        &self,
        email: &str,
        period: &str,
    ) -> Result<AccountUsageResponse, AppError> {
        Ok(self.consumer_view(email, period).await?.overview.clone())
    }

    // Public projections use only the original token fields, including on
    // nested models and buckets. No price book is loaded on this path.
    async fn public_usage(
        &self,
        email: Option<&str>,
        window: &AccountUsagePeriodWindow,
    ) -> Result<PublicUsageResponse, AppError> {
        let mut usage = Usage::new(window, false);
        usage.read_consumer(self, email, window).await?;
        let mut models = usage
            .models
            .into_iter()
            .map(|(model, c)| UsageModelRow {
                model,
                input_tokens: c.tokens.input,
                output_tokens: c.tokens.output,
                cache_read_tokens: c.tokens.cache_read,
                cache_creation_tokens: c.tokens.cache_write,
                total_tokens: c.tokens.total(),
            })
            .collect::<Vec<_>>();
        models.sort_by_key(|m| std::cmp::Reverse(m.total_tokens));
        models.truncate(TOP_MODELS_LIMIT);
        let daily = window
            .bucket_keys
            .iter()
            .zip(usage.daily)
            .map(|(date, c)| UsageDailyBucket {
                date: date.clone(),
                input_tokens: c.tokens.input,
                output_tokens: c.tokens.output,
                cache_read_tokens: c.tokens.cache_read,
                cache_creation_tokens: c.tokens.cache_write,
                total_tokens: c.tokens.total(),
            })
            .collect();
        let t = usage.totals.tokens;
        Ok(PublicUsageResponse {
            period: window.period.clone(),
            bucket_granularity: window.bucket_granularity.clone(),
            days: window.days,
            input_tokens: t.input,
            output_tokens: t.output,
            cache_read_tokens: t.cache_read,
            cache_creation_tokens: t.cache_write,
            total_tokens: t.total(),
            models,
            daily,
        })
    }

    pub async fn usage_global(&self, period: &str) -> Result<GlobalUsageResponse, AppError> {
        let window = normalize_account_usage_period(period)?;
        self.account_usage
            .global
            .get("", &window.period, async {
                let usage = self.public_usage(None, &window).await?;
                let (active_shares, active_clients) =
                    count_active_network(&*self.conn.lock().await)?;
                Ok(GlobalUsageResponse {
                    period: usage.period,
                    bucket_granularity: usage.bucket_granularity,
                    days: usage.days,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    cache_read_tokens: usage.cache_read_tokens,
                    cache_creation_tokens: usage.cache_creation_tokens,
                    total_tokens: usage.total_tokens,
                    models: usage.models,
                    daily: usage.daily,
                    active_shares,
                    active_clients,
                })
            })
            .await
    }

    pub async fn usage_consumer_by_user_id(
        &self,
        user_id: &str,
        period: &str,
    ) -> Result<Option<(String, PublicUsageResponse)>, AppError> {
        let Ok(user_id) = Uuid::parse_str(user_id.trim()) else {
            return Ok(None);
        };
        let window = normalize_account_usage_period(period)?;
        let conn = self.conn.lock().await;
        let Some((email, public_stats_enabled)) = conn
            .query_row(
                "SELECT email_normalized, public_stats_enabled
                 FROM users
                 WHERE id = ?1 AND status = 'active'",
                params![user_id.to_string()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0)),
            )
            .optional()
            .map_err(|e| AppError::Internal(format!("query public usage card failed: {e}")))?
        else {
            return Ok(None);
        };
        if !public_stats_enabled {
            return Ok(None);
        }
        drop(conn);
        let usage = self
            .account_usage
            .card
            .get(
                &email,
                &window.period,
                self.public_usage(Some(&email), &window),
            )
            .await?;
        Ok(Some((email, usage)))
    }
}

// The same priced request feeds every dimension. Keep the two cache write
// lines together, including TTL-specific rates and the kernel's truncation.
type Amounts = [i128; 4];

#[derive(Default)]
struct Prices {
    books: HashMap<String, Option<PriceBook>>,
    bindings: HashMap<String, Option<Bindings>>,
}

impl Prices {
    async fn load(&mut self, store: &AppStore, r: &Request) {
        if !self.books.contains_key(&r.installation) {
            self.books.insert(
                r.installation.clone(),
                store.price_book(&r.installation).await.ok(),
            );
        }
        if r.supplier.is_none() && !r.app.is_empty() && !self.bindings.contains_key(&r.share) {
            let bindings = Bindings::share(&*store.conn.lock().await, &r.share).ok();
            self.bindings.insert(r.share.clone(), bindings);
        }
    }

    fn price(&self, r: &Request, now: i64) -> Option<&ModelPrice> {
        let book = self.books.get(&r.installation)?.as_ref()?;
        let supplier = if r.supplier.is_none() && !r.app.is_empty() {
            self.bindings.get(&r.share)?.as_ref()?.get(&r.app)
        } else {
            r.supplier.as_deref()
        };
        price_for(
            book,
            supplier,
            &r.model.to_ascii_lowercase(),
            hour_of(r.at),
            now,
        )
    }

    fn quote(&self, r: &Request, now: i64) -> Option<Amounts> {
        let price = self.price(r, now)?;
        let tier = ServiceTier::parse(&r.tier).unwrap_or(ServiceTier::Standard);

        let mut amounts = [0; 4];
        for line in price_usage(price, tier, &r.tokens, r.context())?.lines {
            let i = match line.kind {
                PriceLineKind::Input => 0,
                PriceLineKind::Output => 1,
                PriceLineKind::CacheRead => 2,
                PriceLineKind::CacheWrite => 3,
            };
            amounts[i] += line.amount_micros;
        }
        Some(amounts)
    }
}

#[derive(Default)]
struct Counts {
    tokens: TokenSplit,
    requests: u64,
    priced: Option<Amounts>,
    unpriced: bool,
}

impl Counts {
    fn add(&mut self, t: &TokenSplit, price: Option<Amounts>) {
        self.accumulate(t, price, 1);
    }
    fn accumulate(&mut self, t: &TokenSplit, price: Option<Amounts>, requests: u64) {
        let sum = &mut self.tokens;
        sum.input = sum.input.saturating_add(t.input);
        sum.output = sum.output.saturating_add(t.output);
        sum.cache_read = sum.cache_read.saturating_add(t.cache_read);
        sum.cache_write = sum.cache_write.saturating_add(t.cache_write);
        self.requests += requests;
        if let Some(lines) = price {
            for (total, n) in self.priced.get_or_insert([0; 4]).iter_mut().zip(lines) {
                *total = total.saturating_add(n);
            }
        } else {
            self.unpriced = true;
        }
    }
    fn micros(&self) -> Option<i128> {
        self.priced.map(|a| a.into_iter().sum())
    }
    fn value_order(&self) -> std::cmp::Reverse<(Option<i128>, u64)> {
        std::cmp::Reverse((self.micros(), self.tokens.total()))
    }
    fn value(&self) -> UsageValue {
        UsageValue {
            requests: self.requests,
            usd_micros: self.micros().map(|x| x.to_string()),
            unpriced: self.unpriced,
        }
    }
    fn amounts(&self) -> UsageAmounts {
        let at = |i: usize| self.priced.map(|a| a[i].to_string());
        UsageAmounts {
            input_usd_micros: at(0),
            output_usd_micros: at(1),
            cache_read_usd_micros: at(2),
            cache_write_usd_micros: at(3),
        }
    }
}

type Breakdown = BTreeMap<String, Counts>;
fn models(groups: Breakdown) -> Vec<AccountUsageModel> {
    let mut rows = groups.into_iter().collect::<Vec<_>>();
    rows.sort_by_key(|(_, c)| c.value_order());
    rows.into_iter()
        .map(|(model, c)| AccountUsageModel {
            model,
            input_tokens: c.tokens.input,
            output_tokens: c.tokens.output,
            cache_read_tokens: c.tokens.cache_read,
            cache_creation_tokens: c.tokens.cache_write,
            total_tokens: c.tokens.total(),
            value: c.value(),
        })
        .collect()
}

#[derive(Default)]
struct Share {
    name: String,
    subdomain: Option<String>,
    totals: Counts,
    models: Breakdown,
    callers: Breakdown,
}

struct Usage {
    prices: Option<Prices>,
    now: i64,
    bucket_seconds: i64,
    first: i64,
    totals: Counts,
    empty: u64,
    models: Breakdown,
    daily: Vec<Counts>,
    shares: BTreeMap<(String, String), Share>,
    installations: Option<BTreeMap<String, Counts>>,
    people: Option<people::People>,
    market: Option<Counts>,
    paid: i128,
    conversations: Conversations,
    consumer_log: bool,
}

impl Usage {
    fn new(window: &AccountUsagePeriodWindow, private: bool) -> Self {
        let bucket_seconds = if window.bucket_granularity == "hour" {
            3600
        } else {
            86400
        };
        Self {
            prices: private.then(Prices::default),
            now: window.end.timestamp(),
            bucket_seconds,
            first: window.start_at.timestamp().div_euclid(bucket_seconds),
            daily: window
                .bucket_keys
                .iter()
                .map(|_| Counts::default())
                .collect(),
            totals: Counts::default(),
            empty: 0,
            models: Breakdown::new(),
            shares: BTreeMap::new(),
            installations: None,
            people: None,
            market: None,
            paid: 0,
            conversations: Conversations::default(),
            consumer_log: false,
        }
    }
    fn record(&mut self, mut r: Request) {
        if let Some(order) = &r.order {
            r.tokens = order.tokens();
            if self.prices.is_some() {
                self.paid += i128::from(order.paid);
                self.market.get_or_insert_default();
            }
        }
        let consumer_log = self.consumer_log && r.order.is_none();
        let idx = (r.at.div_euclid(self.bucket_seconds) - self.first) as usize;
        let empty = r.tokens.is_empty();
        let price = self
            .prices
            .as_ref()
            .filter(|_| !empty)
            .and_then(|prices| prices.quote(&r, self.now));
        if let Some(people) = &mut self.people {
            people.record(&r, price, idx);
        }
        if empty {
            self.empty += u64::from(r.failed);
            if consumer_log && r.failed {
                self.conversations
                    .record(r, None, self.prices.as_ref().unwrap(), self.now);
            }
            return;
        }
        if self.conversations.rows.is_some() {
            self.conversations
                .record(r, price, self.prices.as_ref().unwrap(), self.now);
            return;
        }
        self.totals.add(&r.tokens, price);
        if let Some(day) = self.daily.get_mut(idx) {
            day.add(&r.tokens, price);
        }
        self.models
            .entry(r.model.clone())
            .or_default()
            .add(&r.tokens, price);
        if self.prices.is_none() {
            return;
        }
        if r.order.is_some() {
            self.market.get_or_insert_default().add(&r.tokens, price);
        } else {
            let installation = if let Some(installations) = &mut self.installations {
                installations
                    .entry(r.installation.clone())
                    .or_default()
                    .add(&r.tokens, price);
                std::mem::take(&mut r.installation)
            } else {
                String::new()
            };
            let share = self
                .shares
                .entry((installation, r.share.clone()))
                .or_default();
            if !r.caller.is_empty() && self.installations.is_some() {
                share
                    .callers
                    .entry(std::mem::take(&mut r.caller))
                    .or_default()
                    .add(&r.tokens, price);
            }
            if share.name.is_empty() {
                share.name.clone_from(&r.name);
            }
            if share.subdomain.is_none() {
                share.subdomain.clone_from(&r.subdomain);
            }
            share.totals.add(&r.tokens, price);
            share
                .models
                .entry(r.model.clone())
                .or_default()
                .add(&r.tokens, price);
            if consumer_log {
                self.conversations
                    .record(r, price, self.prices.as_ref().unwrap(), self.now);
            }
        }
    }

    fn unpriced(&self) -> Vec<String> {
        self.models
            .iter()
            .filter(|(_, c)| c.unpriced)
            .map(|(name, _)| name.clone())
            .collect()
    }
    fn buckets(&self, window: &AccountUsagePeriodWindow) -> Vec<AccountUsageBucket> {
        window
            .bucket_keys
            .iter()
            .zip(&self.daily)
            .map(|(date, c)| AccountUsageBucket {
                date: date.clone(),
                input_tokens: c.tokens.input,
                output_tokens: c.tokens.output,
                cache_read_tokens: c.tokens.cache_read,
                cache_creation_tokens: c.tokens.cache_write,
                total_tokens: c.tokens.total(),
                value: c.value(),
                amounts: c.amounts(),
            })
            .collect()
    }

    fn consumer(self, window: &AccountUsagePeriodWindow) -> AccountUsageResponse {
        let daily = self.buckets(window);
        let unpriced_models = self.unpriced();
        let mut shares = self.shares.into_iter().collect::<Vec<_>>();
        shares.sort_by_key(|(_, share)| share.totals.value_order());
        let by_share = shares
            .into_iter()
            .map(|((_, share_id), share)| {
                let t = share.totals.tokens;
                UsageShareRow {
                    share_id,
                    share_name: share.name,
                    subdomain: share.subdomain,
                    input_tokens: t.input,
                    output_tokens: t.output,
                    cache_read_tokens: t.cache_read,
                    cache_creation_tokens: t.cache_write,
                    total_tokens: t.total(),
                    value: share.totals.value(),
                    models: models(share.models),
                }
            })
            .collect();
        let t = self.totals.tokens;
        AccountUsageResponse {
            wait: self.conversations.wait,
            cache_miss: self
                .conversations
                .total_misses
                .as_ref()
                .map(misses::Misses::summary),
            period: window.period.clone(),
            bucket_granularity: window.bucket_granularity.clone(),
            days: window.days,
            input_tokens: t.input,
            output_tokens: t.output,
            cache_read_tokens: t.cache_read,
            cache_creation_tokens: t.cache_write,
            total_tokens: t.total(),
            value: self.totals.value(),
            amounts: self.totals.amounts(),
            empty_requests: self.empty,
            unpriced_models,
            models: models(self.models),
            daily,
            by_share,
            token_market: self.market.map(|m| TokenMarketUsage {
                total_tokens: m.tokens.total(),
                value: m.value(),
                paid_usd_micros: (self.paid * 10_000
                    / i128::from(crate::market_common::MONEY_UNITS_PER_MINOR))
                .to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{insert_installation, insert_share, test_share_request_log_entry};
    use crate::store::upsert_share_request_log_tx;

    #[test]
    fn normalize_period_maps_aliases_to_canonical() {
        let p24 = normalize_account_usage_period("24h").unwrap();
        assert_eq!(p24.period, "24h");
        assert_eq!(p24.bucket_granularity, "hour");

        let p7 = normalize_account_usage_period("1w").unwrap();
        assert_eq!(p7.period, "7d");
        assert_eq!(p7.bucket_granularity, "day");
        assert_eq!(p7.days, 7);
        assert_eq!(p7.bucket_keys.len(), 7);

        let p30 = normalize_account_usage_period("30d").unwrap();
        assert_eq!(p30.period, "30d");
        assert_eq!(p30.days, 30);

        assert!(normalize_account_usage_period("year").is_err());
    }

    #[tokio::test]
    async fn provider_distinguishes_idle_shares_with_the_same_owner_name() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        insert_installation(&store, "inst-usage").await;
        for (id, subdomain) in [("a", "small--node"), ("b", "large--node"), ("c", "")] {
            insert_share(&store, "inst-usage", id, subdomain, "active").await;
        }
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET share_name = owner_email WHERE installation_id = 'inst-usage'",
                [],
            )
            .unwrap();

        let usage = store
            .usage_provider("owner@example.com", "7d")
            .await
            .unwrap();
        let shares = &usage.installations[0].shares;
        assert_eq!(shares.len(), 3);
        assert!(
            shares
                .iter()
                .all(|share| share.share_name == "owner@example.com")
        );
        let json = serde_json::to_value(shares).unwrap();
        assert_eq!(json[0]["subdomain"], "small--node");
        assert_eq!(json[1]["subdomain"], "large--node");
        assert!(json[2].get("subdomain").is_none());
    }

    #[tokio::test]
    async fn provider_labels_callers_and_omits_zero_token_details() {
        let mut store = AppStore::new_in_memory_for_tests().unwrap();
        store.market_email = std::sync::Arc::new(" Relay@Example.com ".into());
        insert_installation(&store, "inst-usage").await;
        insert_share(&store, "inst-usage", "share-a", "small--node", "active").await;
        {
            let conn = store.conn.lock().await;
            let now = Utc::now().timestamp();
            for (id, email, tokens) in [
                ("market", "relay@example.com", 30),
                ("owner", " Owner@EXAMPLE.com ", 20),
                ("buyer", "token@buyer.example", 10),
                ("failed", "failed@example.com", 0),
            ] {
                let mut log = test_share_request_log_entry(id, "share-a", now);
                log.user_email = Some(email.into());
                log.input_tokens = tokens;
                log.output_tokens = 0;
                if tokens == 0 {
                    log.status_code = 400;
                    log.model.clear();
                    log.actual_model.clear();
                }
                upsert_share_request_log_tx(&conn, "inst-usage", log).unwrap();
            }
        }

        let usage = store
            .usage_provider(" OWNER@example.com ", "7d")
            .await
            .unwrap();
        assert_eq!(usage.total_tokens, 60);
        assert_eq!(usage.installations[0].total_tokens, 60);
        let share = &usage.installations[0].shares[0];
        assert_eq!(share.total_tokens, 60);
        assert_eq!(share.models.len(), 1);
        assert_eq!(share.models[0].model, "gpt-5");
        assert_eq!(share.models[0].total_tokens, 60);
        assert_eq!(share.callers.len(), 3);
        let callers = serde_json::to_value(&share.callers).unwrap();
        assert_eq!(callers[0]["email"], "relay@example.com");
        assert_eq!(callers[0]["kind"], "tokenMarket");
        assert_eq!(callers[1]["email"], "owner@example.com");
        assert_eq!(callers[1]["kind"], "owner");
        assert_eq!(callers[2]["email"], "token@buyer.example");
        assert!(callers[2].get("kind").is_none());
    }

    #[tokio::test]
    async fn usage_card_is_public_by_default_and_can_be_disabled() {
        let store = AppStore::new_in_memory_for_tests().expect("test store");
        let settings = store
            .get_usage_card_settings("Owner@Example.com")
            .await
            .expect("default usage card settings");

        assert_eq!(settings.email, "owner@example.com");
        assert!(settings.public_stats_enabled);
        assert_eq!(
            Uuid::parse_str(&settings.user_id).unwrap().to_string(),
            settings.user_id
        );

        let (public_email, _) = store
            .usage_consumer_by_user_id(&settings.user_id, "24h")
            .await
            .expect("public usage lookup")
            .expect("usage card should be public by default");
        assert_eq!(public_email, settings.email);
        assert!(
            store
                .usage_consumer_by_user_id("not-a-uuid", "24h")
                .await
                .expect("invalid public usage lookup")
                .is_none()
        );

        let updated = store
            .update_usage_card_settings(
                &settings.email,
                UpdateUsageCardSettingsRequest {
                    public_stats_enabled: false,
                },
            )
            .await
            .expect("disable public usage card");
        assert!(!updated.public_stats_enabled);
        assert!(
            store
                .usage_consumer_by_user_id(&settings.user_id, "24h")
                .await
                .expect("private usage lookup")
                .is_none()
        );
    }

    #[test]
    fn empty_daily_fills_all_buckets() {
        let keys = vec!["2026-07-01".into(), "2026-07-02".into()];
        let daily = empty_daily(&keys);
        assert_eq!(daily.len(), 2);
        assert_eq!(daily[0].total_tokens, 0);
    }

    #[tokio::test]
    async fn active_network_requires_activation_and_fresh_heartbeat() {
        let store = AppStore::new_in_memory_for_tests().expect("test store");
        let now = Utc::now();
        let now_text = now.to_rfc3339();
        let stale_heartbeat = (now - Duration::minutes(16)).to_rfc3339();
        let expires_at = (now + Duration::hours(1)).to_rfc3339();
        let conn = store.conn.lock().await;

        for (installation_id, activated_at, heartbeat_at) in [
            ("inst-online", Some(now_text.as_str()), now_text.as_str()),
            (
                "inst-stale",
                Some(now_text.as_str()),
                stale_heartbeat.as_str(),
            ),
            ("inst-unactivated", None, now_text.as_str()),
        ] {
            conn.execute(
                "INSERT INTO installations (
                    id, public_key, platform, app_version, owner_email, owner_verified_at,
                    created_at, last_seen_at, client_activated_at, control_secret_b64
                 ) VALUES (?1, ?2, 'linux', '1.0.0', 'owner@example.com', ?3, ?3, ?3, ?4, ?5)",
                params![
                    installation_id,
                    format!("key-{installation_id}"),
                    now_text,
                    activated_at,
                    format!("secret-{installation_id}"),
                ],
            )
            .expect("insert usage installation");
            conn.execute(
                "INSERT INTO installation_notification_state (
                    installation_id, monitoring_enabled, presence_state, last_heartbeat_at,
                    created_at, updated_at
                 ) VALUES (?1, 1, 'online', ?2, ?3, ?3)",
                params![installation_id, heartbeat_at, now_text],
            )
            .expect("insert usage heartbeat");
            conn.execute(
                "INSERT INTO shares (
                    share_id, capacity_pool_id, installation_id, share_name,
                    app_type, token_limit,
                    tokens_used, requests_count, share_status, created_at, expires_at, updated_at
                 ) VALUES (?1, ?1, ?2, ?1, 'proxy', 1000, 0, 0,
                           'active', ?3, ?4, ?3)",
                params![
                    format!("share-{installation_id}"),
                    installation_id,
                    now_text,
                    expires_at,
                ],
            )
            .expect("insert usage share");
        }

        let (active_shares, active_clients) =
            count_active_network(&conn).expect("count active network");

        assert_eq!(active_shares, 2);
        assert_eq!(active_clients, 1);
    }
}
