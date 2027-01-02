use super::*;
use crate::models::ShareProviderModelPolicy;

#[derive(Default)]
pub(crate) struct GatewayModels {
    // Advertised name -> (Share, actual model on that Share).
    pub(crate) targets: BTreeMap<String, Vec<(String, String)>>,
    shares: HashMap<String, Binding>,
}

struct Binding {
    policy: Option<ShareProviderModelPolicy>,
    facts: Option<Arc<ModelFacts>>,
    methods: &'static [&'static str],
}

impl GatewayModels {
    pub(crate) fn capabilities(self) -> impl Iterator<Item = (String, Capabilities)> {
        self.targets.into_iter().map(move |(name, targets)| {
            let mut caps = Capabilities::default();
            for (id, actual) in targets {
                if let Some(model) = self.shares[&id]
                    .facts
                    .as_ref()
                    .and_then(|f| f.models.get(&actual))
                {
                    caps.merge(model);
                }
            }
            (name, caps)
        })
    }

    pub(crate) fn gemini(self) -> BTreeMap<String, BTreeSet<String>> {
        self.targets
            .into_iter()
            .map(|(name, targets)| {
                let methods = targets
                    .iter()
                    .flat_map(|(id, _)| self.shares[id].methods.iter().map(|m| (*m).to_owned()))
                    .collect();
                (name, methods)
            })
            .collect()
    }
}

impl AppStore {
    // Load backups in one batch and inspect each distinct Share once, even
    // when many exact rules point to the same provider.
    pub(in crate::store) fn gateway_models(
        &self,
        conn: &Connection,
        rules: &[LayerRule],
        email: &str,
        app: &str,
        key: Option<&UserApiTokenPrincipal>,
    ) -> Result<GatewayModels, AppError> {
        let mut catalog = GatewayModels::default();
        let exact: HashSet<_> = rules.iter().map(|r| r.requested_model.as_str()).collect();
        let mut routes = rules
            .iter()
            .map(|r| (r.id.clone(), vec![r.target_share_id.clone()]))
            .collect::<HashMap<_, _>>();
        let ids = json!(routes.keys().collect::<Vec<_>>()).to_string();
        for row in conn
            .prepare(
                "SELECT route_id,target_share_id FROM user_model_route_candidates
            WHERE route_id IN (SELECT value FROM json_each(?1)) ORDER BY priority",
            )?
            .query_map(params![ids], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
        {
            let (route, id) = row?;
            if let Some(targets) = routes.get_mut(&route) {
                targets.push(id);
            }
        }
        let shares = routes.values().flatten().collect::<HashSet<_>>();
        for id in shares {
            if key.is_some_and(|k| !k.allows(id))
                || !matches!(
                    inspect_model_route_target(conn, email, id, app)?,
                    ModelRouteTargetAccess::Eligible { .. }
                )
            {
                continue;
            }
            let methods = if app == "gemini" {
                let Some(binding) = gemini_binding(conn, id)? else {
                    continue;
                };
                binding.generation_methods()
            } else {
                &[]
            };
            let (installation, provider, policy) = model_filters::catalog_binding(conn, id, app)?;
            let facts = self.catalogs.facts(id, &installation, &provider, app);
            catalog.shares.insert(
                id.clone(),
                Binding {
                    policy,
                    facts,
                    methods,
                },
            );
        }
        for rule in rules {
            let wildcard = rule.requested_model == WILDCARD_REQUESTED_MODEL;
            let targets = &routes[&rule.id];
            if !wildcard
                && app != "gemini"
                && key.is_none_or(|k| k.share_ids.is_empty())
                && targets.iter().all(|id| !catalog.shares.contains_key(id))
            {
                // Preserve the user's own exact name when no target is currently reachable.
                catalog
                    .targets
                    .entry(rule.requested_model.clone())
                    .or_default();
            }
            for id in targets {
                let Some(binding) = catalog.shares.get(id) else {
                    continue;
                };
                let names = if wildcard {
                    conn.prepare("SELECT DISTINCT requested_model FROM share_model_health_slots
                        WHERE share_id=?1 AND app_type=?2 AND status IN ('success','degraded') AND requested_model!=''")?
                        .query_map(params![id, app], |r| r.get::<_,String>(0))?
                        .collect::<Result<Vec<_>,_>>()?.into_iter()
                        .filter(|name| !exact.contains(name.as_str())).collect()
                } else {
                    vec![rule.requested_model.clone()]
                };
                let filter = binding.policy.as_ref().and_then(|p| p.request_filter());
                for name in names {
                    if self.is_requested_model_blocked(id, app, &name)
                        || filter.is_some_and(|f| !f.allows(&name))
                    {
                        continue;
                    }
                    let actual = match &binding.policy {
                        Some(ShareProviderModelPolicy::Single { upstream_model }) => {
                            upstream_model.clone()
                        }
                        _ => name.clone(),
                    };
                    catalog
                        .targets
                        .entry(name)
                        .or_default()
                        .push((id.clone(), actual));
                }
            }
        }
        Ok(catalog)
    }
}
