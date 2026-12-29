//! The public part of one seller's catalog, independent of who is looking.
use super::*;
use crate::market_providers::public_share_name;
use crate::provider_presentation::PublicProviderIdentity;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailySupply {
    pub id: String,
    pub share_name: String,
    pub provider_identity: Option<PublicProviderIdentity>,
    pub available_daily_usd: i64,
    pub total_daily_usd: i64,
    pub min_daily_usd: i64,
    pub rate_milli: i64,
    pub whole: bool,
    pub available: bool,
}

pub(crate) fn for_seller(c: &Connection, seller: &str, ts: i64) -> Result<Vec<DailySupply>> {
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
    offers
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
            Ok(DailySupply {
                share_name: public_share_name(&o.id, name.as_deref().unwrap_or_default()),
                provider_identity: share.map(|s| s.identity),
                available_daily_usd: left,
                total_daily_usd: o.total,
                min_daily_usd: o.least(&policy),
                rate_milli: o.rate,
                whole: o.whole,
                available,
                id: o.id,
            })
        })
        .collect()
}
