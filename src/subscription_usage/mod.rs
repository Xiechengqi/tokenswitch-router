//! How much of a subscription a Share has used, in USD at list prices, over
//! the last 7 and 30 days, against what the Router Owner says it is worth.
//!
//! Display only, for the Share's owner and the Router's admins. The provider's
//! own limit works on its own clock and counts use outside this Router, so
//! going past 100% is ordinary. See `docs/share/subscription-usage.md`.
use crate::{
    ServerState,
    db::{Connection, OptionalExtension, TransactionBehavior, params},
    error::AppError,
    models::{ShareAppProviders, ShareAppRuntimes, ShareUpstreamQuota},
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, RwLock},
};

mod budgets;
mod hours;
mod plans;
#[cfg(test)]
mod tests;

use budgets::{Budget, Budgets};
pub(crate) use hours::{Worker, hour_of, price_for};

type Result<T> = std::result::Result<T, AppError>;

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
/// The longest one comes last.
const WINDOWS: [i64; 2] = [7, 30];
/// Complete UTC days kept one by one, for what an account leaves unused.
pub(crate) const DAYS_KEPT: i64 = 7;
/// A provider's percentage is only a fair yardstick while it is recent.
const MEASURED_FOR_MS: i64 = 3 * DAY * 1000;

#[derive(Debug, Clone, Default)]
struct Spend {
    micros: i128,
    /// Something was used that has no price: the amount is a lower bound.
    partial: bool,
    unpriced: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ShareSpend {
    as_of: i64,
    providers: BTreeMap<String, [Spend; 2]>,
    /// The same requests by UTC day, whatever Provider served them. Only the
    /// last [`DAYS_KEPT`] days and today.
    days: BTreeMap<i64, Spend>,
}

/// The latest figures, kept in memory: a dashboard load only looks them up.
#[derive(Default)]
pub(crate) struct Book(RwLock<Published>);

#[derive(Default)]
struct Published {
    /// False until the first run is through. Half a backfill looks like a
    /// quiet month, so nothing is shown before that.
    ready: bool,
    since: i64,
    budgets: Arc<Budgets>,
    shares: Arc<HashMap<String, Arc<ShareSpend>>>,
}

impl Book {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, Published> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Published> {
        self.0.write().unwrap_or_else(|e| e.into_inner())
    }

    fn shares(&self) -> Arc<HashMap<String, Arc<ShareSpend>>> {
        self.read().shares.clone()
    }

    fn publish(&self, shares: HashMap<String, Arc<ShareSpend>>, budgets: Budgets, since: i64) {
        *self.write() = Published {
            ready: true,
            since,
            budgets: Arc::new(budgets),
            shares: Arc::new(shares),
        };
    }

    /// The first UTC day whose requests were all counted, once the first run
    /// is through.
    pub(crate) fn first_full_day(&self) -> Option<i64> {
        let book = self.read();
        book.ready.then(|| (book.since + DAY - 1).div_euclid(DAY))
    }

    /// `days` holds Share, UTC day, micros and whether some use has no price.
    #[cfg(test)]
    pub(crate) fn counted(first_full_day: i64, days: &[(&str, i64, i128, bool)]) -> Self {
        let mut shares = HashMap::<String, ShareSpend>::new();
        for &(share, day, micros, partial) in days {
            let spend = shares.entry(share.into()).or_default().days.entry(day);
            *spend.or_default() = Spend {
                micros,
                partial,
                ..Default::default()
            };
        }
        let book = Self::default();
        let shares = shares.into_iter().map(|(id, s)| (id, Arc::new(s)));
        book.publish(shares.collect(), Budgets::default(), first_full_day * DAY);
        book
    }

    /// List-price micros one Share used on a recent UTC day, and whether
    /// something without a price comes on top.
    pub(crate) fn on_day(&self, share_id: &str, day: i64) -> (i128, bool) {
        self.read()
            .shares
            .get(share_id)
            .and_then(|share| share.days.get(&day))
            .map_or((0, false), |spend| (spend.micros, spend.partial))
    }

