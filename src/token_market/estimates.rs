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
const BASKET: u128 = 100_000_000;
/// The total input of one request, cache included, tells how it was made.
/// Requests between the two bounds fit neither usage.
const CODING_INPUT: u64 = 20_000;
const CALLS_INPUT: u64 = 4_000;
const CODING_TOKENS: u128 = 10_000_000;
const CALLS_TOKENS: u128 = 100_000;
/// A buyer's own usage.
const OWN_MS: i64 = 30 * 86_400_000;
const OWN_MIN: usize = 20;
const OWN_MAX: usize = 500;
/// Rows read at most, however many of them failed.
const OWN_ROWS: usize = 2_000;

/// Orders `o` whose usage was measured and is not in doubt.
const MEASURED: &str =
    "status='success' AND trial_value_units IS NULL AND coalesce(search_count,0)=0 AND settlement_seq IS NOT NULL
                 AND reason IN ('completed','truncated') AND usage_json IS NOT NULL
                 AND (payout IS NULL OR payout IN ('pending','credited'))
                 AND NOT EXISTS (SELECT 1 FROM token_market_claims
                                 WHERE order_id=o.id AND resolved_ms IS NULL)";

/// Only relative quantities leave the server. No raw order, buyer or volume data.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Mix {
    as_of_ms: i64,
    base: ValueTokens,
    long: ValueTokens,
}

/// One basket for each way to use a model. `None` without enough orders.
#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Mixes {
    coding: Option<Mix>,
    calls: Option<Mix>,
}

struct Entry {
    price_key: String,
    threshold: Option<u64>,
    inclusive: bool,
    as_of_ms: i64,
    mixes: Mixes,
}

#[derive(Default)]
pub(crate) struct EstimateBook(BTreeMap<(String, String), Entry>);

impl EstimateBook {
    pub(super) fn get(&self, model: &str, terms: &pricing::Terms, ts: i64) -> Mixes {
        let Some(entry) = self.0.get(&(model.to_string(), terms.price_key.clone())) else {
            return Mixes::default();
        };
        // Reuse the basket on a simple price change. A remap or a change to
        // how requests split into tiers requires a fresh observation pass.
        if entry.price_key == terms.price_key
            && entry.threshold == terms.price.long_context_threshold
            && entry.inclusive == terms.price.long_context_inclusive
            && (0..2 * REFRESH_MS).contains(&(ts - entry.as_of_ms))
        {
            entry.mixes
        } else {
            Mixes::default()
        }
    }
}

#[derive(Default)]
struct Sample {
    orders: usize,
    buyers: BTreeSet<String>,
    counts: [u128; 12],
}

/// The total input of a receipt that has usage and stays within its bounds.
fn total_input(usage: &ValueTokens, input_cap: u64, output_cap: u64) -> Option<u64> {
    let input = usage.raw_input().ok()?;
    (input <= input_cap && usage.output <= output_cap && (input > 0 || usage.output > 0))
        .then_some(input)
}

