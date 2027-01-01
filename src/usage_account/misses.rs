//! Compare adjacent requests in reverse time. A candidate only counts once
//! the buyer has seen cache reads on its current Share and model this period.
use super::*;
use crate::models::UsageCacheMiss;
use std::collections::HashSet;

pub(super) type Evidence = HashSet<(String, String)>;

#[derive(Default)]
pub(super) struct Misses {
    count: u64,
    extra: Option<i128>,
    unpriced: bool,
}

impl Misses {
    fn merge(&mut self, other: &Self) {
        self.count += other.count;
        self.unpriced |= other.unpriced;
        if let Some(n) = other.extra {
            *self.extra.get_or_insert(0) += n;
        }
    }

    pub(super) fn summary(&self) -> UsageCacheMiss {
        UsageCacheMiss {
            count: self.count,
            extra_usd_micros: self.extra.map(|n| n.to_string()),
            unpriced: self.unpriced,
        }
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RequestMiss {
    pub extra_usd_micros: Option<String>,
    pub gap_seconds: u64,
    pub changed_share: bool,
}

#[derive(Default)]
pub(super) struct ModelMisses {
    // Only C is kept until the next older request P is known.
    pending: Option<(Request, Option<Amounts>)>,
    by_share: HashMap<String, Misses>,
}

impl ModelMisses {
    pub(super) fn observe(
        &mut self,
        p: Request,
        price: Option<Amounts>,
        prices: &Prices,
        now: i64,
        rows: &mut Option<detail::Rows>,
    ) {
        self.by_share.entry(p.share.clone()).or_default();
        if let Some((c, full)) = self.pending.take() {
            let miss = missed(&p, &c).map(|(tokens, gap_seconds)| {
                let extra = full.and_then(|amounts| {
                    extra_cost(
                        &c,
                        prices.price(&c, now)?,
                        amounts.into_iter().sum(),
                        tokens,
                    )
                });
                self.by_share.get_mut(&c.share).unwrap().merge(&Misses {
                    count: 1,
                    extra,
                    unpriced: extra.is_none(),
                });
                RequestMiss {
                    extra_usd_micros: extra.map(|n| n.to_string()),
                    gap_seconds,
                    changed_share: c.share != p.share,
                }
            });
            if let Some(rows) = rows {
                rows.add(c, full, miss);
            }
        }
        self.pending = Some((p, price));
    }

    pub(super) fn resolve(
        self,
        model: String,
        evidence: &Evidence,
        group: &mut Option<Misses>,
        all: &mut Option<Misses>,
        rows: &mut Option<detail::Rows>,
    ) {
        if let (Some(rows), Some((r, price))) = (rows, self.pending) {
            rows.add(r, price, None);
        }
        for (share, misses) in self.by_share {
            if evidence.contains(&(share, model.clone())) {
                group.get_or_insert_default().merge(&misses);
                all.get_or_insert_default().merge(&misses);
            }
        }
    }
}

pub(super) fn missed(p: &Request, c: &Request) -> Option<(u64, u64)> {
    let prev = p.context();
    let current = c.context();
    if prev < 50_000
        || current.saturating_mul(5) < prev.saturating_mul(4)
        || c.tokens.cache_read.saturating_mul(2) >= prev
    {
        return None;
    }
    let gap = match (p.started_at_ms, c.started_at_ms) {
        (Some(start), Some(next)) => {
            if p.latency_ms == 0 {
                return None;
            }
            let end = start.checked_add(i64::try_from(p.latency_ms).ok()?)?;
            if end >= next {
                return None;
            }
            (next - end) as u64 / 1000
        }
        _ if p.at < c.at => c.at.abs_diff(p.at),
        _ => return None,
    };
    Some((prev.min(current) - c.tokens.cache_read, gap))
}

pub(super) fn extra_cost(c: &Request, price: &ModelPrice, full: i128, missed: u64) -> Option<i128> {
    let mut t = c.tokens;
    let writes = missed.min(t.cache_write);
    // Use the short TTL first, then long. Unknown TTL stays unknown.
    t.write_long = t
        .write_long
        .saturating_sub(writes.saturating_sub(t.write_short));
    t.write_short = t.write_short.saturating_sub(writes);
    t.cache_write -= writes;
    t.input -= missed - writes;
    t.cache_read += missed;
    let tier = ServiceTier::parse(&c.tier).unwrap_or(ServiceTier::Standard);
    let estimate = price_usage(price, tier, &t, c.context())?;
    Some((full - estimate.total_micros).max(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_pricing::{ContextTier, ModelPrice, RateSet};

    #[test]
    fn miss_thresholds_exclude_hits_compression_overlap_and_uncertain_order() {
        let request = |at, input, cache_read| Request {
            at,
            tokens: TokenSplit {
                input,
                cache_read,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut p = request(100, 50_000, 0);
        let mut c = request(102, 40_000, 0);
        assert_eq!(missed(&p, &c), Some((40_000, 2)));
        assert_eq!(missed(&p, &request(102, 15000, 25000)), None);
        assert_eq!(missed(&p, &request(102, 15001, 24999)), Some((15001, 2)));
        assert_eq!(missed(&p, &request(102, 39999, 0)), None);
        assert_eq!(missed(&request(100, 49999, 0), &c), None);
        assert_eq!(missed(&p, &request(100, 50000, 0)), None);
        p.started_at_ms = Some(100_900);
        p.latency_ms = 2000;
        c.started_at_ms = Some(102_500);
        assert_eq!(missed(&p, &c), None);
        c.started_at_ms = Some(104_000);
        assert_eq!(missed(&p, &c), Some((40000, 1)));
        p.latency_ms = 0;
        assert_eq!(missed(&p, &c), None);
    }

    #[test]
    fn reprices_writes_before_input_at_the_same_priority_long_context_rates() {
        let price = ModelPrice {
            price_key: "test".into(),
            display_name: String::new(),
            long_context_threshold: Some(100000),
            long_context_inclusive: false,
            supports_cache_breakdown: true,
            rates: BTreeMap::from([(
                (ServiceTier::Priority, ContextTier::Long),
                RateSet {
                    input_micros_per_1m: 3_000_000,
                    output_micros_per_1m: 9_000_000,
                    cache_read_micros_per_1m: 1_000_000,
                    cache_write_5m_micros_per_1m: 4_000_000,
                    cache_write_1h_micros_per_1m: Some(6_000_000),
                },
            )]),
        };
        let r = Request {
            tier: "priority".into(),
            tokens: TokenSplit {
                input: 90000,
                cache_write: 50000,
                write_short: 30000,
                write_long: 20000,
                cache_read: 10_000,
                output: 1,
            },
            ..Default::default()
        };
        let full = price_usage(&price, ServiceTier::Priority, &r.tokens, r.context())
            .unwrap()
            .total_micros;
        assert_eq!(extra_cost(&r, &price, full, 60_000), Some(210_000));
        assert_eq!(extra_cost(&r, &price, full, 20_000), Some(60_000));
        assert_eq!(extra_cost(&r, &price, 0, 60_000), Some(0));
    }
}
