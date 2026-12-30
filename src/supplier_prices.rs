//! Billing identity only. Neither Client discovery nor a price grants market admission.
use crate::db::{Connection, OptionalExtension, params};
use crate::error::AppError;
use crate::models::{MarketSource, ShareAppProvider, ShareAppProviders};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

mod client;
pub(crate) mod quota;
pub(crate) mod usage;
pub(crate) use client::run;
pub(crate) mod admin;

type Result<T> = std::result::Result<T, AppError>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Family {
    family_id: String,
}
fn families() -> &'static BTreeMap<String, Family> {
    static ALL: OnceLock<BTreeMap<String, Family>> = OnceLock::new();
    ALL.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../frontend/lib/generated/token-market-suppliers.json"
        ))
        .expect("checked Token Market families")
    })
}

pub(crate) fn market_key(id: &str) -> &str {
    if id == "router_verified" {
        "custom_http"
    } else {
        id
    }
}

fn short(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b)))
    .then_some(value)
}
fn family_key(id: &str) -> Option<&str> {
    let name = id.split_once('.').map_or(id, |(_, name)| name);
    if name == "google_api_key" {
        return Some("gemini");
    }
    if name == "custom_http" {
        return Some("custom_http");
    }
    if let Some((id, _)) = families()
        .iter()
        .find(|(_, f)| f.family_id.strip_prefix("family.") == Some(name))
    {
        return Some(market_key(id));
    }
    short(name).map(market_key)
}

pub(crate) fn valid_supplier(key: &str) -> bool {
    let (name, site) = key
        .split_once('@')
        .map_or((key, None), |(a, b)| (a, Some(b)));
    short(name).is_some() && name != "router_verified" && matches!(site, None | Some("cn" | "intl"))
}
pub(crate) fn model_key(raw: &str) -> Option<String> {
    let key = raw.trim().to_ascii_lowercase();
    (crate::share_value_pricing::valid_model_key(&key)
        && !key.contains('*')
        && !key.chars().any(char::is_whitespace))
    .then_some(key)
}
fn with_site(key: &str, site: Option<&str>) -> String {
    match site {
        Some(site @ ("cn" | "intl")) if key != "custom_http" => format!("{key}@{site}"),
        _ => key.to_string(),
    }
}

pub(crate) fn provider_key(p: &ShareAppProvider, source: Option<&MarketSource>) -> Option<String> {
    let source = source.filter(|s| s.provider == p.id);
    let key = source
        .and_then(|s| family_key(&s.profile))
        .or_else(|| {
            p.provider_identity
                .as_ref()
                .and_then(|i| family_key(&i.family_id))
        })
        .or_else(|| {
            source
                .and_then(|s| s.driver.strip_prefix("special."))
                .and_then(|d| match d {
                    "kiro" => Some("kiro_oauth"),
                    "amazon_q" => Some("amazon_q_oauth"),
                    "copilot" => Some("github_copilot"),
                    _ => short(d),
                })
        })
        .or_else(|| p.provider_type.as_deref().and_then(short).map(market_key))?;
    // Only explicit site evidence. Never infer the site from a model or account name.
    let site = if matches!(key, "qoder_cosy" | "codebuddy_oauth" | "workbuddy_oauth") {
        let url = p
            .api_url
            .as_deref()
            .and_then(|v| reqwest::Url::parse(v).ok());
        let host = url.as_ref().and_then(|u| u.host_str()).unwrap_or_default();
        let domain = |d: &str| host == d || host.strip_suffix(d).is_some_and(|v| v.ends_with('.'));
        if domain("qoder.com") || domain("codebuddy.ai") || domain("codebuddy.com") {
            Some("intl")
        } else if domain("qoder.cn")
            || domain("codebuddy.cn")
            || domain("codebuddy.tencent.com")
            || domain("workbuddy.cn")
        {
            Some("cn")
        } else {
            None
        }
    } else {
        None
    };
    Some(with_site(key, site))
}

