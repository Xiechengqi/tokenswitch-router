//! Visitor-triggered market summaries. No discovery cycle or business DB work.
use super::*;
use crate::market_guide::plans;
use anyhow::ensure;
use axum::{Json, extract::State};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{future::Future, ops::RangeInclusive, time::Duration};
use tokio::sync::watch;

#[cfg(test)]
mod tests;

const REFRESH: i64 = 5 * 60;
const MAX_AGE: i64 = 15 * 60;
const MAX_SITES: usize = 16;
const CONCURRENCY: usize = 8;
const GUIDE_LIMIT: usize = 128 * 1024;

#[derive(Default)]
struct Stock {
    token: Option<Value>,
    share: Option<Value>,
    client: Option<Value>,
    plans: Vec<plans::Plan>,
}

// A missing price still means stock: only the count is shown then.
fn item(section: &Value, count: &str, price: &str, range: RangeInclusive<i64>) -> Option<Value> {
    let n = section[count].as_i64()?;
    let p = match &section[price] {
        Value::Null => None,
        value => Some(value.as_i64().filter(|p| range.contains(p))?),
    };
    (1..=1_000_000)
        .contains(&n)
        .then(|| json!({(count): n, (price): p}))
}

async fn read_guide(origin: &str, response: reqwest::Response) -> Result<Stock> {
    // The guide includes a card for every Share offer. Keep discovery's smaller limit intact.
    let guide: Value = transport::json_limited(response, GUIDE_LIMIT).await?;
    let (token, share, client) = (&guide["token"], &guide["share"], &guide["client"]);
    let plans: Vec<_> = guide["plans"]
        .as_array()
        .filter(|_| official_name(origin).is_some())
        .into_iter()
        .flatten()
        .filter_map(plans::Plan::from_peer)
        .take(plans::LIMIT)
        .collect();
    ensure!(
        token.is_object() || share.is_object() || client.is_object() || !plans.is_empty(),
        "missing market guide"
    );
    Ok(Stock {
        token: (token["open"] == true)
            .then(|| item(token, "models", "lowestPpm", 1..=100_000_000))
            .flatten(),
        share: (share["open"] == true)
            .then(|| {
                item(
                    share,
                    "offers",
                    "from30",
                    0..=crate::share_daily::monthly_price_cents(30, 1000),
                )
            })
            .flatten(),
        client: item(client, "available", "fromCents", 0..=100_000_000),
        plans,
    })
}

async fn fetch(origin: String) -> Result<Stock> {
    let response = transport::client(&origin)
        .await?
        .get(format!("{origin}/v1/market-guide"))
        .send()
        .await?;
    read_guide(&origin, response).await
}

struct Cached {
    peer_id: String,
    at: i64,
    stock: Stock,
}

#[derive(Default)]
pub(super) struct Cache {
    checked_at: Option<i64>,
    refreshing: Option<watch::Sender<()>>,
    sites: HashMap<String, Cached>,
}

impl Cache {
    fn snapshot(&mut self, entries: &[Entry], time: i64) -> Value {
        self.sites.retain(|origin, site| {
            (0..MAX_AGE).contains(&(time - site.at))
                && entries
                    .iter()
                    .any(|e| e.origin == *origin && e.peer_id == site.peer_id)
        });
        let sites: Vec<_> = entries
            .iter()
            .filter_map(|e| {
                let s = &self.sites.get(&e.origin)?.stock;
                if s.token.is_none()
                    && s.share.is_none()
                    && s.client.is_none()
                    && s.plans.is_empty()
                {
                    return None;
                }
                Some(json!({
                    "name": e.name, "origin": e.origin,
                    "token": s.token, "share": s.share, "client": s.client,
                    "plans": s.plans,
                }))
            })
            .collect();
        json!({"checkedAt": self.checked_at, "sites": sites})
    }
}

pub(super) async fn network(State(s): State<crate::ServerState>) -> Json<Value> {
    Json(s.federation.market_snapshot(now, fetch).await)
}

impl Federation {
    fn market_sources(&self, time: i64) -> Vec<Entry> {
        if !self.public_dns(time) {
            return vec![];
        }
        // directory already applies mode, block list, identity, expiry and official ordering.
        self.directory(time, false)
            .regions
            .into_iter()
            .filter(|e| !e.is_self && e.listed && e.valid_until > time)
            .take(MAX_SITES)
            .collect()
    }

    // A queued second batch must respect policy changes during the first one.
    fn still_listed(&self, origin: &String, time: i64) -> bool {
        let disk = self.disk.read().unwrap();
        self.public_dns(time)
            && self.mode(&disk.owner) != Mode::Off
            && !disk.owner.settings.blocked_origins.contains(origin)
            && disk
                .peers
                .get(origin)
                .is_some_and(|p| p.active(origin, time))
    }

    async fn market_snapshot<F, Fut>(
        self: &Arc<Self>,
        clock: impl Fn() -> i64 + Send + Sync + Copy + 'static,
        fetch: F,
    ) -> Value
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Stock>> + Send + 'static,
    {
        let time = clock();
        let entries = self.market_sources(time);
        let mut done = {
            let mut cache = self.market.lock().unwrap();
            let snapshot = cache.snapshot(&entries, time);
            if entries.is_empty()
                || cache
                    .checked_at
                    .is_some_and(|at| (0..REFRESH).contains(&(time - at)))
            {
                return snapshot;
            }
            let cold = cache.checked_at.is_none();
            if cache.refreshing.is_none() {
                cache.refreshing = Some(watch::channel(()).0);
                let this = self.clone();
                tokio::spawn(async move {
                    let mut results = stream::iter(entries)
                        .map(|e| async {
                            let origin = e.origin;
                            if !this.still_listed(&origin, clock()) {
                                return None;
                            }
                            let stock = fetch(origin.clone()).await.ok()?;
                            Some((
                                origin,
                                Cached {
                                    peer_id: e.peer_id,
                                    at: clock(),
                                    stock,
                                },
                            ))
                        })
                        .buffer_unordered(CONCURRENCY);
                    let mut updates = Vec::new();
                    while let Some(result) = results.next().await {
                        if let Some((origin, site)) = result {
                            if cold {
                                this.market.lock().unwrap().sites.insert(origin, site);
                            } else {
                                updates.push((origin, site));
                            }
                        }
                    }
                    let mut cache = this.market.lock().unwrap();
                    cache.sites.extend(updates);
                    cache.checked_at = Some(clock());
                    cache.refreshing = None; // Dropping the sender wakes every cold reader.
                });
            }
            if !cold {
                return snapshot;
            }
            cache.refreshing.as_ref().unwrap().subscribe()
        };
        let _ = tokio::time::timeout(Duration::from_secs(4), done.changed()).await;
        let time = clock();
        let entries = self.market_sources(time);
        self.market.lock().unwrap().snapshot(&entries, time)
    }
}
