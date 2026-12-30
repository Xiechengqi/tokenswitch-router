//! Anonymous comparison basket for the catalog. Nothing in settlement reads this cache.
use super::*;
use crate::{model_pricing::ModelPrice, share_value_pricing::ValueTokens, store::AppStore};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

const WEEK_MS: i64 = 7 * 86_400_000;
const REFRESH_MS: i64 = 30 * 60_000;
const BATCH: usize = 256;
const MIN_ORDERS: usize = 100;
const MIN_BUYERS: usize = 3;
const MIN_TOKENS: u128 = 10_000_000;
const BASKET: u128 = 100_000_000;

/// Only relative quantities leave the server. No raw order, buyer or volume data.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Mix {
    as_of_ms: i64,
    base: ValueTokens,
    long: ValueTokens,
}

struct Entry {
    price_key: String,
    threshold: Option<u64>,
    inclusive: bool,
    mix: Mix,
}

#[derive(Default)]
pub(crate) struct EstimateBook(BTreeMap<(String, String), Entry>);

impl EstimateBook {
    pub(super) fn get(&self, model: &str, terms: &pricing::Terms, ts: i64) -> Option<Mix> {
        let entry = self.0.get(&(model.to_string(), terms.price_key.clone()))?;
        // Reuse the basket on a simple price change. A remap or a change to
        // how requests split into tiers requires a fresh observation pass.
        (entry.price_key == terms.price_key
            && entry.threshold == terms.price.long_context_threshold
            && entry.inclusive == terms.price.long_context_inclusive
            && (0..2 * REFRESH_MS).contains(&(ts - entry.mix.as_of_ms)))
        .then_some(entry.mix)
    }
}

#[derive(Default)]
struct Sample {
    orders: usize,
    buyers: BTreeSet<String>,
    counts: [u128; 12],
}

impl Sample {
    fn observe(
        &mut self,
        price: &ModelPrice,
        buyer: String,
        usage: ValueTokens,
        input_cap: u64,
        output_cap: u64,
    ) {
        let Ok(input) = usage.raw_input() else { return };
        if input > input_cap || usage.output > output_cap || (input == 0 && usage.output == 0) {
            return;
        }
        self.orders += 1;
        if self.buyers.len() < MIN_BUYERS {
            self.buyers.insert(buyer);
        }
        // Pick the current tier per request, using the entire input including cache.
        let offset = if price.is_long_context(input) { 6 } else { 0 };
        let parts = [
            usage.fresh_input,
            usage.output,
            usage.cache_read,
            usage.cache_write5m,
            usage.cache_write1h,
            usage.cache_write_unknown,
        ];
        for (sum, part) in self.counts[offset..offset + 6].iter_mut().zip(parts) {
            *sum += u128::from(part);
        }
    }

    fn finish(self, as_of_ms: i64) -> Option<Mix> {
        let total = self.counts.iter().sum::<u128>();
        if self.orders < MIN_ORDERS || self.buyers.len() < MIN_BUYERS || total < MIN_TOKENS {
            return None;
        }
        // Largest remainders keep all 12 buckets in proportion and sum to
        // exactly 100M. Averaging per-request percentages would bias short calls.
        let mut buckets = self.counts.map(|count| (count * BASKET / total) as u64);
        let left = BASKET as u64 - buckets.iter().sum::<u64>();
        let mut indices = std::array::from_fn::<_, 12, _>(|i| i);
        indices.sort_by_key(|&i| std::cmp::Reverse(self.counts[i] * BASKET % total));
        for &i in indices.iter().take(left as usize) {
            buckets[i] += 1;
        }
        let tier = |i: usize| ValueTokens {
            fresh_input: buckets[i],
            output: buckets[i + 1],
            cache_read: buckets[i + 2],
            cache_write5m: buckets[i + 3],
            cache_write1h: buckets[i + 4],
            cache_write_unknown: buckets[i + 5],
        };
        Some(Mix {
            as_of_ms,
            base: tier(0),
            long: tier(6),
        })
    }
}