    /// Only the dashboard includes forecasts alongside subscription usage.
    pub(crate) fn for_dashboard(
        &self,
        share_id: &str,
        created_at: &str,
        bindings: &BTreeMap<String, String>,
        runtimes: &ShareAppRuntimes,
        providers: &ShareAppProviders,
        source: Option<&Value>,
    ) -> (Vec<SubscriptionUsage>, Vec<AccountForecast>) {
        let accounts = accounts(bindings, runtimes, providers);
        let mut forecasts = Vec::new();
        if !crate::provider_presentation::is_custom(bindings, providers, source) {
            let ts = Utc::now().timestamp_millis();
            for account in &accounts {
                if let Some(limit) = account.forecast(ts) {
                    forecasts.push(AccountForecast {
                        apps: account.apps.clone(),
                        limit,
                    });
                }
            }
        }
        (self.usage(share_id, created_at, accounts), forecasts)
    }

    /// The subscriptions behind one Share. The caller decides who may see it.
    pub(crate) fn of_share(
        &self,
        share_id: &str,
        created_at: &str,
        bindings: &BTreeMap<String, String>,
        runtimes: &ShareAppRuntimes,
        providers: &ShareAppProviders,
    ) -> Vec<SubscriptionUsage> {
        self.usage(
            share_id,
            created_at,
            accounts(bindings, runtimes, providers),
        )
    }

    fn usage(
        &self,
        share_id: &str,
        created_at: &str,
        accounts: Vec<Account<'_>>,
    ) -> Vec<SubscriptionUsage> {
        let book = self.read();
        if !book.ready {
            return Vec::new();
        }
        let created =
            chrono::DateTime::parse_from_rfc3339(created_at).map_or(i64::MIN, |at| at.timestamp());
        let spend = book.shares.get(share_id);
        // An idle Share must not make every dashboard answer look new.
        let now = spend.map_or_else(|| hours::hour_of(Utc::now().timestamp()), |s| s.as_of);
        accounts
            .into_iter()
            .map(|account| {
                let budget = account.plan.as_ref().and_then(|plan| {
                    book.budgets
                        .get(&(account.provider_type.clone(), plan.key.clone()))
                });
                let mut unpriced = BTreeSet::new();
                let windows = std::array::from_fn(|i| {
                    let mut total = Spend::default();
                    for id in &account.provider_ids {
                        if let Some(s) = spend.and_then(|s| s.providers.get(id)) {
                            total.micros = total.micros.saturating_add(s[i].micros);
                            total.partial |= s[i].partial;
                            unpriced.extend(s[i].unpriced.iter().cloned());
                        }
                    }
                    // A Share younger than the counting has no gap to report,
                    // and less than a day out of thirty is not worth a word.
                    let gap = book.since - DAY > now - WINDOWS[i] * DAY && created < book.since;
                    Window {
                        days: WINDOWS[i],
                        used_micros: i64::try_from(total.micros).unwrap_or(i64::MAX),
                        budget_micros: budget.map(|b| b.over(WINDOWS[i])),
                        partial: total.partial,
                        since: gap.then_some(book.since),
                    }
                });
                SubscriptionUsage {
                    apps: account.apps,
                    provider_type: account.provider_type,
                    plan_label: account.plan.map(|p| p.label),
                    cycle_days: budget.map(|b| b.cycle_days),
                    cycle_micros: budget.map(|b| b.usd_micros),
                    windows,
                    unpriced_models: unpriced.into_iter().take(5).collect(),
                    as_of: now,
                }
            })
            .collect()
    }

