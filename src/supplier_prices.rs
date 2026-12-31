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
// The Claude profile and older provider fallbacks can both name this key.
fn short_supplier(name: &str) -> Option<&str> {
    match name {
        "official_oauth" => Some("claude_oauth"),
        _ => short(name),
    }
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
    short_supplier(name).map(market_key)
}

pub(crate) fn valid_supplier(key: &str) -> bool {
    short(key).is_some() && !matches!(key, "router_verified" | "official_oauth")
}
pub(crate) fn model_key(raw: &str) -> Option<String> {
    let key = raw.trim().to_ascii_lowercase();
    (crate::share_value_pricing::valid_model_key(&key)
        && !key.contains('*')
        && !key.chars().any(char::is_whitespace))
    .then_some(key)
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
                    _ => short_supplier(d),
                })
        })
        .or_else(|| {
            p.provider_type
                .as_deref()
                .and_then(short_supplier)
                .map(market_key)
        })?;
    Some(key.into())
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
        Ok(c.batch_row(
            crate::db::By::Share,
            &format!(
                "SELECT *,share_id FROM ({}) WHERE share_id IN (SELECT value FROM json_each(?1))",
                Self::SELECT
            ),
            params![share],
            Self::parse,
        )
        .optional()?
        .unwrap_or_default())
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
    fn client_profiles_match_families_and_market_suppliers() {
        let clients: serde_json::Value = serde_json::from_str(include_str!(
            "../frontend/lib/generated/agent-client-compatibility.json"
        ))
        .unwrap();
        for surface in clients["surfaces"].as_array().unwrap() {
            let profile = surface["profileId"].as_str().unwrap();
            let family = surface["familyId"].as_str().unwrap();
            assert_eq!(
                family_key(profile).unwrap(),
                family_key(family).unwrap(),
                "{profile}"
            );
        }
        let capabilities: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../frontend/lib/generated/token-market-capabilities.json"
        ))
        .unwrap();
        for capability in capabilities {
            let profile = capability["profile"].as_str().unwrap();
            let supplier = capability["supplier"].as_str().unwrap();
            assert_eq!(family_key(profile), Some(market_key(supplier)), "{profile}");
        }
    }

    #[test]
    fn legacy_claude_provider_cannot_reintroduce_a_price_key() {
        let provider = ShareAppProvider {
            app: "claude".into(),
            provider_type: Some("official_oauth".into()),
            ..Default::default()
        };
        assert_eq!(
            provider_key(&provider, None).as_deref(),
            Some("claude_oauth")
        );
        assert!(!valid_supplier("official_oauth"));
        assert!(valid_supplier("claude_oauth"));
    }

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
        assert_eq!(provider_key(&p, None).as_deref(), Some("qoder_cosy"));
        assert!(!valid_supplier("qoder_cosy@intl"));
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