impl Sample {
    fn add(&mut self, buyer: String, usage: &ValueTokens, long: bool) {
        self.orders += 1;
        if self.buyers.len() < MIN_BUYERS {
            self.buyers.insert(buyer);
        }
        let offset = if long { 6 } else { 0 };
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

    fn finish(self, as_of_ms: i64, min_tokens: u128) -> Option<Mix> {
        if self.orders < MIN_ORDERS
            || self.buyers.len() < MIN_BUYERS
            || self.counts.iter().sum::<u128>() < min_tokens
        {
            return None;
        }
        self.basket(as_of_ms)
    }

    fn basket(self, as_of_ms: i64) -> Option<Mix> {
        let total = self.counts.iter().sum::<u128>();
        if total == 0 {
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

/// Both usages of one model, collected in the same pass.
#[derive(Default)]
struct Samples {
    coding: Sample,
    calls: Sample,
}

impl Samples {
    fn observe(
        &mut self,
        price: &ModelPrice,
        buyer: String,
        usage: ValueTokens,
        input_cap: u64,
        output_cap: u64,
    ) {
        let Some(input) = total_input(&usage, input_cap, output_cap) else {
            return;
        };
        let sample = if input >= CODING_INPUT {
            &mut self.coding
        } else if input < CALLS_INPUT {
            &mut self.calls
        } else {
            return;
        };
        // Pick the current tier per request, using the entire input including cache.
        sample.add(buyer, &usage, price.is_long_context(input));
    }

    fn finish(self, as_of_ms: i64) -> Mixes {
        Mixes {
            coding: self.coding.finish(as_of_ms, CODING_TOKENS),
            calls: self.calls.finish(as_of_ms, CALLS_TOKENS),
        }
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
    let mut stmt = c.prepare(&format!(
        "SELECT started_ms, rowid, buyer, input_cap, output_cap,
            CASE WHEN {MEASURED} AND settled_ms<=?4 AND json_valid(terms_json)
                 THEN CASE WHEN json_extract(terms_json,'$.priceKey')=?5 THEN usage_json END
            END
         FROM token_market_orders o
         WHERE model=?1 AND (started_ms,rowid)>(?2,?3) AND started_ms<?4
         ORDER BY started_ms,rowid LIMIT ?6"
    ))?;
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
) -> Result<Mixes> {
    let mut totals = Samples::default();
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
            .filter_map(|id| {
                pricing::product_price(&prices, id, &product.model, &product.price_key, ts)
                    .map(|p| (&p.price_key, p))
            })
            .collect::<BTreeMap<_, _>>();
        for price in distinct.into_values() {
            let mixes = match sample(&store.conn, &product.model, price, ts).await {
                Ok(mixes) => mixes,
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
                    as_of_ms: ts,
                    mixes,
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

/// The buyer's newest measured orders, read through the index of buyers.
fn own_sql() -> String {
    format!(
        "SELECT usage_json, input_cap, output_cap FROM (
             SELECT * FROM token_market_orders INDEXED BY token_market_orders_buyer
             WHERE buyer=?1 AND started_ms>=?2 ORDER BY started_ms DESC LIMIT {OWN_ROWS}
         ) o WHERE {MEASURED} ORDER BY started_ms DESC LIMIT {OWN_MAX}"
    )
}

/// The buyer's own usage across all models. Models split into tiers at
/// different sizes, so this basket has no long-context part.
fn own_mix(c: &Connection, buyer: &str, ts: i64) -> Result<Option<Value>> {
    let mut stmt = c.prepare(&own_sql())?;
    let rows = stmt.query_map(params![buyer, ts - OWN_MS], |r| {
        Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
    })?;
    let mut own = Sample::default();
    for row in rows {
        let (raw, input_cap, output_cap) = row?;
        if let Ok(usage) = serde_json::from_str::<ValueTokens>(&raw)
            && total_input(&usage, input_cap, output_cap).is_some()
        {
            own.add(buyer.to_string(), &usage, false);
        }
    }
    let orders = own.orders;
    if orders < OWN_MIN {
        return Ok(None);
    }
    let Some(mix) = own.basket(ts) else {
        return Ok(None);
    };
    let mut mix = json!(mix);
    mix["orders"] = json!(orders);
    Ok(Some(mix))
}

pub(super) async fn mine(
    axum::extract::State(state): axum::extract::State<crate::ServerState>,
    h: axum::http::HeaderMap,
) -> Result<axum::Json<Value>> {
    let u = control::reader(&state, &h, false).await?;
    let c = state.store.conn.lock().await;
    let mix = own_mix(&c, &u.user_id, now())?;
    Ok(axum::Json(json!({ "mix": mix })))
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
            let mut s = Samples::default();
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
        for (orders, buyers, input) in [(99, 3, 200_000), (100, 2, 200_000), (100, 3, 99_999)] {
            let mixes = measured(orders, buyers, input);
            assert!(mixes.coding.is_none() && mixes.calls.is_none());
        }
        let coding = measured(100, 3, 100_000);
        assert_eq!(coding.coding.unwrap().base.cache_read, 100_000_000);
        assert!(coding.calls.is_none());

        for (orders, buyers, input) in [(99, 3, 3_000), (100, 2, 3_000), (100, 3, 999)] {
            let mixes = measured(orders, buyers, input);
            assert!(mixes.coding.is_none() && mixes.calls.is_none());
        }
        let calls = measured(100, 3, 1_000);
        assert_eq!(calls.calls.unwrap().base.cache_read, 100_000_000);
        assert!(calls.coding.is_none());
    }

    #[test]
    fn coding_and_calls_are_told_apart_by_the_total_input_of_each_request() {
        let p = price();
        let mut s = Samples::default();
        let mut add = |fresh_input: u64, cache_read: u64, output: u64| {
            for i in 0..100 {
                let usage = ValueTokens {
                    fresh_input,
                    cache_read,
                    output,
                    ..Default::default()
                };
                s.observe(&p, (i % 3).to_string(), usage, 400_000, 8192);
            }
        };
        // A long conversation counts by its whole input, not by the new part.
        add(1_000, 99_000, 0);
        add(950, 0, 50);
        // Neither usage: from 4,000 up to 19,999.
        add(4_000, 0, 8_000);
        add(1_000, 18_999, 8_000);
        let mixes = s.finish(END);
        let base = |mix: Option<Mix>| {
            let mix = mix.unwrap();
            assert_eq!(mix.long, ValueTokens::default());
            (mix.base.fresh_input, mix.base.cache_read, mix.base.output)
        };
        assert_eq!(base(mixes.coding), (1_000_000, 99_000_000, 0));
        assert_eq!(base(mixes.calls), (95_000_000, 0, 5_000_000));

        // The bounds themselves: 3,999 is a call, 20,000 is coding.
        for (input, coding, calls) in [(3_999, 0, 1), (4_000, 0, 0), (19_999, 0, 0), (20_000, 1, 0)]
        {
            let mut s = Samples::default();
            let usage = ValueTokens {
                cache_read: input,
                ..Default::default()
            };
            s.observe(&p, "b".into(), usage, 400_000, 1);
            assert_eq!(
                (s.coding.orders, s.calls.orders),
                (coding, calls),
                "{input}"
            );
        }
        assert_eq!(
            json!(Mixes::default()),
            json!({"coding": null, "calls": null})
        );
    }

    #[test]
    fn repricing_uses_each_requests_full_input_and_weights_tokens_not_requests() {
        for inclusive in [false, true] {
            let p = ModelPrice {
                long_context_inclusive: inclusive,
                ..price()
            };
            let mut s = Samples::default();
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
            let mix = s.finish(END).coding.unwrap();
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
            let mixes = book.get("alias", &terms, END);
            assert!(mixes.calls.is_none());
            let mix = mixes.coding.unwrap();
            assert_eq!(mix.base.fresh_input, 47_183_099);
            assert_eq!(mix.base.cache_read, 52_816_901);
            assert_eq!(mix.long, ValueTokens::default());
            assert!(!encode(&mix).unwrap().contains("buyer"));
            assert!(book.get("other", &terms, END).coding.is_none());
            assert!(
                book.get("alias", &terms, END + 2 * REFRESH_MS)
                    .coding
                    .is_none()
            );
            let mut changed = terms.clone();
            changed.coefficient_ppm = 300_000;
            assert!(book.get("alias", &changed, END).coding.is_some());
            changed.price.long_context_inclusive = !changed.price.long_context_inclusive;
            assert!(book.get("alias", &changed, END).coding.is_none());
            changed.price = terms.price.clone();
            changed.price_key = "changed".into();
            assert!(book.get("alias", &changed, END).coding.is_none());
        }
        refresh(&store, END + 1).await.unwrap();
        assert!(
            store
                .token_market_estimates
                .read()
                .unwrap()
                .get("alias", &terms, END + 1)
                .coding
                .is_none()
        );
    }

    /// Model the read-side projection only, with the index the query names.
    fn own_orders(c: &Connection) {
        c.execute_batch("CREATE TEMP TABLE token_market_orders AS SELECT * FROM main.token_market_orders LIMIT 0;
            CREATE INDEX temp.token_market_orders_buyer ON token_market_orders(buyer,started_ms DESC);").unwrap();
    }

    /// Orders one millisecond apart. The last one starts at `newest`.
    fn own_add(c: &Connection, buyer: &str, count: i64, newest: i64, usage: ValueTokens) {
        c.execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<?2)
             INSERT INTO token_market_orders(id,buyer,model,supplier,started_ms,settled_ms,settlement_seq,
                 status,reason,usage_json,input_cap,output_cap)
             SELECT ?1||'-'||(?3-?2+i),?1,'model-'||(i%4),'codex',?3-?2+i,?3,i,'success','completed',?4,400000,8192 FROM n",
            params![buyer, count, newest, encode(&usage).unwrap()],
        )
        .unwrap();
    }

    const FRESH: ValueTokens = ValueTokens {
        fresh_input: 900,
        output: 100,
        cache_read: 0,
        cache_write5m: 0,
        cache_write1h: 0,
        cache_write_unknown: 0,
    };

    #[test]
    fn own_usage_needs_twenty_recent_measured_orders_of_this_buyer() {
        let c = crate::test_support::database().unwrap();
        own_orders(&c);
        own_add(&c, "me", 19, END, FRESH);
        let read = ValueTokens {
            cache_read: 100_000,
            ..Default::default()
        };
        own_add(&c, "other", 300, END, read);
        // Too old by one millisecond, so it does not make up the twentieth.
        own_add(&c, "me", 1, END - OWN_MS - 1, FRESH);
        assert!(own_mix(&c, "me", END).unwrap().is_none());
        own_add(&c, "me", 1, END - OWN_MS, FRESH);
        let mix = own_mix(&c, "me", END).unwrap().unwrap();
        assert_eq!(mix["orders"], 20);
        assert_eq!(mix["asOfMs"], END);
        assert_eq!(mix["base"]["freshInput"], 90_000_000);
        assert_eq!(mix["base"]["output"], 10_000_000);
        assert_eq!(mix["base"]["cacheRead"], 0);
        assert_eq!(mix["long"], json!(ValueTokens::default()));
        // Nothing about sellers, suppliers, models or other buyers.
        let keys: BTreeSet<_> = mix.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            ["asOfMs", "base", "long", "orders"]
                .map(String::from)
                .into()
        );
        for change in [
            "status='failed'",
            "payout='refunded'",
            "payout='disputed'",
            "reason='buyer_cancelled'",
            "usage_json=NULL",
            "usage_json='{'",
            "settlement_seq=NULL",
            "search_count=1",
            "trial_value_units=100",
            "input_cap=10",
        ] {
            c.execute_batch(&format!(
                "SAVEPOINT s; UPDATE token_market_orders SET {change} WHERE id='me-{END}'"
            ))
            .unwrap();
            assert!(own_mix(&c, "me", END).unwrap().is_none(), "{change}");
            c.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
        }
        assert!(own_mix(&c, "me", END).unwrap().is_some());
    }

    #[test]
    fn own_usage_reads_only_the_newest_orders_through_the_buyer_index() {
        let c = crate::test_support::database().unwrap();
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {}", own_sql()))
            .unwrap()
            .query_map(params!["me", END], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        eprintln!("{}", plan.join("\n"));
        assert!(plan.iter().any(|line| {
            line.contains("SEARCH token_market_orders")
                && line.contains("token_market_orders_buyer (buyer=? AND started_ms>?)")
        }));
        assert!(
            !plan
                .iter()
                .any(|line| line.contains("SCAN token_market_orders")
                    || line.contains("SCAN token_market_claims"))
        );

        own_orders(&c);
        let read = ValueTokens {
            cache_read: 100_000,
            ..Default::default()
        };
        own_add(&c, "me", 300, END - 10_000, read);
        own_add(&c, "me", 500, END, FRESH);
        let mix = own_mix(&c, "me", END).unwrap().unwrap();
        assert_eq!(mix["orders"], 500);
        assert_eq!(mix["base"]["cacheRead"], 0);
        c.execute(
            "UPDATE token_market_orders SET status='failed' WHERE id=?1",
            params![format!("me-{END}")],
        )
        .unwrap();
        let mix = own_mix(&c, "me", END).unwrap().unwrap();
        assert_eq!(mix["orders"], 500);
        assert!(mix["base"]["cacheRead"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn own_usage_is_only_for_the_signed_in_buyer() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        let state = proxy_test_state(&proxy_test_config("market-key"), Default::default());
        let token = "usage-mix-session";
        {
            let c = state.store.conn.lock().await;
            let session = crate::market_finance_auth::test_session(&c, "buyer");
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![crate::store::hash_token(token), session.session_id],
            )
            .unwrap();
            own_orders(&c);
            own_add(&c, "other", 50, now(), FRESH);
        }
        let ask = |signed_in: bool| {
            // Without any header a debug build signs in its own test user.
            let bearer = if signed_in { token } else { "nobody" };
            let request = axum::http::Request::builder()
                .uri("/v1/token-market/me/usage-mix")
                .header("authorization", format!("Bearer {bearer}"));
            let app = control::router().with_state(state.clone());
            async move {
                let request = request.body(axum::body::Body::empty()).unwrap();
                let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
                let status = response.status().as_u16();
                let body = axum::body::to_bytes(response.into_body(), 8192)
                    .await
                    .unwrap();
                (status, serde_json::from_slice::<Value>(&body).unwrap())
            }
        };
        let (status, body) = ask(false).await;
        assert_eq!(status, 401);
        assert!(body.get("mix").is_none());
        assert_eq!(ask(true).await, (200, json!({"mix": null})));
        own_add(&*state.store.conn.lock().await, "buyer", 20, now(), FRESH);
        let (status, body) = ask(true).await;
        assert_eq!(status, 200);
        assert_eq!(body["mix"]["orders"], 20);
    }
}
