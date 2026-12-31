//! The public part of one seller's catalog, independent of who is looking.
use super::*;
use crate::market_providers::public_share_name;
use crate::provider_presentation::PublicProviderIdentity;
use crate::token_market::usage_check::Burns;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailySupply {
    pub id: String,
    pub share_name: String,
    pub provider_identity: Option<PublicProviderIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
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
    let policy = policy(c)?;
    if !policy.sales_enabled {
        return Ok(Vec::new());
    }
    let offers = rows(
        c,
        &format!(
            "SELECT (SELECT subdomain FROM shares s WHERE s.share_id=o.share_id), {OFFER}
         FROM share_daily_offers o WHERE provider_user_id=?1 AND status='active'
         ORDER BY rate_milli,created_ms,id"
        ),
        params![seller],
        |r| Ok((r.get::<_, Option<String>>(0)?, offer_at(r, 1)?)),
    )?;
    let burns = Burns::read(c, "share")?;
    let mut items = offers
        .into_iter()
        .map(|(name, o)| {
            let left = (o.total - sold(c, &o.share)?).max(0);
            let full = buyers(c, &o.share)? >= policy.max_buyers;
            // Taking all remaining quota never leaves an unsellable remainder.
            let (available, share) = match offers::ready(c, &o, ts) {
                Ok(share) => (
                    views::refusal(&o, &policy, left, full, left).is_none(),
                    Some(share),
                ),
                Err(AppError::Coded { .. }) => {
                    (false, crate::share_market::daily::share_tx(c, &o.share)?)
                }
                Err(error) => return Err(error),
            };
            // Only detail shows the shop's live week. Rank refresh needs inventory alone.
            let uptime_milli = if detail {
                outage::uptime(c, &o.share, o.created, ts)?
            } else {
                None
            };
            Ok(DailySupply {
                share_name: public_share_name(&o.id, name.as_deref().unwrap_or_default()),
                provider_identity: share.as_ref().map(|s| s.identity()),
                source: share.as_ref().and_then(source::view),
                available_daily_usd: left,
                total_daily_usd: o.total,
                min_daily_usd: o.least(&policy),
                rate_milli: o.rate,
                burn_milli: burns.get(&o.seller, &o.share, ""),
                whole: o.whole,
                available,
                uptime_milli,
                steady: uptime_milli.is_none_or(|value| value >= views::STEADY),
                id: o.id,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    items.sort_by_key(|item| views::real_rate(item.rate_milli, item.burn_milli));
    Ok(items)
}
