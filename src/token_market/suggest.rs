//! Potential supply before sellers can opt in. Only aggregate counts leave the Router.
use super::*;
use crate::{
    metrics::{market_routes::ShareReplies, store::MetricsStore},
    model_pricing::ServiceTier,
    models::{ShareDescriptor as Share, ShareProviderModelPolicy as Policy},
    store::AppStore,
};
use axum::{Json, extract::State, http::HeaderMap};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const LIMIT: usize = 300;

pub(super) async fn list(State(s): State<crate::ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    control::reader(&s, &h, true).await?;
    let routes = s.proxy.active_route_connections().await;
    let (revision, items) = {
        let c = s.store.conn.lock().await;
        let revision: i64 = c.query_row(
            "SELECT revision FROM token_market_settings WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        let items = supply::workspace_shares(&c, None, None)?;
        (revision, items)
    };
    Ok(collect(
        &s.store,
        s.metrics.store(),
        &items,
        &routes,
        revision,
        now(),
    )
    .await)
}

#[derive(Default)]
struct Model<'a> {
    shares: BTreeMap<&'a str, Apps>,
    apis: BTreeSet<Api>,
}

#[derive(Default)]
struct Group<'a> {
    shares: BTreeSet<&'a str>,
    sellers: BTreeSet<&'a str>,
    apis: BTreeSet<Api>,
    models: BTreeMap<String, Model<'a>>,
}

