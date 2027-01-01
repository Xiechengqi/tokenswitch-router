//! Public daily offers, independent of who is looking.
use super::*;
use crate::market_providers::public_share_name;
use crate::provider_presentation::PublicProviderIdentity;
use crate::token_market::usage_check::Burns;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailySupply {
    pub id: String,
    pub share_name: String,
    pub provider_identity: Option<PublicProviderIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    pub models: Vec<String>,
    pub fixed_model: Option<String>,
    pub subscription_level: Option<String>,
    pub monthly_units: String,
    pub available_daily_usd: i64,
    pub total_daily_usd: i64,
    pub min_daily_usd: i64,
    pub rate_milli: i64,
    /// How much faster than counted by the Router the quota is used up.
    pub burn_milli: Option<i64>,
    pub whole: bool,
    pub available: bool,
    pub uptime_milli: Option<i64>,
    pub steady: bool,
}

pub(crate) fn for_seller(
    c: &Connection,
    seller: &str,
    ts: i64,
    detail: bool,
) -> Result<Vec<DailySupply>> {
    let mut items = Vec::new();
    for_sellers(c, "=?1", seller, ts, detail, |_, item| items.push(item))?;
    sort_items(&mut items);
    Ok(items)
}

pub(crate) fn for_providers(
    c: &Connection,
    generation: &str,
    ts: i64,
) -> Result<BTreeMap<String, Vec<DailySupply>>> {
    let providers = rows(
        c,
        "SELECT p.user_id,p.id FROM market_provider_profiles p
         JOIN market_provider_rank_entries e ON e.market_provider_id=p.id
         WHERE e.generation_id=?1 AND p.status IN ('active','paused') AND p.user_id IS NOT NULL",
        params![generation],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?
    .into_iter()
    .collect::<std::collections::HashMap<_, _>>();
    let mut groups = BTreeMap::<String, Vec<DailySupply>>::new();
    let sellers = json!(providers.keys().collect::<Vec<_>>()).to_string();
    for_sellers(
        c,
        "IN (SELECT value FROM json_each(?1))",
        &sellers,
        ts,
        true,
        |seller, item| {
            if let Some(id) = providers.get(seller) {
                groups.entry(id.clone()).or_default().push(item);
            }
        },
    )?;
    for items in groups.values_mut() {
        sort_items(items);
    }
    Ok(groups)
}

fn sort_items(items: &mut [DailySupply]) {
    items.sort_by_key(|item| views::real_rate(item.rate_milli, item.burn_milli));
}

fn for_sellers(
    c: &Connection,
    filter: &str,
    sellers: &str,
    ts: i64,
    detail: bool,
    mut add: impl FnMut(&str, DailySupply),
) -> Result<()> {
    let policy = policy(c)?;
    if !policy.sales_enabled {
        return Ok(());
    }
    let offers = rows(
        c,
        &format!(
            "SELECT {OFFER} FROM share_daily_offers WHERE provider_user_id {filter}
            AND status='active' ORDER BY rate_milli,created_ms,id"
        ),
        params![sellers],
        offer_row,
    )?;
    views::prepare_offers(c, &offers);
    let burns = Burns::read(c, "share")?;
    for o in offers {
        let parts = sold_parts(c, &o.share)?;
        let left = (o.total - parts.iter().sum::<i64>()).max(0);
        let full = parts.len() as i64 >= policy.max_buyers;
        let share = crate::share_market::daily::share_tx(c, &o.share)?;
        let bound = share.as_ref();
        // Taking all remaining quota never leaves an unsellable remainder.
        let available = match offers::check_ready(c, &o, bound, ts) {
            Ok(()) => views::refusal(&o, &policy, left, full, left).is_none(),
            Err(AppError::Coded { .. }) => false,
            Err(error) => return Err(error),
        };
        let min = o.least(&policy);
        // Rank refresh only needs inventory. The first shop choice must leave
        // at least another minimum, or take the entire remaining quota.
        let (models, fixed_model, subscription_level, monthly_units, uptime_milli) = if detail {
            let (models, fixed_model) =
                views::offer_models(bound.and_then(|s| s.capability.as_ref()));
            let amount = if o.whole {
                o.total
            } else if left > min && left - min < min {
                left
            } else {
                min
            };
            (
                models,
                fixed_model,
                bound.and_then(|s| s.level()).map(str::to_owned),
                units(day_fee(amount, o.rate) * PERIOD_DAYS),
                outage::uptime(c, &o.share, o.created, ts)?,
            )
        } else {
            Default::default()
        };
        add(
            &o.seller,
            DailySupply {
                share_name: public_share_name(
                    &o.id,
                    bound.and_then(|s| s.name.as_deref()).unwrap_or_default(),
                ),
                provider_identity: bound.map(|s| s.identity()),
                source: bound.and_then(source::view),
                models,
                fixed_model,
                subscription_level,
                monthly_units,
                available_daily_usd: left,
                total_daily_usd: o.total,
                min_daily_usd: min,
                rate_milli: o.rate,
                burn_milli: burns.get(&o.seller, &o.share, ""),
                whole: o.whole,
                available,
                uptime_milli,
                steady: uptime_milli.is_none_or(|value| value >= views::STEADY),
                id: o.id,
            },
        );
    }
    Ok(())
}