struct Row {
    started: i64,
    rowid: i64,
    buyer: String,
    usage: Option<String>,
    input_cap: u64,
    output_cap: u64,
}

/// Page through the (model, started_ms) index, including its rowid tie-breaker.
/// Put eligibility in CASE so even a long run of failures releases the shared
/// connection every BATCH rows. Only successful orders store measured usage.
fn page(
    c: &Connection,
    model: &str,
    price_key: &str,
    end: i64,
    cursor: (i64, i64),
) -> Result<Vec<Row>> {
    let mut stmt = c.prepare(
        "SELECT started_ms, rowid, buyer, input_cap, output_cap,
            CASE WHEN status='success' AND coalesce(search_count,0)=0 AND settlement_seq IS NOT NULL AND settled_ms<=?4
                 AND reason IN ('completed','truncated') AND usage_json IS NOT NULL
                 AND (payout IS NULL OR payout IN ('pending','credited'))
                 AND NOT EXISTS (SELECT 1 FROM token_market_claims
                                 WHERE order_id=o.id AND resolved_ms IS NULL)
                 AND json_valid(terms_json)
                 THEN CASE WHEN json_extract(terms_json,'$.priceKey')=?5 THEN usage_json END
            END
         FROM token_market_orders o
         WHERE model=?1 AND (started_ms,rowid)>(?2,?3) AND started_ms<?4
         ORDER BY started_ms,rowid LIMIT ?6",
    )?;
    let rows = stmt.query_map(
        params![model, cursor.0, cursor.1, end, price_key, BATCH as i64],
        |r| {
            Ok(Row {
                started: r.get(0)?,
                rowid: r.get(1)?,
                buyer: r.get(2)?,
                input_cap: r.get(3)?,
                output_cap: r.get(4)?,
                usage: r.get(5)?,
            })
        },
    )?;
    Ok(rows.collect::<crate::db::Result<_>>()?)
}

async fn sample(
    conn: &crate::database_lock::DatabaseLock,
    model: &str,
    price: &ModelPrice,
    end: i64,
) -> Result<Option<Mix>> {
    let mut totals = Sample::default();
    let mut cursor = (end - WEEK_MS, i64::MIN);
    loop {
        let rows = page(&*conn.lock().await, model, &price.price_key, end, cursor)?;
        let last = rows.len() < BATCH;
        for row in rows {
            cursor = (row.started, row.rowid);
            if let Some(raw) = row.usage
                && let Ok(usage) = serde_json::from_str::<ValueTokens>(&raw)
            {
                totals.observe(price, row.buyer, usage, row.input_cap, row.output_cap);
            }
        }
        if last {
            return Ok(totals.finish(end));
        }
        tokio::task::yield_now().await;
    }
}

async fn refresh(store: &AppStore, ts: i64) -> Result<()> {
    let products = supply::products(&*store.conn.lock().await)?;
    let prices = store.pricing_catalog();
    let mut entries = BTreeMap::new();
    for product in products.into_iter().filter(|p| p.enabled) {
        let distinct = product
            .sources
            .keys()
            .flat_map(|id| product.price_sources(id))
            .filter_map(|id| {
                pricing::product_price(&prices, id, &product.model, &product.price_key, ts)
                    .map(|p| (&p.price_key, p))
            })
            .collect::<BTreeMap<_, _>>();
        for price in distinct.into_values() {
            let mix = match sample(&store.conn, &product.model, price, ts).await {
                Ok(Some(mix)) => mix,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(error=%e, model=%product.model, "token market estimate unavailable");
                    continue;
                }
            };
            entries.insert(
                (product.model.clone(), price.price_key.clone()),
                Entry {
                    price_key: price.price_key.clone(),
                    threshold: price.long_context_threshold,
                    inclusive: price.long_context_inclusive,
                    mix,
                },
            );
        }
    }
    *store
        .token_market_estimates
        .write()
        .unwrap_or_else(|e| e.into_inner()) = EstimateBook(entries);
    Ok(())
}