// Responses and Chat can use one binding. A multi-app Share may also
// expose the same model through different suppliers.
#[derive(Default)]
struct Apps(BTreeSet<&'static str>);

impl Apps {
    fn add(&mut self, s: &Share, api: Api) {
        self.0.insert(api.app());
        if s.market_source
            .as_ref()
            .is_some_and(|v| v.interfaces.is_empty())
        {
            self.0.insert(""); // Older metrics without an app are unambiguous here.
        }
    }

    fn count(&self, replies: &ShareReplies, share: &str, model: &str) -> u64 {
        replies
            .get(share)
            .and_then(|models| models.get(model))
            .into_iter()
            .flatten()
            .filter(|(app, _)| self.0.contains(app.as_str()))
            .map(|(_, n)| n)
            .sum()
    }
}

fn visit_models(
    store: &AppStore,
    installation: &str,
    s: &Share,
    ts: i64,
    mut add_model: impl FnMut(&'static str, Api, &str),
) -> (bool, bool, Option<&'static str>) {
    // A Share may expose the same binding through several buyer APIs.
    let (mut offered, mut pending, mut verify) = (false, false, false);
    let mut reason = "binding_missing";
    for api in Api::ALL {
        let Some(cap) = api.capability(s) else {
            continue;
        };
        let Some(v) = api.provider(s).filter(|v| api.enabled(s) && v.enabled) else {
            continue;
        };
        let expired = v
            .subscription_expires_at
            .as_deref()
            .and_then(supply::date)
            .is_some_and(|end| end <= ts);
        if let Some(issue) = supply::account_issue(v, expired, ts) {
            reason = issue;
            continue;
        }
        if cap.supplier == admission::VERIFIED {
            verify = true;
            continue;
        }
        reason = "model_mismatch";
        let mut add = |model: &str| {
            if !control::valid_model_id(model)
                || (api == Api::Gemini && !request::gemini_model(model))
                || !supply::allowed(model, v)
                || store.is_requested_model_blocked(&s.share_id, api.app(), model)
            {
                return;
            }
            offered = true;
            add_model(cap.supplier.as_str(), api, model);
        };
        match &v.model_policy {
            Some(Policy::Single { upstream_model }) => add(upstream_model),
            Some(Policy::Passthrough { .. }) => {
                pending |= store
                    .catalogs
                    .with_market_catalog(
                        &s.share_id,
                        installation,
                        s.config_revision,
                        api.app(),
                        &v.id,
                        |models, _| models.iter().for_each(|m| add(m)),
                    )
                    .is_none();
            }
            None => {}
        }
    }
    (
        pending,
        verify,
        (!offered && !pending && !verify).then_some(reason),
    )
}

/// Only the seller's own unmatched Shares. Keep the full catalogs out of the response.
#[derive(Default)]
pub(super) struct WaitingModels(BTreeMap<String, BTreeMap<String, Apps>>);

impl WaitingModels {
    pub(super) fn add(&mut self, store: &AppStore, installation: &str, s: &Share, ts: i64) {
        let mut models = BTreeMap::<String, Apps>::new();
        let (pending, custom, skipped) =
            visit_models(store, installation, s, ts, |_, api, model| {
                models.entry(model.to_owned()).or_default().add(s, api);
            });
        if !custom && skipped.is_none() {
            if pending {
                models.clear(); // A partial catalog cannot give a reliable total.
            }
            self.0.insert(s.share_id.clone(), models);
        }
    }

    pub(super) async fn annotate(self, metrics: &MetricsStore, page: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        let ids = self
            .0
            .iter()
            .filter(|(_, models)| models.len() > 1)
            .map(|(id, _)| id.clone())
            .collect();
        let replies = metrics
            .share_replies(ids, page["serverNowMs"].as_i64().unwrap_or_default())
            .await
            .unwrap_or_default();
        for row in page["items"].as_array_mut().into_iter().flatten() {
            let id = row["shareId"].as_str().unwrap_or_default();
            if row["reason"] == "market_waiting"
                && let Some(models) = self.0.get(id)
            {
                let first = models
                    .iter()
                    .min_by_key(|(model, apps)| std::cmp::Reverse(apps.count(&replies, id, model)))
                    .map(|(model, _)| model);
                row["unlistedModels"] = json!({"first":first, "count":models.len()});
            }
        }
    }
}

async fn collect(
    store: &AppStore,
    metrics: &MetricsStore,
    items: &[(String, Share)],
    routes: &HashMap<String, Option<String>>,
    revision: i64,
    ts: i64,
) -> Json<Value> {
    let mut groups = BTreeMap::<_, Group>::new();
    let mut skipped = BTreeMap::<_, usize>::new();
    let mut pending_catalogs = 0;
    let mut custom = 0;
    for (installation, s) in items {
        let deadline = supply::date(&s.expires_at).unwrap_or(i64::MAX);
        let issue = supply::share_issue(s, deadline, ts)
            .or_else(|| (!routes.contains_key(&s.subdomain)).then_some("offline"))
            .or_else(|| supply::quota_spent(s).then_some("quota"))
            .or_else(|| admission::waiting(s));
        if let Some(reason) = issue {
            *skipped.entry(reason).or_default() += 1;
            continue;
        }
        let Some(owner) = s.owner_email.as_deref() else {
            *skipped.entry("owner_missing").or_default() += 1;
            continue;
        };

        let (pending, verify, skipped_reason) =
            visit_models(store, installation, s, ts, |supplier, api, model| {
                let g = groups.entry(supplier).or_default();
                g.shares.insert(&s.share_id);
                g.sellers.insert(owner);
                g.apis.insert(api);
                let m = g.models.entry(model.to_owned()).or_default();
                m.shares.entry(&s.share_id).or_default().add(s, api);
                m.apis.insert(api);
            });
        pending_catalogs += usize::from(pending);
        custom += usize::from(verify);
        if let Some(reason) = skipped_reason {
            *skipped.entry(reason).or_default() += 1;
        }
    }

    let ids = groups
        .values()
        .flat_map(|g| g.shares.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let replies = metrics.share_replies(ids, ts).await.ok();
    let catalog = store.pricing_catalog();
    let suppliers: Vec<_> = groups.into_iter().map(|(supplier, g)| {
        let mut rows: Vec<_> = g.models.into_iter().map(|(id, m)| {
            let price = catalog.supplier_price(supplier,&id,ts/1000).and_then(|p|pricing::tariff_model(p,ServiceTier::Standard).ok());
            let requests = replies.as_ref().map(|counts| m.shares.iter()
                .map(|(share, apps)| apps.count(counts, share, &id)).sum::<u64>());
            (id, m, price, requests)
        }).collect();
        // Stable sort preserves the BTreeMap's model ID order within a tie.
        rows.sort_by_key(|(_, m, price, requests)| (price.is_none(), std::cmp::Reverse((*requests, m.shares.len()))));
        let truncated = rows.len() > LIMIT;
        let models: Vec<_> = rows.into_iter().take(LIMIT).map(|(model, m, price, requests)| {
            json!({"model":model, "shares":m.shares.len(), "apis":m.apis, "price":price, "requests7d":requests})
        }).collect();
        json!({"supplier":supplier, "apis":g.apis, "shares":g.shares.len(), "sellers":g.sellers.len(),
               "models":models, "truncated":truncated})
    }).collect();
    Json(
        json!({"suppliers":suppliers, "pendingCatalogs":pending_catalogs, "custom":custom,
           "skipped":skipped, "revision":revision}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_model_filter::{FilterMode, RequestModelFilter};

    use crate::test_support::TestDirectory;
    use axum::{http::StatusCode, response::IntoResponse};

    const TS: i64 = 1_800_000_000_000;
    const MODEL: &str = "gpt-6.3-astra";
    fn share(id: &str) -> Share {
        let mut s: Share = serde_json::from_value(json!({
            "shareId":id, "shareName":"Private name", "ownerEmail":"one@example.test",
            "subdomain":"online", "capacityPoolId":"pool", "contractVersion":16, "configRevision":1,
            "appType":"codex", "tokenLimit":-1, "tokensUsed":0, "requestsCount":0, "shareStatus":"active",
            "createdAt":"2026-01-01T00:00:00Z", "expiresAt":"2099-01-01T00:00:00Z",
            "bindings":{"codex":"provider"},
            "marketSource":{"version":2,"profile":"codex.openai_oauth","driver":"oauth.openai_codex",
                "provider":"provider","protocol":"open_ai_responses","binding":"a".repeat(64),
                "execution":{"revision":2,"apis":["responses","chat"]}}
        })).unwrap();
        s.support.codex = true;
        s.app_providers.codex.push(crate::models::ShareAppProvider {
            app: "codex".into(),
            id: "provider".into(),
            enabled: true,
            provider_type: Some("codex_oauth".into()),
            model_policy: Some(Policy::Single {
                upstream_model: MODEL.into(),
            }),
            ..Default::default()
        });
        s
    }

    async fn metrics(rows: &[(&str, &str, i64, &str)]) -> (TestDirectory, MetricsStore) {
        let dir = TestDirectory::new().unwrap();
        let metrics = MetricsStore::new(dir.path().join("metrics.db"), 30);
        metrics.init().await.unwrap();
        let c = rusqlite::Connection::open(metrics.path()).unwrap();
        for (i, &(share, model, days, outcome)) in rows.iter().enumerate() {
            c.execute(
                "INSERT INTO llm_request_metrics(timestamp, request_id, route_type, share_id, app_type,
                 requested_model, actual_model, status, terminal_outcome, request_kind)
                 VALUES (?1,?2,'direct',?3,'codex','client-alias',?4,
                    CASE WHEN ?5='upstream_error' THEN 'error' ELSE 'success' END,?5,'text')",
                rusqlite::params![TS / 1000 - days * 86400, i.to_string(), share, model, outcome],
            ).unwrap();
        }
        (dir, metrics)
    }

    async fn read(store: &AppStore, metrics: &MetricsStore, shares: Vec<Share>) -> Json<Value> {
        let items = shares
            .into_iter()
            .map(|s| ("install".into(), s))
            .collect::<Vec<_>>();
        collect(
            store,
            metrics,
            &items,
            &[("online".into(), None)].into(),
            42,
            TS,
        )
        .await
    }

    #[tokio::test]
    async fn combines_fixed_and_filtered_catalog_supply_without_disclosing_sellers() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        store.reload_pricing_catalog().await.unwrap();
        let mut pass = share("secret-pass");
        pass.owner_email = Some("two@example.test".into());
        pass.app_providers.codex[0].model_policy = Some(Policy::Passthrough {
            request_filter: Some(RequestModelFilter {
                mode: FilterMode::Denylist,
                models: vec!["denied".into()],
            }),
        });
        let (_dir, metrics) = metrics(&[
            ("secret-fixed", MODEL, 0, "success"),
            ("secret-pass", MODEL, 1, "success"),
            ("secret-pass", MODEL, 6, "success"),
            ("secret-pass", MODEL, 8, "success"),
            ("secret-pass", MODEL, 1, "upstream_error"),
            ("secret-pass", MODEL, 1, "not_inference"),
            ("secret-offline", MODEL, 1, "success"),
            ("secret-free", MODEL, 1, "success"),
            ("secret-other", MODEL, 1, "success"),
            ("secret-fixed", "gpt-6.3-astra-no-such-tariff", 1, "success"),
        ])
        .await;
        let pending = read(&store, &metrics, vec![pass.clone()]).await;
        assert_eq!(pending["pendingCatalogs"], 1);
        assert_eq!(pending["suppliers"], json!([]));

        store
            .catalogs
            .seed_market_catalog(
                "secret-pass",
                [
                    MODEL,
                    "denied",
                    "auto",
                    "bad id",
                    "gpt-6.3-astra-no-such-tariff",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            )
            .await;
        let mut offline = share("secret-offline");
        offline.subdomain = "gone".into();
        let mut free = share("secret-free");
        free.free_access = true;
        let mut other = share("secret-other");
        other.app_providers.codex[0].provider_type = Some("codebuddy_oauth".into());
        let source = other.market_source.as_mut().unwrap();
        source.profile = "codex.codebuddy_oauth".into();
        source.driver = "special.codebuddy_oauth".into();
        source.protocol = "special".into();
        source.execution.as_mut().unwrap().revision = 4;
        let result = read(
            &store,
            &metrics,
            vec![share("secret-fixed"), pass, offline, free, other],
        )
        .await;
        assert_eq!(result["revision"], 42);
        assert_eq!(result["pendingCatalogs"], 0);
        assert_eq!(result["suppliers"][0]["supplier"], "codebuddy_oauth");
        assert_eq!(result["suppliers"][0]["models"][0]["requests7d"], 1);
        let group = &result["suppliers"][1];
        assert_eq!(group["supplier"], "codex_oauth");
        assert_eq!(group["shares"], 2);
        assert_eq!(group["sellers"], 2);
        assert_eq!(group["apis"], json!(["responses", "chat"]));
        let models = group["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["model"], MODEL);
        assert_eq!(models[0]["shares"], 2);
        assert_eq!(models[0]["requests7d"], 3);
        assert_eq!(models[1]["requests7d"], 0);
        assert_eq!(models[0]["apis"], group["apis"]);
        assert!(models[0]["price"]["rates"]["standard/base"]["input"].is_string());
        assert_eq!(models[1]["model"], "gpt-6.3-astra-no-such-tariff");
        assert_eq!(models[1]["shares"], 1);
        assert_eq!(models[1].get("price"), Some(&Value::Null));
        let text = result.to_string();
        for private in [
            "secret-",
            "Private name",
            "@example.test",
            "ownerEmail",
            "shareId",
        ] {
            assert!(!text.contains(private));
        }
    }

    #[tokio::test]
    async fn counts_ineligible_and_custom_shares_once_across_apis() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let mut offline = share("offline");
        offline.subdomain = "gone".into();
        let mut free = share("free");
        free.free_access = true;
        let mut personal = share("personal");
        personal.personal_only = Some(true);
        let mut expired = share("expired");
        expired.expires_at = "2026-01-02T00:00:00Z".into();
        let mut old = share("old");
        old.contract_version = 15;
        let mut custom = share("custom");
        custom.app_providers.codex[0].provider_type = Some("codex".into());
        let source = custom.market_source.as_mut().unwrap();
        source.profile = "codex.custom_http".into();
        source.driver = "http.openai_responses".into();
        let (_dir, metrics) = metrics(&[]).await;
        let result = read(
            &store,
            &metrics,
            vec![offline, free, personal, expired, old, custom],
        )
        .await;
        assert_eq!(result["suppliers"], json!([]));
        assert_eq!(result["custom"], 1);
        assert_eq!(result["pendingCatalogs"], 0);
        assert_eq!(
            result["skipped"],
            json!({"offline":1,"free_share":1,"personal_only":1,"inactive":1,"upgrade_required":1})
        );
    }

    #[tokio::test]
    async fn caps_the_catalog_in_stable_order() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let mut pass = share("large");
        pass.app_providers.codex[0].model_policy = Some(Policy::Passthrough {
            request_filter: None,
        });
        store
            .catalogs
            .seed_market_catalog("large", (0..301).map(|n| format!("model-{n:03}")).collect())
            .await;
        let (_dir, metrics) = metrics(&[("large", "model-300", 0, "success")]).await;
        let result = read(&store, &metrics, vec![pass]).await;
        let group = &result["suppliers"][0];
        assert_eq!(group["truncated"], true);
        assert_eq!(group["models"].as_array().unwrap().len(), 300);
        assert_eq!(group["models"][0]["model"], "model-300");
        assert_eq!(group["models"][299]["model"], "model-298");
    }

    #[tokio::test]
    async fn price_then_replies_then_shares_then_id_and_only_own_models_for_seller() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        store.reload_pricing_catalog().await.unwrap();
        let mut pass = share("mine");
        pass.app_providers.codex[0].model_policy = Some(Policy::Passthrough {
            request_filter: None,
        });
        let mut fixed = share("another");
        fixed.app_providers.codex[0].model_policy = Some(Policy::Single {
            upstream_model: "y".into(),
        });
        let (_dir, metrics) = metrics(&[
            ("mine", "z", 1, "success"),
            ("mine", "not-offered", 0, "success"),
            ("another", "a", 0, "success"),
        ])
        .await;
        let mut pending = WaitingModels::default();
        pending.add(&store, "install", &pass, TS);
        let mut page =
            json!({"serverNowMs":TS, "items":[{"shareId":"mine","reason":"market_waiting"}]});
        pending.annotate(&metrics, &mut page).await;
        assert_eq!(
            page["items"][0]["unlistedModels"],
            json!({"first":null,"count":0})
        );

        store
            .catalogs
            .seed_market_catalog(
                "mine",
                [MODEL, "a", "b", "y", "z"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            )
            .await;
        let mut waiting = WaitingModels::default();
        waiting.add(&store, "install", &pass, TS);
        waiting.annotate(&metrics, &mut page).await;
        assert_eq!(
            page["items"][0]["unlistedModels"],
            json!({"first":"z","count":5})
        );
        let result = read(&store, &metrics, vec![pass, fixed]).await;
        let models = result["suppliers"][0]["models"].as_array().unwrap();
        let ids: Vec<_> = models
            .iter()
            .map(|m| m["model"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [MODEL, "z", "y", "a", "b"]);
    }

    #[tokio::test]
    async fn reply_counts_are_read_once_per_set_of_shares() {
        let (_dir, metrics) = metrics(&[("a", "m", 0, "success"), ("b", "m", 0, "success")]).await;
        let count = |ids: &[&str]| {
            let ids = ids.iter().map(|id| id.to_string()).collect();
            let metrics = &metrics;
            async move { metrics.share_replies(ids, TS).await.map(|c| c.len()).ok() }
        };
        assert_eq!(count(&["a"]).await, Some(1));
        rusqlite::Connection::open(metrics.path())
            .unwrap()
            .execute("DELETE FROM llm_request_metrics", [])
            .unwrap();
        // The selling page polls: same Shares, no second read. Another set is read.
        assert_eq!(count(&["a"]).await, Some(1));
        assert_eq!(count(&["a", "b"]).await, Some(0));
    }

    #[tokio::test]
    async fn unavailable_metrics_still_return_ok_with_unknown_counts() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let dir = TestDirectory::new().unwrap();
        let broken = MetricsStore::new(dir.path().to_path_buf(), 7); // a directory cannot be opened as SQLite
        let result = read(&store, &broken, vec![share("mine")]).await;
        let model = &result["suppliers"][0]["models"][0];
        assert_eq!(model["model"], MODEL);
        assert_eq!(model.get("requests7d"), Some(&Value::Null));
        assert_eq!(result.into_response().status(), StatusCode::OK);
    }
}
