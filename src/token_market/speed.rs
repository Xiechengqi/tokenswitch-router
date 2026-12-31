//! Seven-day observations. Only summaries survive a refresh.
use super::*;
use crate::store::AppStore;
use std::collections::{HashMap, HashSet};

const WEEK_MS: i64 = 7 * demand::DAY_MS;
const REFRESH_MS: i64 = 60_000;
const PAGE: i64 = 256;
const LIMIT: usize = 200;
const MIN: usize = 5;

pub(super) type Endpoint = (String, String, String); // model, supplier, API
pub(super) type Share = (String, String); // seller, Share

#[derive(Default)]
pub(crate) struct SpeedBook {
    at: i64,
    entries: HashMap<Endpoint, Summary>,
    demand: demand::Book,
}

struct Summary {
    public: Value,
    shares: HashMap<Share, Value>,
}

impl SpeedBook {
    fn fresh(&self, ts: i64) -> bool {
        self.at > 0 && (0..2 * REFRESH_MS).contains(&(ts - self.at))
    }

    pub(super) fn add_demand(
        &self,
        c: &Connection,
        seller: &str,
        rows: &mut [Value],
        schedules: &mut serde_json::Map<String, Value>,
        ts: i64,
    ) -> Result<()> {
        if self.fresh(ts) {
            self.demand.apply(c, seller, rows, schedules, self.at)?;
        }
        Ok(())
    }

    fn get(&self, model: &str, supplier: &str, api: &str, ts: i64) -> Option<&Summary> {
        if !self.fresh(ts) {
            return None;
        }
        self.entries
            .get(&(model.into(), supplier.into(), api.into()))
    }

    pub(super) fn public(&self, model: &str, supplier: &str, api: Api, ts: i64) -> Option<&Value> {
        Some(&self.get(model, supplier, api.id(), ts)?.public)
    }

    pub(super) fn own(&self, seller: &str, row: &Value, ts: i64) -> Option<&Value> {
        self.get(
            row["model"].as_str()?,
            row["supplier"].as_str()?,
            row["api"].as_str()?,
            ts,
        )?
        .shares
        .get(&(seller.into(), row["shareId"].as_str()?.into()))
    }
}

#[derive(Default)]
struct Sample {
    first: Vec<i64>,
    rates: Vec<f64>,
    sellers: HashSet<String>,
    shares: HashMap<Share, Vec<i64>>,
}

// Nearest rank, as in scheduling_summary.
fn percentile<T: Copy>(sorted: &[T], p: usize) -> T {
    sorted[(sorted.len() * p).div_ceil(100) - 1]
}

impl Sample {
    fn observe(&mut self, share: Share, first: i64, elapsed: Option<i64>, output: Option<i64>) {
        // Rows arrive newest first. A quiet Share has its own independent window.
        if self.first.len() < LIMIT {
            self.first.push(first);
            self.sellers.insert(share.0.clone());
            if let (Some(ms), Some(tokens)) = (elapsed, output)
                && ms >= 500
                && tokens >= 50
            {
                self.rates.push(tokens as f64 * 1000.0 / ms as f64);
            }
        }
        let times = self.shares.entry(share).or_default();
        if times.len() < LIMIT {
            times.push(first);
        }
    }

    fn finish(mut self) -> Option<Summary> {
        if self.first.len() < MIN {
            return None;
        }
        self.first.sort_unstable();
        self.rates.sort_unstable_by(f64::total_cmp);
        let median = percentile(&self.first, 50);
        let public = json!({
            "firstMsP50": median, "firstMsP90": percentile(&self.first, 90),
            "tokensPerSecP50": (self.rates.len() >= MIN).then(|| percentile(&self.rates, 50)),
            "samples": self.first.len()
        });
        let mut shares = HashMap::new();
        for (key, mut times) in self.shares {
            if times.len() < MIN {
                continue;
            }
            times.sort_unstable();
            let mut own = json!({"firstMsP50": percentile(&times, 50)});
            // Count distinct other sellers in the actual public sample, never Shares.
            if self.sellers.len() - usize::from(self.sellers.contains(&key.0)) >= 3 {
                own["sourceFirstMsP50"] = json!(median);
            }
            shares.insert(key, own);
        }
        Some(Summary { public, shares })
    }
}

