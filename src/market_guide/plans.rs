//! Public estimates by subscription tier. Never pass through an account label.
use super::{DAILY_TIERS, ShareGuide, TokenGuide, comparable, smallest_order};
use crate::{
    db::{Connection, params},
    error::AppError,
    provider_presentation, share_daily, subscription_usage,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(crate) const LIMIT: usize = 8;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan {
    provider: String,
    plan: String,
    label: String,
    daily_usd: i64,
    share_rate_milli: Option<i64>,
    token_rate_ppm: Option<i64>,
}

impl Plan {
    pub(crate) fn from_peer(value: &Value) -> Option<Self> {
        let p = Self::deserialize(value).ok()?;
        let valid = |s: &str| {
            !s.trim().is_empty()
                && s.len() <= 48
                && !s.contains('@')
                && !s.contains(char::is_control)
        };
        (valid(&p.provider)
            && valid(&p.plan)
            && valid(&p.label)
            && (1..=5000).contains(&p.daily_usd)
            && p.share_rate_milli.is_none_or(|v| (1..=1000).contains(&v))
            && p.token_rate_ppm
                .is_none_or(|v| (1..=100_000_000).contains(&v)))
        .then_some(p)
    }
}

// One catalog includes all offers. A refusal for $30 can still leave a
// different amount available, so count each offer once at its smallest order.
pub(super) fn share_rates(catalog: &Value) -> BTreeMap<String, i64> {
    let mut rates = BTreeMap::<String, Vec<f64>>::new();
    for item in catalog["items"].as_array().into_iter().flatten() {
        if item["whole"] != true
            && comparable(item)
            && let Some(rate) = item["rateMilli"].as_i64().filter(|&v| v > 0)
            && smallest_order(item).is_some()
        {
            let family = crate::market_alerts::worker::share_item_family(item);
            rates.entry(family.into()).or_default().push(rate as f64);
        }
    }
    rates
        .into_iter()
        .filter_map(|(family, mut values)| {
            Some((
                family,
                crate::share_market::median(&mut values)?.round() as i64,
            ))
        })
        .collect()
}

pub(super) fn read(
    c: &Connection,
    ts: i64,
    share: Option<&ShareGuide>,
    token: Option<&TokenGuide>,
) -> Result<Vec<Plan>, AppError> {
    let mut stmt = c.prepare(
        "SELECT d.window_days,d.used_milli,d.metered_picos,s.app_type,s.bindings_json,
                s.app_runtimes_json,s.app_providers_json,s.market_source_json
         FROM share_daily_capacity d JOIN shares s USING(share_id)
         WHERE d.observed_ms>?1 AND d.observed_ms<=?2 AND d.used_milli>=50",
    )?;
    let rows = stmt.query_map(params![ts - 2 * share_daily::WEEK_MS, ts], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
        ))
    })?;
    let mut best = BTreeMap::new();
    for row in rows {
        let (days, used, metered, app, bindings, runtimes, providers, source) = row?;
        let Some(daily) =
            share_daily::usage::daily_usd(days, used, &metered).filter(|v| *v >= DAILY_TIERS[0])
        else {
            continue;
        };
        let (Ok(mut bindings), Ok(runtimes), Ok(providers), Ok(source)) = (
            serde_json::from_str::<BTreeMap<String, String>>(bindings.as_deref().unwrap_or("{}")),
            serde_json::from_str(runtimes.as_deref().unwrap_or("{}")),
            serde_json::from_str(providers.as_deref().unwrap_or("{}")),
            source.as_deref().map(serde_json::from_str).transpose(),
        ) else {
            continue;
        };
        // As in daily::share_tx, capacity belongs to the primary App's binding.
        bindings.retain(|key, _| key == &app);
        if provider_presentation::is_custom(&bindings, &providers, source.as_ref()) {
            continue;
        }
        // accounts checks is_subscription and resolves the bound plan via of_account.
        let Some(account) = subscription_usage::accounts(&bindings, &runtimes, &providers)
            .pop()
            .filter(|a| a.consistent)
        else {
            continue;
        };
        let Some(tier) = account.plan.filter(|p| p.recognized) else {
            continue;
        };
        // Other providers can return the Client's free text even for recognized tiers.
        let family = match account.provider_type.as_str() {
            "claude_oauth" => "anthropic",
            "codex_oauth" => "openai",
            "grok_oauth" => "xai",
            _ => continue,
        };
        let key = (account.provider_type, tier.key);
        let plan = best.entry(key.clone()).or_insert_with(|| Plan {
            provider: key.0,
            plan: key.1,
            label: tier.label,
            daily_usd: 0,
            share_rate_milli: share.and_then(|s| s.rates.get(family).copied()),
            token_rate_ppm: token.and_then(|t| t.families.get(family).copied()),
        });
        // Calls outside this Client increase utilization without adding metered dollars.
        plan.daily_usd = plan.daily_usd.max(daily / 10 * 10);
    }
    let mut plans: Vec<_> = best.into_values().collect();
    plans.sort_by_key(|p| std::cmp::Reverse(p.daily_usd));
    plans.truncate(LIMIT);
    Ok(plans)
}