    /// The same from the columns of a `shares` row.
    pub(crate) fn of_stored_share(
        &self,
        share_id: &str,
        bindings: &str,
        runtimes: Option<&str>,
        providers: Option<&str>,
    ) -> Vec<SubscriptionUsage> {
        let runtimes = runtimes.and_then(|v| serde_json::from_str(v).ok());
        let providers = providers.and_then(|v| serde_json::from_str(v).ok());
        self.of_share(
            share_id,
            "",
            &serde_json::from_str(bindings).unwrap_or_default(),
            &runtimes.unwrap_or_default(),
            &providers.unwrap_or_default(),
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountForecast {
    apps: Vec<String>,
    #[serde(flatten)]
    limit: crate::share_daily::Forecast,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionUsage {
    pub apps: Vec<String>,
    pub provider_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_micros: Option<i64>,
    pub windows: [Window; 2],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unpriced_models: Vec<String>,
    pub as_of: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub days: i64,
    pub used_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_micros: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Set when request logs from before this moment were already gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

pub(crate) struct Account<'a> {
    pub name: String,
    pub apps: Vec<String>,
    pub provider_type: String,
    pub plan: Option<plans::Plan>,
    provider_ids: BTreeSet<String>,
    pub consistent: bool,
    pub quota: Option<&'a ShareUpstreamQuota>,
    /// Other Apps sampled at the same time. Only personal limit notices
    /// need to check for conflicting readings at the latest timestamp.
    pub simultaneous: Vec<&'a ShareUpstreamQuota>,
}

impl Account<'_> {
    pub(crate) fn forecast(&self, ts: i64) -> Option<crate::share_daily::Forecast> {
        if !self.consistent || self.provider_type.starts_with("codebuddy") {
            return None;
        }
        crate::share_daily::forecast(self.quota?, ts)
    }
}

/// One entry per upstream account. Two Apps often share one account through
/// two Providers; their use counts against the same subscription.
pub(crate) fn accounts<'a>(
    bindings: &BTreeMap<String, String>,
    runtimes: &'a ShareAppRuntimes,
    providers: &'a ShareAppProviders,
) -> Vec<Account<'a>> {
    let mut found: Vec<Account> = Vec::new();
    for (app, runtime, list) in [
        ("claude", runtimes.claude.as_ref(), &providers.claude),
        ("codex", runtimes.codex.as_ref(), &providers.codex),
        ("gemini", runtimes.gemini.as_ref(), &providers.gemini),
    ] {
        let Some(id) = bindings.get(app).filter(|id| !id.trim().is_empty()) else {
            continue;
        };
        let provider = list.iter().find(|p| &p.id == id);
        let provider_type = [
            provider.and_then(|p| p.provider_type.as_deref()),
            runtime.and_then(|r| r.provider_type.as_deref()),
        ]
        .into_iter()
        .flatten()
        .map(plans::provider_type)
        .find(|t| !t.is_empty())
        .unwrap_or_default();
        if !plans::is_subscription(&provider_type) {
            continue;
        }
        let name = [
            provider.and_then(|p| p.account_email.as_deref()),
            runtime.and_then(|r| r.account_email.as_deref()),
            provider.and_then(|p| p.account_label.as_deref()),
            runtime.and_then(|r| r.account_label.as_deref()),
        ]
        .into_iter()
        .flatten()
        .map(|v| v.trim().to_lowercase())
        .find(|v| !v.is_empty() && v != "-")
        .unwrap_or_else(|| id.clone());
        let plan = plans::of_account(&provider_type, runtime, provider);
        // While a rebind is syncing, keep the usage grouping but never
        // assign a runtime's reading to a different account.
        let consistent = (provider.is_some() || list.is_empty())
            && runtime
                .and_then(|r| r.account_email.as_deref())
                .map(str::trim)
                .filter(|v| !v.is_empty() && *v != "-")
                .is_none_or(|v| v.to_lowercase() == name);
        let quota = [
            provider.and_then(|p| p.quota.as_ref()),
            runtime.and_then(|r| r.quota.as_ref()),
        ]
        .into_iter()
        .flatten()
        .max_by_key(|q| q.queried_at);
        if let Some(same) = found
            .iter_mut()
            .find(|a| a.name == name && a.provider_type == provider_type)
        {
            same.apps.push(app.into());
            same.provider_ids.insert(id.clone());
            same.plan = same.plan.take().or(plan);
            same.consistent &= consistent;
            if quota.and_then(|q| q.queried_at) > same.quota.and_then(|q| q.queried_at) {
                same.quota = quota;
                same.simultaneous.clear();
            } else if let Some(q) = quota
                && q.queried_at.is_some()
                && q.queried_at == same.quota.and_then(|q| q.queried_at)
            {
                same.simultaneous.push(q);
            }
        } else {
            found.push(Account {
                name,
                apps: vec![app.into()],
                provider_type,
                plan,
                provider_ids: BTreeSet::from([id.clone()]),
                consistent,
                quota,
                simultaneous: Vec::new(),
            });
        }
    }
    found
}

pub(crate) fn router() -> Router<ServerState> {
    Router::new().route("/v1/admin/subscription-budgets", get(list).put(save))
}

async fn list(State(state): State<ServerState>, headers: HeaderMap) -> Result<Json<Value>> {
    crate::api::require_admin_session(&state, &headers).await?;
    let can_edit = crate::api::require_owner_session(&state, &headers)
        .await
        .is_ok();
    let c = state.store.conn.lock().await;
    Ok(Json(json!({
        "canEdit": can_edit,
        "tiers": tiers(&c, Utc::now().timestamp_millis())?,
    })))
}

async fn save(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(edit): Json<budgets::Edit>,
) -> Result<Json<Value>> {
    let session = crate::api::require_owner_session(&state, &headers).await?;
    let ts = Utc::now().timestamp_millis();
    let c = state.store.conn.lock().await;
    budgets::save(&c, &session.email, &edit, ts)?;
    // Cards follow at once instead of waiting for the next worker run.
    state.store.subscription_usage.write().budgets = Arc::new(budgets::all(&c)?);
    state.dashboard_cache.invalidate();
    Ok(Json(json!({"canEdit": true, "tiers": tiers(&c, ts)?})))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Tier {
    provider_type: String,
    plan_key: String,
    plan_label: String,
    /// False for a tier the Router has no name for yet.
    recognized: bool,
    /// Shares on this tier right now.
    shares: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget: Option<Budget>,
    /// Micros a day one such account can serve, going by the provider's own
    /// percentage. One entry per Share that reported it, smallest first.
    #[serde(rename = "measuredDailyMicros")]
    measured: Vec<i64>,
}

/// Every tier with a budget, every tier a Share is on, and the usual ones.
fn tiers(c: &Connection, now_ms: i64) -> Result<Vec<Tier>> {
    let measured: HashMap<String, i64> = {
        let mut q = c.prepare(
            "SELECT share_id,window_days,used_milli,metered_picos FROM share_daily_capacity WHERE observed_ms>?1",
        )?;
        let rows = q.query_map(params![now_ms - MEASURED_FOR_MS], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.collect::<crate::db::Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|(share, days, used, picos)| {
                let picos: i128 = picos.parse().ok()?;
                let daily = picos.checked_mul(1000)? / i128::from(used * days) / 1_000_000;
                Some((share, i64::try_from(daily).ok().filter(|v| *v > 0)?))
            })
            .collect()
    };
    let mut found = BTreeMap::<(String, String), Tier>::new();
    let mut add = |provider: &str, plan: plans::Plan, share: Option<Option<i64>>| {
        let tier = found
            .entry((provider.to_string(), plan.key.clone()))
            .or_insert_with(|| Tier {
                provider_type: provider.into(),
                plan_key: plan.key,
                plan_label: plan.label,
                recognized: plan.recognized,
                shares: 0,
                budget: None,
                measured: Vec::new(),
            });
        if let Some(daily) = share {
            tier.shares += 1;
            tier.measured.extend(daily);
        }
    };
    for (_, share) in crate::store::matching_shares(c, None, None)? {
        let accounts = accounts(&share.bindings, &share.app_runtimes, &share.app_providers);
        // The figure covers the whole Share; with two accounts it fits neither.
        let daily = measured
            .get(&share.share_id)
            .copied()
            .filter(|_| accounts.len() == 1);
        for account in accounts {
            if let Some(plan) = account.plan {
                add(&account.provider_type, plan, Some(daily));
            }
        }
    }
    for (provider, key) in plans::WELL_KNOWN {
        if let Some(plan) = plans::parse(provider, key) {
            add(provider, plan, None);
        }
    }
    let budgets = budgets::all(c)?;
    for ((provider, key), budget) in &budgets {
        if let Some(mut plan) = plans::parse(provider, key) {
            plan.label = budget.plan_label.clone();
            add(provider, plan, None);
        }
    }
    Ok(found
        .into_iter()
        .map(|(key, mut tier)| {
            tier.budget = budgets.get(&key).cloned();
            tier.measured.sort_unstable();
            tier
        })
        .collect())
}