pub(super) fn start(store: AppStore, health: &std::sync::Arc<crate::run_health::RunHealth>) {
    // Independent of the five-second reconciliation loop and of anonymous reads.
    health.spawn_loop("Token price estimates", async move {
        loop {
            if let Err(e) = refresh(&store, now()).await {
                tracing::warn!(error=%e, "token market estimate refresh failed");
            }
            tokio::time::sleep(Duration::from_millis(REFRESH_MS as u64)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const END: i64 = 1_800_000_000_000;
    const KEY: &str = "gpt-6.3-astra";

    fn price() -> ModelPrice {
        ModelPrice {
            price_key: KEY.into(),
            display_name: "example".into(),
            long_context_threshold: Some(272_000),
            long_context_inclusive: false,
            supports_cache_breakdown: true,
            rates: Default::default(),
        }
    }

    #[test]
    fn eligibility_needs_volume_successes_and_different_buyers() {
        let p = price();
        let measured = |orders: usize, buyers: usize, input: u64| {
            let mut s = Sample::default();
            for i in 0..orders {
                s.observe(
                    &p,
                    format!("buyer-{}", i % buyers),
                    ValueTokens {
                        cache_read: input,
                        ..Default::default()
                    },
                    400_000,
                    4096,
                );
            }
            s.finish(END)
        };
        assert!(measured(99, 3, 200_000).is_none());
        assert!(measured(100, 2, 200_000).is_none());
        assert!(measured(100, 3, 99_999).is_none());
        assert_eq!(
            measured(100, 3, 100_000).unwrap().base.cache_read,
            100_000_000
        );
    }

    #[test]
    fn repricing_uses_each_requests_full_input_and_weights_tokens_not_requests() {
        for inclusive in [false, true] {
            let p = ModelPrice {
                long_context_inclusive: inclusive,
                ..price()
            };
            let mut s = Sample::default();
            for i in 0..100 {
                let buyer = (i % 3).to_string();
                s.observe(
                    &p,
                    buyer.clone(),
                    ValueTokens {
                        fresh_input: 10_000,
                        cache_read: 250_000,
                        cache_write5m: 6_000,
                        cache_write1h: 4_000,
                        cache_write_unknown: 2_000,
                        output: 8_000,
                    },
                    400_000,
                    8192,
                );
                s.observe(
                    &p,
                    buyer,
                    ValueTokens {
                        fresh_input: 20_000,
                        ..Default::default()
                    },
                    400_000,
                    8192,
                );
            }
            let mix = s.finish(END).unwrap();
            assert_eq!(
                mix.base.raw_input().unwrap()
                    + mix.base.output
                    + mix.long.raw_input().unwrap()
                    + mix.long.output,
                100_000_000
            );
            let tier = if inclusive { mix.long } else { mix.base };
            assert_eq!(tier.cache_read, 83_333_333);
            assert_eq!(tier.cache_write5m, 2_000_000);
            assert_eq!(tier.cache_write1h, 1_333_333);
            assert_eq!(tier.cache_write_unknown, 666_667);
            assert_eq!(tier.output, 2_666_667);
            assert_eq!(
                mix.base.fresh_input,
                if inclusive { 6_666_667 } else { 10_000_000 }
            );
        }
    }

    #[tokio::test]
    async fn seven_day_projection_pools_suppliers_and_rejects_non_measured_or_stale_data() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        store.reload_pricing_catalog().await.unwrap();
        let terms = {
            let c = store.conn.lock().await;
            c.execute("INSERT INTO token_market_products VALUES('alias',?1,1,'{\"codex_oauth\":null,\"codex\":300000}',1)",params![KEY]).unwrap();
            // Model the read-side projection only. Do not forge wallet records.
            c.execute_batch("CREATE TEMP TABLE token_market_orders AS SELECT * FROM main.token_market_orders LIMIT 0;
                CREATE INDEX temp.history ON token_market_orders(model,started_ms);").unwrap();
            let fresh = encode(&ValueTokens {
                fresh_input: 100_000,
                ..Default::default()
            })
            .unwrap();
            let read = encode(&ValueTokens {
                cache_read: 100_000,
                ..Default::default()
            })
            .unwrap();
            c.execute("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<299)
                INSERT INTO token_market_orders(model,supplier,started_ms,settled_ms,settlement_seq,status,reason,
                    terms_json,usage_json,buyer,input_cap,output_cap)
                SELECT 'alias',iif(i<150,'codex','codex_oauth'),?1,?1,i+1,'success',
                    iif(i<150,'completed','truncated'),json_object('priceKey',?2,'coefficientPpm',i+1),
                    iif(i<150,?3,?4),'buyer-'||(i%3),150000,2000 FROM n",
                params![END-WEEK_MS, KEY, fresh, read]).unwrap();
            c.execute_batch("UPDATE token_market_orders SET status='buyer_cancelled' WHERE rowid=1;
                UPDATE token_market_orders SET status='failed' WHERE rowid=2;
                UPDATE token_market_orders SET status='interrupted' WHERE rowid=3;
                UPDATE token_market_orders SET payout='refunded' WHERE rowid=4;
                UPDATE token_market_orders SET payout='disputed' WHERE rowid=5;
                UPDATE token_market_orders SET started_ms=started_ms-1 WHERE rowid=6;
                UPDATE token_market_orders SET terms_json='{}' WHERE rowid=7;
                UPDATE token_market_orders SET usage_json=NULL WHERE rowid=8;
                UPDATE token_market_orders SET usage_json='{' WHERE rowid=9;
                UPDATE token_market_orders SET terms_json='{' WHERE rowid=10;
                UPDATE token_market_orders SET usage_json='{}' WHERE rowid=11;
                UPDATE token_market_orders SET model='other' WHERE rowid=12;
                UPDATE token_market_orders SET input_cap=10 WHERE rowid=13;
                UPDATE token_market_orders SET terms_json='{\"priceKey\":\"another\"}' WHERE rowid=14;
                UPDATE token_market_orders SET settled_ms=1800000000001 WHERE rowid=15;
                UPDATE token_market_orders SET id='under-review',payout='pending' WHERE rowid=16;
                UPDATE token_market_orders SET id='dismissed',payout='credited' WHERE rowid=17;
                CREATE TEMP TABLE token_market_claims (order_id TEXT PRIMARY KEY,resolved_ms INTEGER);
                INSERT INTO token_market_claims VALUES('under-review',NULL),('dismissed',1);").unwrap();
            let product = supply::products(&c).unwrap().pop().unwrap();
            supply::terms(&c, &store, &product, END).unwrap()
        };
        refresh(&store, END).await.unwrap();
        {
            let book = store.token_market_estimates.read().unwrap();
            let mix = book.get("alias", &terms, END).unwrap();
            assert_eq!(mix.base.fresh_input, 47_183_099);
            assert_eq!(mix.base.cache_read, 52_816_901);
            assert_eq!(mix.long, ValueTokens::default());
            assert!(!encode(&mix).unwrap().contains("buyer"));
            assert!(book.get("other", &terms, END).is_none());
            assert!(book.get("alias", &terms, END + 2 * REFRESH_MS).is_none());
            let mut changed = terms.clone();
            changed.coefficient_ppm = 300_000;
            assert!(book.get("alias", &changed, END).is_some());
            changed.price.long_context_inclusive = !changed.price.long_context_inclusive;
            assert!(book.get("alias", &changed, END).is_none());
            changed.price = terms.price.clone();
            changed.price_key = "changed".into();
            assert!(book.get("alias", &changed, END).is_none());
        }
        refresh(&store, END + 1).await.unwrap();
        assert!(
            store
                .token_market_estimates
                .read()
                .unwrap()
                .get("alias", &terms, END + 1)
                .is_none()
        );
    }
}
