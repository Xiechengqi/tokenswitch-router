//! Gateway-only quota reads. Never fall back to the main connection.
use super::{AppStore, Connection, UserModelRouteResolution, params, share_read};
use crate::models::{
    ShareAppProvider, ShareAppProviders, ShareAppRuntimes, ShareUpstreamProvider,
    ShareUpstreamQuota,
};
use crate::scheduling_signals::expiry::{QuotaExpiry, quota_expiry};
use crate::share_market::{app_provider_candidates, app_runtime};
use chrono::Utc;
use hashlink::LinkedHashMap;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

pub(super) fn sources<'a>(
    runtimes: &'a ShareAppRuntimes,
    providers: &'a ShareAppProviders,
    app: &str,
    bound: Option<&str>,
) -> (
    Option<&'a ShareUpstreamProvider>,
    Option<&'a ShareAppProvider>,
) {
    (
        app_runtime(runtimes, app),
        bound.and_then(|id| {
            app_provider_candidates(providers, app)
                .iter()
                .find(|p| p.id == id)
        }),
    )
}

pub(super) fn quota<'a>(
    runtime: Option<&'a ShareUpstreamProvider>,
    provider: Option<&'a ShareAppProvider>,
) -> Option<&'a ShareUpstreamQuota> {
    runtime
        .and_then(|r| r.quota.as_ref())
        .or_else(|| provider?.quota.as_ref())
}

// One wildcard rule may see many model names. Only retain summaries of
// observed families, not request names or full provider metadata.
#[derive(Debug, Default)]
pub(crate) struct ByModel {
    common: QuotaExpiry,
    families: std::collections::BTreeMap<String, QuotaExpiry>,
}

impl ByModel {
    fn new(q: &ShareUpstreamQuota, now: chrono::DateTime<Utc>) -> Self {
        let common = quota_expiry(q, "*", now);
        let mut families = std::collections::BTreeMap::new();
        for tier in &q.tiers {
            if tier.scope.as_deref() == Some("model_family")
                && let Some(family) = tier.model_family.as_deref()
            {
                let name = family.trim().to_ascii_lowercase();
                families
                    .entry(name)
                    .or_insert_with(|| quota_expiry(q, family, now));
            }
        }
        Self { common, families }
    }

    pub(crate) fn get(&self, model: &str) -> QuotaExpiry {
        self.families
            .iter()
            .filter(|(name, _)| crate::scheduling_signals::matches_family(model, name))
            .max_by_key(|(name, _)| name.len())
            .map_or(self.common, |(_, score)| *score)
    }
}

type Scores = HashMap<String, ByModel>;
type Entry = (Instant, Arc<OnceCell<Arc<Scores>>>);

#[derive(Debug, Default)]
pub(crate) struct Cache(Mutex<LinkedHashMap<(String, u64), Entry>>);

impl Cache {
    pub(crate) async fn scores(
        &self,
        store: &AppStore,
        route: &UserModelRouteResolution,
        app: &str,
    ) -> Option<Arc<Scores>> {
        let key = (route.route_id.clone(), route.revision);
        let cell = {
            let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, cell)) = cache
                .get(&key)
                .filter(|(since, _)| since.elapsed() < Duration::from_secs(30))
            {
                cell.clone()
            } else {
                let cell = Arc::new(OnceCell::new());
                cache.insert(key, (Instant::now(), cell.clone()));
                if cache.len() > 1024 {
                    cache.pop_front();
                }
                cell
            }
        };
        let read = cell.get_or_try_init(|| async {
            let db = store.conn.clone();
            let permit = db.readers.clone().acquire_owned().await.map_err(|_| ())?;
            // Cache the whole rule. A restricted key may see a different subset.
            let ids: Vec<_> = std::iter::once(&route.target_share_id)
                .chain(route.candidates.iter().map(|c| &c.target_share_id))
                .collect();
            let ids = serde_json::to_string(&ids).map_err(|_| ())?;
            let app = app.to_owned();
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let reader = db.open_reader().ok_or(())?;
                load(&reader, &ids, &app).map(Arc::new).map_err(|_| ())
            })
            .await
            .map_err(|_| ())?
        });
        tokio::time::timeout(Duration::from_millis(200), read)
            .await
            .ok()?
            .ok()
            .cloned()
    }
}

fn load(conn: &Connection, ids: &str, app: &str) -> crate::db::Result<Scores> {
    let now = Utc::now();
    conn.prepare(
        "SELECT /* route expiry */ share_id,share_access_policy_version,bindings_json,
                   app_runtimes_json,app_providers_json
                   FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))",
    )?
    .query_map(params![ids], |row| {
        let id: String = row.get(0)?;
        let mut snapshot = share_read::Snapshot::new(&id, share_read::version(row, 1, &id)?);
        let bindings = share_read::bindings(&id, row.get(2)?).unwrap_or_default();
        let runtimes = snapshot.runtimes(row.get(3)?, false);
        let providers = snapshot.providers(row.get(4)?);
        let (runtime, provider) = sources(
            &runtimes,
            &providers,
            app,
            bindings.get(app).map(|s| s.trim()),
        );
        let score = quota(runtime, provider)
            .map(|q| ByModel::new(q, now))
            .unwrap_or_default();
        Ok((id, score))
    })?
    .collect()
}

/// The editor can change strategy or add a Share before saving. Reuse quota
/// already on the page, including for Shares outside the current queue.
pub(super) fn project(
    shares: &mut [crate::models::UserModelRoutingShareView],
    routes: &[crate::models::UserModelRouteView],
    now: chrono::DateTime<Utc>,
) {
    use crate::models::ModelRouteExpiry;
    let mut scores = vec![QuotaExpiry::default().key()];
    let mut views = Vec::new();
    for share in shares {
        for cap in &mut share.app_capabilities {
            let Some(q) = cap.quota.as_ref() else {
                continue;
            };
            let by_model = ByModel::new(q, now);
            let mut values = std::collections::BTreeMap::from([("*", by_model.common)]);
            if !by_model.families.is_empty() {
                for rule in routes
                    .iter()
                    .filter(|r| r.app_type == cap.app && r.requested_model != "*")
                {
                    let score = by_model.get(&rule.requested_model);
                    if score != by_model.common {
                        values.insert(&rule.requested_model, score);
                    }
                }
            }
            scores.extend(values.values().map(|score| score.key()));
            views.push((&mut cap.expiries, share.can_view_account_identity, values));
            if !share.can_view_account_identity {
                cap.quota = None;
            }
        }
    }
    scores.sort_unstable();
    scores.dedup();
    let position = |key| scores.partition_point(|k| *k < key) as i32;
    let unknown = position(QuotaExpiry::default().key());
    for (out, visible, values) in views {
        for (model, score) in values {
            out.insert(
                model.into(),
                ModelRouteExpiry {
                    known: score.at_ms.is_some(),
                    rank: position(score.key()) - unknown,
                    details: visible.then_some(score),
                },
            );
        }
    }
}