#[derive(Default)]
pub(crate) struct Bindings {
    pub apps: BTreeMap<String, (String, ShareAppProvider)>,
}
impl Bindings {
    pub(crate) fn get(&self, app: &str) -> Option<&str> {
        self.apps.get(app).map(|(s, _)| s.as_str())
    }
    fn parse(row: &crate::db::Row<'_>) -> crate::db::Result<Self> {
        let mut bindings: BTreeMap<String, String> =
            serde_json::from_str(&row.get::<_, String>(0)?).unwrap_or_default();
        if bindings.is_empty()
            && let Some(id) = row.get::<_, Option<String>>(4)?
        {
            bindings.insert(row.get(3)?, id);
        }
        let providers: ShareAppProviders =
            serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default();
        let market: Option<MarketSource> = row
            .get::<_, Option<String>>(2)?
            .and_then(|s| serde_json::from_str(&s).ok());
        let mut result = Self::default();
        for (app, list) in [
            ("claude", providers.claude),
            ("codex", providers.codex),
            ("gemini", providers.gemini),
        ] {
            let Some(id) = bindings.get(app) else {
                continue;
            };
            let mut matched = list.into_iter().filter(|p| p.app == app && &p.id == id);
            let Some(provider) = matched.next() else {
                continue;
            };
            let source = market.as_ref().and_then(|m| {
                if m.profile.split('.').next() == Some(app) {
                    Some(m)
                } else {
                    m.interfaces.get(app)
                }
            });
            if matched.next().is_none()
                && let Some(key) = provider_key(&provider, source)
            {
                result.apps.insert(app.into(), (key, provider));
            }
        }
        Ok(result)
    }
    const SELECT: &'static str = "SELECT coalesce(bindings_json,'{}'),coalesce(app_providers_json,'{}'),market_source_json,app_type,provider_id,installation_id,share_id FROM shares";
    pub(crate) fn share(c: &Connection, share: &str) -> Result<Self> {
        Ok(c.query_row(
            &format!("{} WHERE share_id=?1", Self::SELECT),
            params![share],
            Self::parse,
        )
        .optional()?
        .unwrap_or_default())
    }
    // Token Market permissions stay on the registered short id. Only the
    // pricing lookup can refine it with an observed site.
    pub(crate) fn market_sites(
        c: &Connection,
    ) -> Result<std::sync::Arc<BTreeMap<String, std::collections::BTreeSet<String>>>> {
        let mut sites = BTreeMap::<String, std::collections::BTreeSet<String>>::new();
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM supplier_model_prices WHERE instr(supplier,'@')>0)",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            let mut q = c.prepare(&format!(
                "{} WHERE market_source_json IS NOT NULL AND share_status='active'",
                Self::SELECT
            ))?;
            for row in q.query_map([], Self::parse)? {
                for (key, _) in row?.apps.into_values() {
                    let id = key.split('@').next().unwrap_or_default();
                    if matches!(id, "codebuddy_oauth" | "workbuddy_oauth" | "qoder_cosy") {
                        sites.entry(id.into()).or_default().insert(key);
                    }
                }
            }
        }
        Ok(std::sync::Arc::new(sites))
    }
    pub(crate) fn all(c: &Connection) -> Result<Vec<(String, String, Self)>> {
        Ok(c.prepare(Self::SELECT)?
            .query_map([], |r| Ok((r.get(5)?, r.get(6)?, Self::parse(r)?)))?
            .collect::<crate::db::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        AppStore,
        tests::{insert_installation, insert_share, test_share_request_log_entry},
        upsert_share_request_log_tx,
    };
    use serde_json::json;
    #[test]
    fn coding_plans_use_profile_or_family_and_never_the_shared_claude_driver() {
        let provider = ShareAppProvider {
            id: "p".into(),
            app: "claude".into(),
            provider_type: Some("claude".into()),
            ..Default::default()
        };
        for name in [
            "minimax_cn",
            "bailian_coding_plan_global",
            "xiaomi_mimo_token_plan_sgp",
            "custom_http",
        ] {
            let source:MarketSource=serde_json::from_value(json!({"profile":format!("claude.{name}"),"driver":"http.anthropic_messages","protocol":"messages","binding":"b","provider":"p"})).unwrap();
            assert_eq!(
                provider_key(&provider, Some(&source)).as_deref(),
                Some(name)
            );
        }
        let p=ShareAppProvider{provider_identity:Some(serde_json::from_value(json!({"schemaVersion":1,"familyId":"family.qoder_cosy","category":"oauth","displayName":"Qoder","catalogVersion":"1","revision":1})).unwrap()),api_url:Some("https://api.qoder.com/".into()),..provider};
        assert_eq!(provider_key(&p, None).as_deref(), Some("qoder_cosy@intl"));
        assert_eq!(family_key("family.openai_oauth"), Some("codex_oauth"));
        assert_eq!(market_key("router_verified"), "custom_http");
    }
    #[tokio::test]
    async fn duplicate_and_revised_receipts_use_the_bound_app_once() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        insert_installation(&store, "i").await;
        insert_share(&store, "i", "s", "supplier-usage", "active").await;
        let now = chrono::Utc::now().timestamp();
        let mut log = test_share_request_log_entry("r90", "s", now);
        log.provider_id = "provider-test".into();
        log.actual_model = "  Test-Name  ".into();
        {
            let c = store.conn.lock().await;
            c.execute("UPDATE shares SET app_providers_json=?1 WHERE share_id='s'",params![json!({"codex":[{"id":"provider-test","app":"codex","name":"test","providerType":"kiro_oauth"}]}).to_string()]).unwrap();
            for _ in 0..2 {
                upsert_share_request_log_tx(&c, "i", log.clone()).unwrap();
            }
            assert_eq!(
                usage::recent(&c, now).unwrap(),
                vec![("kiro_oauth".into(), "test-name".into(), 1)]
            );
            log.usage_revision += 1;
            log.actual_model = "corrected".into();
            upsert_share_request_log_tx(&c, "i", log).unwrap();
        }
        usage::maintain(&store).await.unwrap();
        assert_eq!(
            usage::recent(&*store.conn.lock().await, now).unwrap(),
            vec![("kiro_oauth".into(), "corrected".into(), 1)]
        );
    }
}
