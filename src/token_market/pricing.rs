use super::*;
use crate::{
    model_price_catalog::PricingCatalog,
    model_pricing::{ContextTier, ServiceTier},
    share_value_pricing::{
        CacheWritePolicy, ContextInputBasis, ExecutionModelPrice, ExecutionRates, ValueTokens,
    },
};

// (pico USD * ppm * 8_640_000) / 10^18, reduced so carries fit SQLite i64.
const DENOMINATOR: i128 = 3_125_000_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Terms {
    pub price_key: String,
    pub price_revision: String,
    pub coefficient_ppm: i64,
    pub commission_bps: i64,
    pub commission_version: i64,
    pub product_revision: i64,
    pub tier: String,
    pub price: ExecutionModelPrice,
}

// Compare the standard output rate without rounding the ppm product.
pub(super) fn output_cost(price: &ExecutionModelPrice, ppm: i64) -> i128 {
    let output = price
        .rates
        .get("standard/base")
        .and_then(|r| r.output.as_deref()?.parse().ok())
        .unwrap_or(i64::MAX);
    i128::from(output) * i128::from(ppm)
}
pub(super) fn invalid() -> AppError {
    AppError::coded_bad_request(
        "market_price_unavailable",
        "Missing a complete tariff for this model or service tier",
        json!({}),
    )
}

/// An explicitly selected product key remains the fallback for synthetic
/// product names. The supplier decision always belongs to the sold model.
pub(super) fn product_price<'a>(
    catalog: &'a PricingCatalog,
    supplier: &str,
    model: &str,
    key: &str,
    at: i64,
) -> Option<&'a crate::model_pricing::ModelPrice> {
    let at = at / 1000;
    catalog.supplier_override(supplier, model, at).or_else(|| {
        let name = model.trim().to_ascii_lowercase();
        if key == name || catalog.canonical(&name) == Some(key) {
            catalog.lookup(&name, at).map(|(_, p)| p)
        } else {
            catalog.price_at(key, at)
        }
    })
}
pub(super) fn freeze_model(
    catalog: &PricingCatalog,
    model: &crate::model_pricing::ModelPrice,
    tier: ServiceTier,
    coefficient_ppm: i64,
    product_revision: i64,
    commission: &crate::market_commission::Terms,
) -> Result<Terms> {
    let price = tariff_model(model, tier)?;
    let key = &model.price_key;
    Ok(Terms {
        price_key: key.into(),
        price_revision: catalog.revision().into(),
        coefficient_ppm,
        commission_bps: commission.rate_bps,
        commission_version: commission.policy_version,
        product_revision,
        tier: tier.as_str().into(),
        price,
    })
}

#[cfg(test)]
pub(super) fn freeze(
    catalog: &PricingCatalog,
    key: &str,
    tier: &str,
    at: i64,
    coefficient_ppm: i64,
    product_revision: i64,
    commission: &crate::market_commission::Terms,
) -> Result<Terms> {
    freeze_model(
        catalog,
        catalog.price_at(key, at / 1000).ok_or_else(invalid)?,
        ServiceTier::parse(tier).ok_or_else(invalid)?,
        coefficient_ppm,
        product_revision,
        commission,
    )
}
#[cfg(test)]
pub(super) fn tariff(
    catalog: &PricingCatalog,
    key: &str,
    tier: ServiceTier,
    at: i64,
) -> Result<ExecutionModelPrice> {
    let model = catalog.price_at(key, at / 1000).ok_or_else(invalid)?;
    tariff_model(model, tier)
}
pub(super) fn tariff_model(
    model: &crate::model_pricing::ModelPrice,
    tier: ServiceTier,
) -> Result<ExecutionModelPrice> {
    let mut rates = std::collections::BTreeMap::new();
    for ctx in [ContextTier::Base, ContextTier::Long] {
        if ctx == ContextTier::Long && model.long_context_threshold.is_none() {
            continue;
        }
        let r = model.rate_at(tier, ctx).ok_or_else(invalid)?;
        // Responses can read a prompt cache without a request-side opt-in.
        // The catalog also uses zero for a missing field. Do not publish a
        // tariff that can only be priced after seeing the upstream receipt.
        // Manual supplier prices explicitly specify zero. A LiteLLM zero
        // can still mean missing data, including on an anchored row.
        let explicit = crate::model_price_catalog::supplier::manual(&model.price_key);
        if !explicit && r.cache_read_micros_per_1m <= 0 {
            return Err(invalid());
        }
        let positive = |n: i64| (explicit || n > 0).then(|| n.to_string());
        let write = positive(r.cache_write_5m_micros_per_1m);
        let long = r
            .cache_write_1h_micros_per_1m
            .and_then(positive)
            .or_else(|| explicit.then(|| write.clone()).flatten());
        let cache_write_policy = match (write.is_some(), long.is_some()) {
            (true, true) => CacheWritePolicy::Both,
            (true, false) => CacheWritePolicy::FiveMinutesOnly,
            (false, true) => CacheWritePolicy::OneHourOnly,
            (false, false) => CacheWritePolicy::Unavailable,
        };
        rates.insert(
            format!("{}/{}", tier.as_str(), ctx.as_str()),
            ExecutionRates {
                input: positive(r.input_micros_per_1m),
                output: positive(r.output_micros_per_1m),
                cache_read: positive(r.cache_read_micros_per_1m),
                cache_write5m: write,
                cache_write1h: long,
                cache_write_policy,
            },
        );
    }
    let price = ExecutionModelPrice {
        context_input_basis: ContextInputBasis::RawInput,
        long_context_threshold: model.long_context_threshold,
        long_context_inclusive: model.long_context_inclusive,
        rates,
        resources: Default::default(),
    };
    price.validate().map_err(|_| invalid())?;
    Ok(price)
}

impl Terms {
    pub fn units(&self, usage: &ValueTokens, carry: i64) -> Result<(i64, i64)> {
        self.with_search(usage, carry, 0)
    }
    pub fn with_search(&self, usage: &ValueTokens, carry: i64, count: u64) -> Result<(i64, i64)> {
        if !(1..=100_000_000).contains(&self.coefficient_ppm)
            || !(0..DENOMINATOR).contains(&i128::from(carry))
        {
            return Err(invalid());
        }
        let picos = self
            .price
            .price(&self.tier, usage)
            .map_err(|_| invalid())?
            .usage_picos;
        let picos = if count == 0 {
            picos
        } else {
            let searches = crate::share_value_pricing::price_resources(
                &self.price.resources,
                &[("tool.web_search".into(), count.min(5))].into(),
            )
            .map_err(|_| invalid())?;
            picos.checked_add(searches).ok_or_else(invalid)?
        };
        let n = picos
            .checked_mul(i128::from(self.coefficient_ppm))
            .and_then(|x| x.checked_mul(27))
            .and_then(|x| x.checked_add(carry.into()))
            .ok_or_else(invalid)?;
        Ok((
            i64::try_from(n / DENOMINATOR).map_err(|_| invalid())?,
            (n % DENOMINATOR) as i64,
        ))
    }
}
