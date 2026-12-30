//! Potential supply before sellers can opt in. Only aggregate counts leave the Router.
use super::*;
use crate::{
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
    let c = s.store.conn.lock().await;
    let revision: i64 = c.query_row(
        "SELECT revision FROM token_market_settings WHERE id=1",
        [],
        |r| r.get(0),
    )?;
    let items = crate::store::matching_shares(&c, None, None)?;
    drop(c);
    Ok(Json(collect(&s.store, &items, &routes, revision, now())))
}

#[derive(Default)]
struct Model<'a> {
    prices: BTreeSet<String>,
    shares: BTreeSet<&'a str>,
    apis: BTreeSet<Api>,
}

#[derive(Default)]
struct Group<'a> {
    shares: BTreeSet<&'a str>,
    sellers: BTreeSet<&'a str>,
    apis: BTreeSet<Api>,
    models: BTreeMap<String, Model<'a>>,
}

fn collect(
    store: &AppStore,
    items: &[(String, Share)],
    routes: &HashMap<String, Option<String>>,
    revision: i64,
    ts: i64,
) -> Value {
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
            if let Some(issue) = supply::account_issue(v, expired, false) {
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
                let g = groups.entry(cap.supplier.as_str()).or_default();
                g.shares.insert(&s.share_id);
                g.sellers.insert(owner);
                g.apis.insert(api);
                let m = g.models.entry(model.to_owned()).or_default();
                m.shares.insert(&s.share_id);
                m.prices.insert(
                    crate::supplier_prices::provider_key(v, api.source(s))
                        .unwrap_or_else(|| cap.supplier.clone()),
                );
                m.apis.insert(api);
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
        pending_catalogs += usize::from(pending);
        custom += usize::from(verify);
        if !offered && !pending && !verify {
            *skipped.entry(reason).or_default() += 1;
        }
    }

    let catalog = store.pricing_catalog();
    let suppliers: Vec<_> = groups.into_iter().map(|(supplier, g)| {
        let mut rows: Vec<_> = g.models.into_iter().map(|(id, m)| {
            let price = m.prices.iter().filter_map(|s|catalog.supplier_price(s,&id,ts/1000).and_then(|p|pricing::tariff_model(p,ServiceTier::Standard).ok())).min_by_key(pricing::output);
            (id, m, price)
        }).collect();
        // Keep the map's model ID order within a tie.
        rows.sort_by_key(|(_, m, price)| (price.is_none(), std::cmp::Reverse(m.shares.len())));
        let truncated = rows.len() > LIMIT;
        let models: Vec<_> = rows.into_iter().take(LIMIT).map(|(model, m, price)| {
            json!({"model":model, "shares":m.shares.len(), "apis":m.apis, "price":price})
        }).collect();
        json!({"supplier":supplier, "apis":g.apis, "shares":g.shares.len(), "sellers":g.sellers.len(),
               "models":models, "truncated":truncated})
    }).collect();
    json!({"suppliers":suppliers, "pendingCatalogs":pending_catalogs, "custom":custom,
           "skipped":skipped, "revision":revision})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request_model_filter::{FilterMode, RequestModelFilter};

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

    fn read(store: &AppStore, shares: Vec<Share>) -> Value {
        let items = shares
            .into_iter()
            .map(|s| ("install".into(), s))
            .collect::<Vec<_>>();
        collect(
            store,
            &items,
            &[("online".into(), None)].into(),
            42,
            1_800_000_000_000,
        )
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
        let pending = read(&store, vec![pass.clone()]);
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
        let result = read(&store, vec![share("secret-fixed"), pass]);
        assert_eq!(result["revision"], 42);
        assert_eq!(result["pendingCatalogs"], 0);
        let group = &result["suppliers"][0];
        assert_eq!(group["supplier"], "codex_oauth");
        assert_eq!(group["shares"], 2);
        assert_eq!(group["sellers"], 2);
        assert_eq!(group["apis"], json!(["responses", "chat"]));
        let models = group["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["model"], MODEL);
        assert_eq!(models[0]["shares"], 2);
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

    #[test]
    fn counts_ineligible_and_custom_shares_once_across_apis() {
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
        let result = read(&store, vec![offline, free, personal, expired, old, custom]);
        assert_eq!(result["suppliers"], json!([]));
        assert_eq!(result["custom"], 1);
        assert_eq!(result["pendingCatalogs"], 0);
        assert_eq!(
            result["skipped"],
            json!({"offline":1,"free_share":2,"inactive":1,"upgrade_required":1})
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
        let result = read(&store, vec![pass]);
        let group = &result["suppliers"][0];
        assert_eq!(group["truncated"], true);
        assert_eq!(group["models"].as_array().unwrap().len(), 300);
        assert_eq!(group["models"][299]["model"], "model-299");
    }
}
