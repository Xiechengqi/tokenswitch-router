//! Read-only quota guidance. A page is bounded before filtering failed requests.
//! Only the price catalog and the aggregates survive the database lock.
use super::*;
use crate::{
    database_lock::DatabaseLock,
    model_price_catalog::{PricingCatalog, execution_price},
    model_pricing::ServiceTier,
    share_value_pricing::ValueTokens,
};
use std::collections::HashMap;

const PAGE: i64 = 256;
const SLOT: i64 = 5 * MINUTE_MS;

pub(super) struct Sample {
    pub user: String,
    pub model: String,
    pub at: i64,
    pub picos: i128,
    pub requests: i64,
}

struct Group {
    sample: Sample,
    supplier: Option<String>,
    price_key: Option<String>,
    tier: ServiceTier,
    tokens: ValueTokens,
    input: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Share,
    Token,
}

impl Source {
    pub fn sql(self, personal: bool) -> String {
        // Both indexes include rowid. The order indexes start with descending
        // time, so walking them forwards in time walks ties backwards.
        let (index, filter) = match (self, personal) {
            (Self::Share, true) => (
                "idx_share_request_logs_user_email_created",
                "user_email=?1 AND is_health_check=0 AND",
            ),
            (Self::Share, false) => ("idx_share_request_logs_created_at", ""),
            (Self::Token, true) => ("token_market_orders_buyer", "buyer=?1 AND"),
            (Self::Token, false) => ("token_market_orders_history", ""),
        };
        let (page, last, calls) = match self {
            Self::Share => (
                format!("SELECT created_at ts,rowid pos FROM share_request_logs INDEXED BY {index}
                    WHERE {filter} created_at>=?2 AND (created_at,rowid)>(?2,?3) AND created_at<?4
                    ORDER BY created_at,rowid LIMIT {PAGE}"),
                "DESC",
                format!("SELECT {},l.price_supplier,lower(trim(l.user_email)),NULL
                    FROM page p CROSS JOIN share_request_logs l ON l.rowid=p.pos
                    WHERE l.is_health_check=0 AND l.status_code BETWEEN 200 AND 299
                      AND nullif(trim(l.user_email),'') IS NOT NULL
                      AND (l.is_streaming=0 OR coalesce(l.stream_status,'') IN ('','completed','success','response.completed'))
                      AND (l.service_terminal_json IS NULL OR l.service_terminal_json->>'outcome'='success')
                      AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
                      AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)", breakdown::USAGE_COLUMNS),
            ),
            Self::Token => (
                format!("SELECT started_ms ts,rowid pos FROM token_market_orders INDEXED BY {index}
                    WHERE {filter} started_ms>=?2 AND (started_ms>?2 OR rowid<?3) AND started_ms<?4
                    ORDER BY started_ms,rowid DESC LIMIT {PAGE}"),
                "ASC",
                "SELECT ts,lower(trim(model)),NULL,coalesce(terms->>'tier','standard'),
                    usage->>'freshInput',usage->>'output',usage->>'cacheRead',
                    (usage->>'cacheWrite5m')+(usage->>'cacheWrite1h')+(usage->>'cacheWriteUnknown'),
                    usage->>'cacheWrite5m',usage->>'cacheWrite1h',supplier,email,terms->>'priceKey'
                 FROM (SELECT p.ts,o.model,o.supplier,u.email_normalized email,
                          CASE WHEN json_valid(o.terms_json) THEN o.terms_json END terms,
                          coalesce(t.decision_json->>'usage',o.usage_json) usage
                       FROM page p CROSS JOIN token_market_orders o ON o.rowid=p.pos
                       JOIN users u ON u.id=o.buyer
                       LEFT JOIN token_market_contracts t ON t.order_id=o.id AND t.version=2
                       WHERE o.status='success')
                 WHERE json_valid(usage)".to_owned(),
            ),
        };
        // A daily total must never push short requests into a long context tier.
        // Keep the per-call input length, including cache hits and writes.
        format!("WITH page AS MATERIALIZED ({page}),
            calls(at_ms,name,asked,tier,fresh,output,reads,writes,short,long,supplier,email,price_key) AS ({calls}),
            grouped AS (
                SELECT at_ms/?5*?5,name,price_key,tier,sum(fresh),sum(output),sum(reads),
                       sum(writes),sum(short),sum(long),supplier,email,fresh+reads+writes,count(*)
                FROM calls WHERE at_ms>=?6 AND at_ms<?7 AND fresh+reads+writes+output>0
                GROUP BY 1,2,3,4,11,12,13
            )
            SELECT g.*,tail.ts,tail.pos FROM (SELECT * FROM page ORDER BY ts DESC,pos {last} LIMIT 1) tail
            LEFT JOIN grouped g ON true")
    }
}

/// Personal pages cover whole days. Public pages also distinguish active slots.
/// The last raw key advances even if every row on the page was rejected.
pub(super) async fn scan(
    conn: &DatabaseLock,
    prices: &PricingCatalog,
    buyer: Option<&orders::Buyer>,
    start: i64,
    end: i64,
    mut add: impl FnMut(Sample),
) -> Result<()> {
    let mut tariffs = HashMap::new();
    let bucket = if buyer.is_some() { DAY_MS } else { SLOT };
    for source in [Source::Share, Source::Token] {
        let sql = source.sql(buyer.is_some());
        let (user, mut cursor, until) = match source {
            Source::Share => (
                buyer.map(|b| &b.email),
                (start / 1000, i64::MIN),
                (end + 999) / 1000,
            ),
            Source::Token => (buyer.map(|b| &b.id), (start, i64::MAX), end),
        };
        loop {
            let mut next = None;
            let page = rows(
                &*conn.lock().await,
                &sql,
                params![user, cursor.0, cursor.1, until, bucket, start, end],
                |r| {
                    next = Some((r.get(14)?, r.get(15)?));
                    let Some(at) = r.get::<_, Option<i64>>(0)? else {
                        return Ok(None);
                    };
                    let (tier, tokens, _) = breakdown::usage(r)?;
                    Ok(Some(Group {
                        sample: Sample {
                            at,
                            model: r.get(1)?,
                            user: r.get(11)?,
                            requests: r.get(13)?,
                            picos: 0,
                        },
                        supplier: r.get(10)?,
                        price_key: r.get(2)?,
                        tier,
                        tokens,
                        input: r.get(12)?,
                    }))
                },
            )?;
            let Some(last) = next else { break };
            cursor = last;
            for mut group in page.into_iter().flatten() {
                let s = &mut group.sample;
                let day = day_of(s.at);
                let at = (((day + 1) * DAY_MS).min(end) - 1) / 1000;
                let Some(price) = prices
                    .lookup_for(group.supplier.as_deref(), &s.model, at)
                    .map(|(_, p)| p)
                    .or_else(|| prices.price_at(group.price_key.as_deref()?, at))
                else {
                    continue;
                };
                let tariff = tariffs
                    .entry((day, &price.price_key))
                    .or_insert_with(|| execution_price(price));
                let context = if price.is_long_context(group.input) {
                    "long"
                } else {
                    "base"
                };
                let key = format!("{}/{context}", group.tier.as_str());
                if let Some(cost) = tariff
                    .as_ref()
                    .and_then(|p| p.rates.get(&key))
                    .and_then(|rates| rates.price(&group.tokens).ok())
                {
                    s.picos = cost.usage_picos;
                    add(group.sample);
                }
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

const WINDOW: i64 = 14 * DAY_MS;

pub(super) async fn usual(
    conn: &DatabaseLock,
    prices: &PricingCatalog,
    buyer: &orders::Buyer,
    ts: i64,
) -> Result<Value> {
    let end = day_of(ts) * DAY_MS;
    let start = end - WINDOW;
    let mut days = [0_i128; 14];
    scan(conn, prices, Some(buyer), start, end, |s| {
        days[((s.at - start) / DAY_MS) as usize] += s.picos;
    })
    .await?;
    let mut active: Vec<_> = days.into_iter().filter(|&n| n > 0).collect();
    let used: Vec<_> = active.iter().map(ToString::to_string).collect();
    let daily = if active.len() >= 3 {
        let min = policy(&*conn.lock().await)?.min_daily_usd;
        active.sort_unstable();
        let p80 = active[(active.len() * 4).div_ceil(5) - 1];
        let step = quota_picos(STEP_USD);
        let rounded = ((p80 + step - 1) / step) * i128::from(STEP_USD);
        i64::try_from(rounded).ok().map(|n| n.max(min))
    } else {
        None
    };
    Ok(json!({"usedPicos":used,"dailyUsd":daily}))
}

#[derive(Default)]
struct Active {
    slots: std::collections::HashSet<i64>,
    picos: i128,
}

#[derive(Default)]
struct Model {
    requests: i64,
    days: HashMap<(String, i64), Active>,
}

pub(super) async fn hourly(
    conn: &DatabaseLock,
    prices: &PricingCatalog,
    ts: i64,
) -> Result<Vec<Value>> {
    let mut models = HashMap::<String, Model>::new();
    scan(conn, prices, None, ts - WINDOW, ts, |s| {
        let model = models.entry(s.model).or_default();
        model.requests += s.requests;
        let day = model.days.entry((s.user, day_of(s.at))).or_default();
        day.slots.insert(s.at);
        day.picos += s.picos;
    })
    .await?;
    let mut public = Vec::new();
    for (name, model) in models {
        let mut users = std::collections::HashSet::new();
        let mut costs = Vec::new();
        for ((user, _), day) in model.days {
            let slots = day.slots.len();
            if slots >= 6 {
                users.insert(user);
                costs.push(day.picos as f64 / quota_picos(1) as f64 * 12. / slots as f64);
            }
        }
        if users.len() >= 3
            && costs.len() >= 10
            && let Some(cost) = crate::share_market::median(&mut costs).filter(|&x| x > 0.)
        {
            public.push((std::cmp::Reverse(model.requests), name, cost));
        }
    }
    public.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(public
        .into_iter()
        .map(|(_, model, cost)| json!({"model":model,"usdPerHour":cost}))
        .collect())
}

pub(super) fn start(
    store: crate::store::AppStore,
    health: &std::sync::Arc<crate::run_health::RunHealth>,
) {
    health.spawn_loop("Share hourly costs", async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_millis(HOUR_MS as u64));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if let Ok(mut cache) = store.share_daily_hourly.try_write() {
                cache.1.clear();
            }
            let ts = now();
            match hourly(&store.conn, &store.pricing_catalog(), ts).await {
                Ok(entries) => {
                    if let Ok(mut cache) = store.share_daily_hourly.try_write() {
                        *cache = (ts, entries);
                    }
                }
                Err(error) => tracing::warn!(%error,"Share hourly costs unavailable"),
            }
        }
    });
}

pub(super) type Capabilities = HashMap<String, crate::share_market::ShareMarketAppCapability>;

pub(super) fn cached(store: &crate::store::AppStore, ts: i64) -> Vec<Value> {
    store
        .share_daily_hourly
        .try_read()
        .ok()
        .filter(|cache| (0..HOUR_MS).contains(&(ts - cache.0)))
        .map(|cache| cache.1.clone())
        .unwrap_or_default()
}

pub(super) fn attach(view: &mut Value, hourly: Vec<Value>, models: Capabilities) {
    if hourly.is_empty() {
        return;
    }
    for item in view["items"].as_array_mut().into_iter().flatten() {
        if let Some(cap) = models.get(item["id"].as_str().unwrap_or_default()) {
            let names: Vec<_> = hourly
                .iter()
                .filter_map(|entry| entry["model"].as_str())
                .filter(|name| plan_advice::serves(cap, name))
                .take(3)
                .collect();
            item["hourlyModels"] = json!(names);
        }
    }
    view["hourly"] = Value::Array(hourly);
}
