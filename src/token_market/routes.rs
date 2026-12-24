//! Executable buyer endpoints. A provider profile identifies the executing
//! App, while the request path identifies the buyer's wire protocol.
use super::*;
use crate::models::{
    MarketSource, ShareAppProvider, ShareDescriptor as Share, ShareProviderModelPolicy as Policy,
};
use std::collections::BTreeMap;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Ord, PartialOrd, Hash,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Api {
    #[default]
    Responses,
    Messages,
    Chat,
    Gemini,
}
impl Api {
    pub const ALL: [Self; 4] = [Self::Responses, Self::Messages, Self::Chat, Self::Gemini];
    pub fn id(self) -> &'static str {
        match self {
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Chat => "chat",
            Self::Gemini => "gemini",
        }
    }
    pub fn app(self) -> &'static str {
        match self {
            Self::Responses | Self::Chat => "codex",
            Self::Messages => "claude",
            Self::Gemini => "gemini",
        }
    }
    pub fn path(self, model: &str, stream: bool) -> String {
        match self {
            Self::Responses => "/v1/responses".into(),
            Self::Messages => "/v1/messages".into(),
            Self::Chat => "/v1/chat/completions".into(),
            Self::Gemini => format!(
                "/v1beta/models/{model}:{}",
                if stream {
                    "streamGenerateContent?alt=sse"
                } else {
                    "generateContent"
                }
            ),
        }
    }
    pub fn source(self, s: &Share) -> Option<&MarketSource> {
        let x = s.market_source.as_ref()?;
        if x.profile.split_once('.')?.0 == self.app() {
            Some(x)
        } else {
            x.interfaces.get(self.app())
        }
    }
    pub fn provider(self, s: &Share) -> Option<&ShareAppProvider> {
        let app = self.app();
        let id = s.bindings.get(app)?;
        let mut it = match self {
            Self::Messages => &s.app_providers.claude,
            Self::Gemini => &s.app_providers.gemini,
            _ => &s.app_providers.codex,
        }
        .iter()
        .filter(|v| v.id == *id);
        let v = it.next()?;
        (it.next().is_none() && v.app == app).then_some(v)
    }
    pub fn enabled(self, s: &Share) -> bool {
        match self {
            Self::Messages => s.support.claude,
            Self::Gemini => s.support.gemini,
            _ => s.support.codex,
        }
    }
    // This lookup is also used to explain an unlisted Share. A match
    // alone is never sufficient for enrollment or dispatch.
    fn registered(self, s: &Share) -> Option<&'static Capability> {
        let x = self.source(s)?;
        let p = self.provider(s)?;
        let t = p.provider_type.as_deref()?;
        capabilities().iter().find(|r| {
            r.profile == x.profile
                && r.driver == x.driver
                && r.protocol == x.protocol
                && r.provider == t
                && r.apis.contains(&self)
                && p.id == x.provider
        })
    }
    pub(super) fn capability(self, s: &Share) -> Option<&'static Capability> {
        let r = self.registered(s)?;
        let x = self.source(s)?;
        if r.blocked.is_some()
            || x.version != Some(2)
            || x.binding.len() != 64
            || !x.binding.bytes().all(|b| b.is_ascii_hexdigit())
            || s.contract_version < 16
        {
            return None;
        }
        let signed = x
            .execution
            .as_ref()
            .map_or(r.legacy_apis.contains(&self), |proof| {
                proof.revision == r.revision
                    && proof.apis.len() <= r.apis.len()
                    && proof.apis.iter().any(|a| a == self.id())
                    && proof.apis.iter().enumerate().all(|(i, a)| {
                        !proof.apis[..i].contains(a) && r.apis.iter().any(|v| v.id() == a)
                    })
            });
        let policy = match self.provider(s)?.model_policy.as_ref()? {
            Policy::Single { .. } => "single",
            Policy::Passthrough { .. } => "passthrough",
        };
        (signed && r.policies.iter().any(|v| v == policy)).then_some(r)
    }
    pub(super) fn requires_receipt(self, s: &Share) -> bool {
        self.capability(s)
            .is_none_or(|rule| rule.metering.is_none() && !rule.legacy_apis.contains(&self))
    }
    /// The upstream reports no tokens, so the Router counts what it sent
    /// and received. A seller's own figure is never used here.
    pub(super) fn metered(self, s: &Share) -> bool {
        self.capability(s)
            .is_some_and(|rule| rule.metering.is_some())
    }
    pub(super) fn execution_problem(s: &Share) -> Option<&'static str> {
        let mut reason = None;
        for api in Self::ALL {
            if api.capability(s).is_some() {
                return None;
            }
            if let Some(r) = api.registered(s) {
                reason = Some(if r.blocked.is_some() {
                    "no_token_receipt"
                } else {
                    "upgrade_required"
                });
            }
        }
        reason
    }
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Copy, Clone)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Both,
    Single,
    Passthrough,
}
impl Mode {
    pub fn accepts(self, p: &Policy) -> bool {
        match p {
            Policy::Single { .. } => self != Self::Passthrough,
            Policy::Passthrough { .. } => self != Self::Single,
        }
    }
    fn allows(self, m: Self) -> bool {
        self == Self::Both || self == m
    }
}
pub(crate) type Rules = BTreeMap<String, BTreeMap<Api, Mode>>;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Capability {
    pub supplier: String,
    profile: String,
    driver: String,
    protocol: String,
    revision: u32,
    pub(super) legacy_apis: Vec<Api>,
    pub(super) blocked: Option<String>,
    metering: Option<String>,
    provider: String,
    apis: Vec<Api>,
    policies: Vec<String>,
}
pub(super) fn capabilities() -> &'static [Capability] {
    static ALL: std::sync::OnceLock<Vec<Capability>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../frontend/lib/generated/token-market-capabilities.json"
        ))
        .expect("verified capability list")
    })
}
pub fn available() -> Rules {
    collect_rules(capabilities().iter().filter(|c| c.blocked.is_none()))
}
fn collect_rules<'a>(entries: impl Iterator<Item = &'a Capability>) -> Rules {
    let mut rules = Rules::new();
    for x in entries {
        let mode = if x.policies.len() > 1 {
            Mode::Both
        } else if x.policies[0] == "single" {
            Mode::Single
        } else {
            Mode::Passthrough
        };
        for api in &x.apis {
            rules
                .entry(x.supplier.clone())
                .or_default()
                .entry(*api)
                .and_modify(|current| {
                    if *current != mode {
                        *current = Mode::Both;
                    }
                })
                .or_insert(mode);
        }
    }
    rules
}
pub(super) fn validate_subset(ids: &[&str], requested: &Rules, max: &Rules) -> Result<()> {
    for (supplier, apis) in requested {
        if !ids.contains(&supplier.as_str())
            || apis.iter().any(|(a, m)| {
                !max.get(supplier)
                    .and_then(|v| v.get(a))
                    .is_some_and(|v| v.allows(*m))
            })
        {
            return Err(invalid("unsupported supplier API or model policy"));
        }
    }
    Ok(())
}
pub(super) fn read(c: &Connection) -> Result<BTreeMap<String, Rules>> {
    let mut q = c.prepare("SELECT model,rules FROM token_market_api_rules")?;
    let mut rules = BTreeMap::new();
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (m, v) = row?;
        rules.insert(m, decode(&v)?);
    }
    Ok(rules)
}
pub(super) fn save(c: &Connection, rules: &Rules, products: &[supply::Product]) -> Result<()> {
    c.execute("DELETE FROM token_market_api_rules", [])?;
    let q = "INSERT INTO token_market_api_rules VALUES(?1,?2)";
    c.execute(q, params!["", encode(rules)?])?;
    for p in products {
        if !p.api_rules.is_empty() {
            c.execute(q, params![p.model, encode(&p.api_rules)?])?;
        }
    }
    Ok(())
}
/// Existing priced offers had only one buyer-facing protocol.
pub(super) fn defaults() -> Rules {
    collect_rules(
        capabilities()
            .iter()
            .filter(|c| c.legacy_apis.contains(&Api::Responses)),
    )
    .into_iter()
    .filter_map(|(id, v)| {
        v.get(&Api::Responses)
            .map(|m| (id, [(Api::Responses, *m)].into()))
    })
    .collect()
}
impl supply::Product {
    pub fn configure(&mut self, parent: &Rules) {
        self.effective.clear();
        for id in self.sources.keys() {
            if let Some(global) = parent.get(id) {
                let map = self.api_rules.get(id).unwrap_or(global);
                self.effective.insert(
                    id.clone(),
                    map.iter()
                        .filter_map(|(a, m)| {
                            global.get(a).filter(|v| v.allows(*m)).map(|_| (*a, *m))
                        })
                        .collect(),
                );
            }
        }
    }
    pub fn variant(&self, api: Api) -> Option<Self> {
        let mut product = self.clone();
        product.api = api;
        product
            .sources
            .retain(|id, _| self.effective.get(id).is_some_and(|v| v.contains_key(&api)));
        (!product.sources.is_empty()).then_some(product)
    }
    pub fn variants(&self) -> impl Iterator<Item = Self> + '_ {
        Api::ALL.into_iter().filter_map(|a| self.variant(a))
    }
    pub fn endpoints(&self) -> impl Iterator<Item = (&str, Self)> {
        self.by_supplier().flat_map(|(id, one)| {
            Api::ALL
                .into_iter()
                .filter_map(move |a| one.variant(a).map(|p| (id, p)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overrides_only_narrow_the_published_supplier_policy() {
        let catalog = available();
        let ids = ["codex_oauth", "gemini"];
        let parent:Rules=serde_json::from_value(json!({"codex_oauth":{"chat":"passthrough","responses":"both","messages":"single"},"gemini":{"gemini":"passthrough"}})).unwrap();
        validate_subset(&ids, &parent, &catalog).unwrap();
        for bad in [
            json!({"gemini":{"gemini":"single"}}),
            json!({"codex_oauth":{"chat":"both"}}),
            json!({"codex_oauth":{"gemini":"both"}}),
        ] {
            let rule = serde_json::from_value(bad).unwrap();
            assert!(validate_subset(&ids, &rule, &parent).is_err());
        }
        assert!(
            serde_json::from_value::<Rules>(json!({"codex_oauth":{"compact":"both"}})).is_err()
        );
        let mut p: supply::Product = serde_json::from_value(
            json!({"model":"a","priceKey":"a","sources":{"codex_oauth":null},"enabled":true,
            "apiRules":{"codex_oauth":{"responses":"single","chat":"passthrough"}}}),
        )
        .unwrap();
        p.configure(&parent);
        assert!(p.variant(Api::Messages).is_none());
        assert!(p.variant(Api::Chat).is_some());
        assert!(
            p.effective["codex_oauth"][&Api::Responses].accepts(&Policy::Single {
                upstream_model: "a".into()
            })
        );
        assert!(
            !p.effective["codex_oauth"][&Api::Chat].accepts(&Policy::Single {
                upstream_model: "a".into()
            })
        );
        p.configure(&Rules::new());
        assert_eq!(p.variants().count(), 0);
    }

    #[test]
    fn every_published_path_checks_signed_execution_and_binding() {
        use crate::models::MarketExecution;
        for r in capabilities() {
            for &api in &r.apis {
                let mut s: Share=serde_json::from_value(json!({"shareId":"a","shareName":"A","ownerEmail":"owner@example.test",
                    "subdomain":"a--b","capacityPoolId":"p","contractVersion":16,"appType":api.app(),"tokenLimit":-1,
                    "tokensUsed":0,"requestsCount":0,"shareStatus":"active","createdAt":"2026-01-01T00:00:00Z","expiresAt":"2099-01-01T00:00:00Z"})).unwrap();
                s.bindings.insert(api.app().into(), "installed".into());
                let p = ShareAppProvider {
                    app: api.app().into(),
                    id: "installed".into(),
                    enabled: true,
                    provider_type: Some(r.provider.clone()),
                    model_policy: Some(if r.policies.iter().any(|p| p == "single") {
                        Policy::Single {
                            upstream_model: "m".into(),
                        }
                    } else {
                        Policy::Passthrough {
                            request_filter: None,
                        }
                    }),
                    ..Default::default()
                };
                match api {
                    Api::Gemini => s.app_providers.gemini.push(p),
                    Api::Messages => s.app_providers.claude.push(p),
                    _ => s.app_providers.codex.push(p),
                }
                s.market_source = Some(MarketSource {
                    execution: None,
                    interfaces: Default::default(),
                    listing: None,
                    version: Some(2),
                    profile: r.profile.clone(),
                    driver: r.driver.clone(),
                    protocol: r.protocol.clone(),
                    provider: "installed".into(),
                    binding: "c".repeat(64),
                    consent: None,
                });
                assert_eq!(api.capability(&s).is_some(), r.legacy_apis.contains(&api));
                let proof = MarketExecution {
                    revision: r.revision,
                    apis: r.apis.iter().map(|a| a.id().to_string()).collect(),
                };
                s.market_source.as_mut().unwrap().execution = Some(proof.clone());
                if r.blocked.is_some() {
                    assert!(api.capability(&s).is_none());
                    assert_eq!(Api::execution_problem(&s), Some("no_token_receipt"));
                    continue;
                }
                assert_eq!(api.capability(&s).map(|x| &x.supplier), Some(&r.supplier));
                for bad in [
                    MarketExecution {
                        revision: r.revision + 1,
                        ..proof.clone()
                    },
                    MarketExecution {
                        apis: vec![],
                        ..proof.clone()
                    },
                    MarketExecution {
                        apis: vec![api.id().into(); 2],
                        ..proof.clone()
                    },
                    MarketExecution {
                        apis: vec![api.id().into(), "unknown".into()],
                        ..proof.clone()
                    },
                ] {
                    s.market_source.as_mut().unwrap().execution = Some(bad);
                    assert!(api.capability(&s).is_none());
                }
                s.market_source.as_mut().unwrap().execution = Some(proof);
                s.bindings.insert(api.app().into(), "other".into());
                assert!(api.capability(&s).is_none());
            }
        }
    }

    #[test]
    fn supported_drivers_are_scoped_to_the_actual_app() {
        for r in capabilities() {
            for api in &r.apis {
                assert_eq!(Some(api.app()), r.profile.split('.').next());
                assert!(!r.policies.is_empty());
                assert!(!r.protocol.is_empty());
                assert!(r.supplier != admission::VERIFIED || r.profile.ends_with(".custom_http"));
            }
        }
        let all = available();
        assert_eq!(all["devin_oauth"].len(), 3);
        assert_eq!(all["claude_oauth"], [(Api::Messages, Mode::Both)].into());
        assert_eq!(all["trae_raw_chat"][&Api::Chat], Mode::Passthrough);
        assert_eq!(all["muse_oauth"].len(), 4);
        assert_eq!(all["muse_web"].len(), 3);
        let metered = |id: &str| {
            capabilities()
                .iter()
                .any(|c| c.supplier == id && c.metering.is_some())
        };
        assert!(metered("muse_web") && !metered("muse_oauth"));
        assert!(!defaults().contains_key("github_copilot"));
    }
}