async fn collect(conn: &crate::database_lock::DatabaseLock, at: i64) -> Result<SpeedBook> {
    let mut groups = HashMap::<Endpoint, Sample>::new();
    let mut demand = demand::Book::default();
    let mut cursor = (at, i64::MAX);
    loop {
        // Walk token_market_attempts_recent backwards with its rowid tie-breaker.
        // Keep eligibility in the join so even failures count towards the lock budget.
        let c = conn.lock().await;
        let mut stmt = c.prepare(
            "SELECT a.started_ms,a.seq,a.model,o.supplier,o.api,a.seller,a.share_id,
                    CASE WHEN a.effect='success' AND a.output_ms>=a.started_ms THEN a.output_ms-a.started_ms END,
                    a.finished_ms-a.output_ms,
                    coalesce(t.decision_json->>'$.usage.output',
                        CASE WHEN json_valid(o.usage_json) THEN CAST(json_extract(o.usage_json,'$.output') AS INTEGER) END),
                    o.status IS 'success' AND o.trial_value_units IS NULL, a.decision_json->>'coefficientPpm',
                    CASE WHEN o.status='success' THEN CAST(json_extract(o.terms_json,'$.price.rates.\"standard/base\".output') AS INTEGER) END
             FROM token_market_attempts a LEFT JOIN token_market_orders o
               ON o.id=a.order_id AND o.attempt_id=a.id AND (o.status='success' OR a.effect='success')
             LEFT JOIN token_market_contracts t ON t.order_id=o.id AND t.version=2 AND o.status='success'
             WHERE a.started_ms>=?1 AND (a.started_ms,a.seq)<(?2,?3)
             ORDER BY a.started_ms DESC,a.seq DESC LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![at - WEEK_MS, cursor.0, cursor.1, PAGE], |r| {
            let sample = match r.get::<_, Option<String>>(3)? {
                Some(supplier) => Some((
                    (r.get(2)?, supplier, r.get(4)?),
                    (r.get(5)?, r.get(6)?),
                    r.get::<_, Option<i64>>(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get::<_, bool>(10)?,
                    r.get::<_, Option<i64>>(11)?
                        .zip(r.get::<_, Option<i64>>(12)?)
                        .map(|(ppm, output)| (ppm, i128::from(output) * i128::from(ppm))),
                )),
                None => None,
            };
            Ok(((r.get(0)?, r.get(1)?), sample))
        })?;
        drop(c);
        let mut count = 0;
        for row in rows {
            let (next, sample) = row?;
            cursor = next;
            count += 1;
            if let Some((key, share, first, elapsed, output, success, rate)) = sample {
                if success {
                    demand.observe(&key, &share, rate, at - cursor.0);
                }
                if let Some(first) = first {
                    groups
                        .entry(key)
                        .or_default()
                        .observe(share, first, elapsed, output);
                }
            }
        }
        if count < PAGE {
            break;
        }
        tokio::task::yield_now().await;
    }
    let entries = groups
        .into_iter()
        .filter_map(|(k, s)| Some((k, s.finish()?)))
        .collect();
    Ok(SpeedBook {
        at,
        entries,
        demand,
    })
}

pub(super) fn start(store: AppStore, health: &std::sync::Arc<crate::run_health::RunHealth>) {
    health.spawn_loop("Token speed metrics", async move {
        loop {
            match collect(&store.conn, now()).await {
                Ok(book) => {
                    *store
                        .token_market_speed
                        .write()
                        .unwrap_or_else(|e| e.into_inner()) = book
                }
                Err(e) => tracing::warn!(error=%e, "token market speed refresh failed"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(REFRESH_MS as u64)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_and_rate_have_independent_thresholds_and_nearest_ranks() {
        let measure = |n| {
            let mut s = Sample::default();
            for i in 1..=n {
                let (ms, tokens) = match i {
                    1 => (499, 1000),
                    2 => (500, 49),
                    _ => (500, i * 10 + 20),
                };
                s.observe(
                    ("me".into(), "a".into()),
                    1100 - i * 100,
                    Some(ms),
                    Some(tokens),
                );
            }
            s.finish().map(|v| v.public)
        };
        assert_eq!(measure(4), None);
        assert_eq!(
            measure(6),
            Some(json!({"firstMsP50":700,"firstMsP90":1000,"samples":6,"tokensPerSecP50":null}))
        );
        assert_eq!(measure(7).unwrap()["tokensPerSecP50"], 140.0);
        assert_eq!(measure(10).unwrap()["firstMsP90"], 900);
    }

    #[test]
    fn comparison_requires_three_other_sellers_in_the_source_sample() {
        let summary = |others: usize| {
            let mut s = Sample::default();
            for i in 0..10 {
                s.observe(((i % others).to_string(), i.to_string()), 1200, None, None);
            }
            for _ in 0..5 {
                s.observe(("me".into(), "a".into()), 2100, None, None);
            }
            let summary = s.finish().unwrap();
            assert_eq!(summary.shares.len(), 1);
            summary.shares[&("me".into(), "a".into())].clone()
        };
        assert_eq!(summary(2), json!({"firstMsP50":2100}));
        assert_eq!(
            summary(3),
            json!({"firstMsP50":2100,"sourceFirstMsP50":1200})
        );
    }

    #[tokio::test]
    async fn free_calls_measure_speed_without_creating_market_demand() {
        let c = crate::test_support::database().unwrap();
        c.execute_batch("CREATE TEMP TABLE token_market_attempts AS SELECT * FROM main.token_market_attempts LIMIT 0;
           CREATE TEMP TABLE token_market_orders AS SELECT * FROM main.token_market_orders LIMIT 0;
           WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<5)
           INSERT INTO token_market_attempts(seq,id,order_id,model,seller,share_id,started_ms,output_ms,finished_ms,effect)
           SELECT i,i,i,'m','s','share',1000,1200,2200,'success' FROM n;
           INSERT INTO token_market_orders(id,attempt_id,supplier,api,usage_json,status,trial_value_units)
           SELECT id,id,'one','chat',json_object('output',85),'success',100 FROM token_market_attempts;").unwrap();
        let conn = crate::database_lock::DatabaseLock::new(c);
        let book = collect(&conn, 3000).await.unwrap();
        assert_eq!(
            book.public("m", "one", Api::Chat, 3000).unwrap()["tokensPerSecP50"],
            85.0
        );
        let mut rows = [json!({"model":"m","api":"chat"})];
        book.add_demand(
            &conn.into_inner(),
            "s",
            &mut rows,
            &mut Default::default(),
            3000,
        )
        .unwrap();
        assert_eq!(rows[0]["requests7d"], 0);
    }

    #[tokio::test]
    async fn recent_streams_are_isolated_by_endpoint_and_share_across_pages() {
        let c = crate::test_support::database().unwrap();
        c.execute_batch("CREATE TEMP TABLE token_market_attempts AS SELECT * FROM main.token_market_attempts LIMIT 0;
            CREATE TEMP TABLE token_market_orders AS SELECT * FROM main.token_market_orders LIMIT 0;
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
            INSERT INTO token_market_attempts(seq,id,order_id,model,seller,share_id,started_ms,output_ms,finished_ms,effect)
            SELECT i,i,i,'m','me',iif(i<=5,'quiet','busy'),1000,1000+i,2000+i,'success' FROM n;
            INSERT INTO token_market_orders(id,attempt_id,supplier,api,usage_json,status)
            SELECT id,id,'one','chat',json_object('output',85),'success' FROM token_market_attempts;
            UPDATE token_market_orders SET terms_json=json_object('price',json_object('rates',json_object('standard/base',json_object('output','1'))));
            UPDATE token_market_orders SET supplier='two' WHERE rowid BETWEEN 6 AND 12;
            UPDATE token_market_orders SET api='responses' WHERE rowid BETWEEN 13 AND 16;
            UPDATE token_market_attempts SET output_ms=NULL WHERE seq=6;
            UPDATE token_market_attempts SET effect='neutral' WHERE seq=7;
            UPDATE token_market_orders SET status='failed' WHERE rowid=7;
            UPDATE token_market_attempts SET started_ms=999 WHERE seq=8;
            UPDATE token_market_attempts SET order_id=6 WHERE seq=9;
            UPDATE token_market_attempts SET seller='another',share_id='private' WHERE seq BETWEEN 10 AND 12;
            UPDATE token_market_attempts SET decision_json=json_object('coefficientPpm',
                CASE WHEN seq IN (5,17) THEN 100000 WHEN seq=18 THEN 200000 ELSE 50000 END) WHERE seq<=18;
            INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
            VALUES('op','quiet','i','email','me','market','pool','[]',900,1000);").unwrap();
        let at = WEEK_MS + 1000;
        let conn = crate::database_lock::DatabaseLock::new(c);
        let book = collect(&conn, at).await.unwrap();
        let c = conn.into_inner();
        assert_eq!(
            book.public("m", "one", Api::Chat, at),
            Some(&json!({
                "firstMsP50":200,"firstMsP90":280,"tokensPerSecP50":85.0,"samples":200
            }))
        );
        assert!(book.public("m", "two", Api::Chat, at).is_none());
        assert!(book.public("m", "one", Api::Responses, at).is_none());
        let row = json!({"shareId":"quiet","model":"m","supplier":"one","api":"chat"});
        assert_eq!(book.own("me", &row, at), Some(&json!({"firstMsP50":3})));
        assert!(book.own("another", &row, at).is_none());
        assert!(book.own("me", &row, at + 2 * REFRESH_MS).is_none());

        let supply = |ts| {
            let mut rows = [
                json!({"shareId":"quiet","model":"m","api":"chat","selected":true,"coefficientPpm":100000,"outputCost":"100000"}),
                json!({"shareId":"quiet","model":"m","api":"responses","selected":false}),
                json!({"shareId":"quiet","model":"other","api":"chat","selected":true}),
            ];
            let mut schedules =
                serde_json::Map::from_iter([("quiet".into(), json!({"confirmed":true}))]);
            book.add_demand(&c, "me", &mut rows, &mut schedules, ts)
                .unwrap();
            (rows, schedules.remove("quiet").unwrap())
        };
        let (rows, listing) = supply(at);
        // Includes the non-streaming order. Excludes a failure, an earlier attempt
        // of the same order, the old row and the four orders through another API.
        assert_eq!(rows[0]["requests7d"], 293);
        assert_eq!(rows[1]["requests7d"], 4);
        assert_eq!(rows[2]["requests7d"], 0);
        assert_eq!(
            listing,
            json!({"confirmed":true,"dailyListed":false,"demand":{
                "days":7,"requests":293,"mine":5,"lower":4,"same":1,"other":283,
                "topLower":{"supplier":"two","coefficientPpm":50000,"requests":4}
            }})
        );
        let response = json!([rows, listing]).to_string();
        for private in ["seller", "another", "private", "busy"] {
            assert!(!response.contains(private));
        }
        let (rows, listing) = supply(at + 2 * REFRESH_MS);
        assert!(rows.iter().all(|r| r.get("requests7d").is_none()));
        assert_eq!(listing, json!({"confirmed":true}));
    }
}
