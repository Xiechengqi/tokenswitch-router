//! Independent v1/v2 publication. A signed fetch is the installation's
//! explicit declaration that it understands resource tariffs.
use super::*;
mod codex;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ClaudeDefaults {
    pub enabled: bool,
    pub web_search: String,
}
impl Default for ClaudeDefaults {
    fn default() -> Self {
        Self {
            enabled: true,
            web_search: "10000000000".into(),
        }
    }
}

use crate::share_value_pricing::{
    ContextInputBasis, ExecutionModelPrice, RESOURCE_TARIFF_POLICY, validate_resource_rates,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HostedToolVerification {
    pub model: String,
    pub resource: String,
    pub binding: String,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ResourcePriceSettings {
    pub models: BTreeMap<String, BTreeMap<String, String>>,
    pub exact_aliases: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosted_tool_verifications: Vec<HostedToolVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_defaults: Option<codex::CodexDefaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_defaults: Option<ClaudeDefaults>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ResourcePriceEdit {
    pub expected_revision: u64,
    pub settings: ResourcePriceSettings,
}
pub(super) fn resource_settings(
    conn: &Connection,
) -> Result<(u64, ResourcePriceSettings), AppError> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT revision,payload_json FROM resource_price_catalog WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_error)?;
    match row {
        Some((revision, json)) => Ok((
            u64::try_from(revision).map_err(db_error)?,
            serde_json::from_str(&json).map_err(db_error)?,
        )),
        None => Ok((0, ResourcePriceSettings::default())),
    }
}
fn overlay(
    snapshot: &mut PricingSnapshot,
    settings: &ResourcePriceSettings,
    resources: bool,
) -> Result<(), AppError> {
    if settings.models.len() > 10_000 || settings.exact_aliases.len() > 40_000 {
        return Err(AppError::BadRequest(
            "too many model prices or mappings".into(),
        ));
    }
    if resources {
        if settings.hosted_tool_verifications.len() > 4096
            || settings
                .models
                .values()
                .flat_map(|r| r.keys())
                .any(|k| k.contains("/codex-verified-v1/") || k.contains("/codex-bounded-v1/"))
        {
            return Err(AppError::BadRequest(
                "invalid hosted tool verification metadata".into(),
            ));
        }
        snapshot.schema_version = 2;
        snapshot.tariff_policy_id = RESOURCE_TARIFF_POLICY.into();
        for (model, rates) in &settings.models {
            validate_resource_rates(rates).map_err(|e| AppError::BadRequest(e.to_string()))?;
            if rates.is_empty() {
                return Err(AppError::BadRequest(
                    "resource model requires an explicit price".into(),
                ));
            }
            snapshot
                .models
                .entry(model.clone())
                .or_insert_with(|| ExecutionModelPrice {
                    context_input_basis: ContextInputBasis::RawInput,
                    long_context_threshold: None,
                    long_context_inclusive: false,
                    rates: BTreeMap::new(),
                    resources: BTreeMap::new(),
                })
                .resources = rates.clone();
        }
        // These reserved zero-valued keys carry verification in the existing
        // signed v2 wire format. They are never requested as billable dimensions.
        for v in &settings.hosted_tool_verifications {
            use sha2::{Digest, Sha256};
            let model = snapshot
                .models
                .get_mut(&v.model)
                .ok_or_else(|| AppError::BadRequest("verification model is missing".into()))?;
            let mut parts = v.resource.split('/');
            let dimension = parts.next().unwrap_or_default();
            if !matches!(
                dimension,
                "image.output" | "tool.web_search" | "tool.file_search"
            ) || parts.next() != Some("codex-v1")
                || !matches!(
                    parts.next(),
                    Some("http" | "ws" | "images" | "images-bridge")
                )
                || parts.next().is_none()
                || !model.resources.get(&v.resource).is_some_and(|r| r != "0")
                || v.binding.len() != 64
                || !v
                    .binding
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(AppError::BadRequest("verification requires a scoped binding and an exact positive hosted tool price".into()));
            }
            let digest = hex::encode(Sha256::digest(format!("{}\n{}", v.binding, v.resource)));
            if model
                .resources
                .insert(
                    format!("{dimension}/codex-verified-v1/{digest}"),
                    "0".into(),
                )
                .is_some()
            {
                return Err(AppError::BadRequest(
                    "duplicate hosted tool verification".into(),
                ));
            }
        }
        codex::publish_defaults(snapshot, settings)?;
        let claude = settings.claude_defaults.clone().unwrap_or_default();
        if !matches!(unsigned_decimal(&claude.web_search), Ok(n) if n > 0 && n <= i128::from(i64::MAX))
        {
            return Err(AppError::BadRequest(
                "Claude search requires a positive integer picoUSD price".into(),
            ));
        }
        if claude.enabled {
            for (name, model) in &mut snapshot.models {
                // Keep legacy overrides (including zero) and full catalogs intact.
                if name.starts_with("claude-")
                    && !model.rates.is_empty()
                    && model.resources.len() < crate::share_value_pricing::MAX_RESOURCE_DIMENSIONS
                {
                    model
                        .resources
                        .entry("tool.web_search".into())
                        .or_insert_with(|| claude.web_search.clone());
                }
            }
        }
    }
    for (alias, target) in &settings.exact_aliases {
        if !snapshot.models.contains_key(target) {
            if resources {
                return Err(AppError::BadRequest(format!(
                    "pricing mapping target is missing: {target}"
                )));
            }
            continue;
        }
        if snapshot.models.contains_key(alias) {
            return Err(AppError::BadRequest(
                "a canonical model cannot be replaced by an alias".into(),
            ));
        }
        snapshot.exact_aliases.insert(alias.clone(), target.clone());
    }
    snapshot
        .canonical_json()
        .map(|_| ())
        .map_err(|e| AppError::BadRequest(e.to_string()))
}
pub(super) fn overlay_text_mappings(
    snapshot: &mut PricingSnapshot,
    settings: &ResourcePriceSettings,
) -> Result<(), AppError> {
    overlay(snapshot, settings, false)
}

pub(super) fn publish(conn: &Connection, now: i64) -> Result<(), AppError> {
    let Some((_, _, base_effective, json)) = read_settings_raw(conn)? else {
        return Ok(());
    };
    let mut snapshot: PricingSnapshot = serde_json::from_str(&json).map_err(db_error)?;
    let (_, settings) = resource_settings(conn)?;
    overlay(&mut snapshot, &settings, true)?;
    let json = snapshot.canonical_json().map_err(db_error)?;
    let revision = PricingSnapshot::revision_of_canonical_json(&json);
    let current = read_resource_settings_meta(conn)?;
    if current.revision.as_deref() == Some(&revision) {
        return Ok(());
    }
    let effective = base_effective.max(if current.revision.is_some() {
        now + PUBLISH_MIN_LEAD_MS
    } else {
        now
    });
    conn.execute("INSERT INTO share_value_pricing_snapshots VALUES(?1,?2,?3,'resource-prices',?4)
        ON CONFLICT(revision) DO UPDATE SET payload_json=excluded.payload_json WHERE share_value_pricing_snapshots.payload_json='{}'",params![revision,json,effective,now]).map_err(db_error)?;
    conn.execute(
        "INSERT OR IGNORE INTO share_value_resource_pricing_revisions(revision) VALUES(?1)",
        params![revision],
    )
    .map_err(db_error)?;
    conn.execute(
        "INSERT INTO share_value_resource_pricing_config VALUES(1,?1,?2)
        ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision,version=excluded.version",
        params![
            revision,
            current
                .version
                .checked_add(1)
                .ok_or_else(|| db_error("resource price version exhausted"))?
        ],
    )
    .map_err(db_error)?;
    Ok(())
}
pub(super) fn read_resource_settings_meta(conn: &Connection) -> Result<SettingsMeta, AppError> {
    let row = read_resource_settings_raw(conn)?;
    Ok(match row {
        Some((version, revision, at, _)) => SettingsMeta {
            version,
            revision: Some(revision),
            effective_from_ms: Some(at),
        },
        None => SettingsMeta {
            version: 0,
            revision: None,
            effective_from_ms: None,
        },
    })
}
pub(super) fn read_resource_settings_raw(conn: &Connection) -> Result<RawSettings, AppError> {
    conn.query_row("SELECT c.version,s.revision,s.effective_from_ms,s.payload_json FROM share_value_resource_pricing_config c JOIN share_value_pricing_snapshots s ON s.revision=c.revision WHERE c.singleton=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_error)
}
pub(super) fn installation_supports_resources(
    conn: &Connection,
    id: &str,
) -> Result<bool, AppError> {
    Ok(conn
        .query_row(
            "SELECT resources FROM installation_value_capabilities WHERE installation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_error)?
        .unwrap_or(false))
}
pub(super) fn installation_meta(conn: &Connection, id: &str) -> Result<SettingsMeta, AppError> {
    super::owner_prices::installation_tariff_meta(
        conn,
        id,
        installation_supports_resources(conn, id)?,
    )
}
impl AppStore {
    pub(crate) async fn resource_price_settings(&self) -> Result<Value, AppError> {
        let conn = self.conn.lock().await;
        let (revision, mut settings) = resource_settings(&conn)?;
        settings.codex_defaults = Some(settings.effective_codex_defaults());
        settings
            .claude_defaults
            .get_or_insert_with(Default::default);
        let tariff = read_resource_settings_meta(&conn)?;
        Ok(
            serde_json::json!({"revision":revision,"settings":settings,"recommendedCodexDefaults":codex::CodexDefaults::default(),"recommendedClaudeDefaults":ClaudeDefaults::default(),"pricingRevision":tariff.revision,"effectiveFromMs":tariff.effective_from_ms}),
        )
    }
    pub(crate) async fn edit_resource_prices(
        &self,
        mut input: ResourcePriceEdit,
        actor: &str,
    ) -> Result<Value, AppError> {
        if input.settings.codex_defaults.is_none() || input.settings.claude_defaults.is_none() {
            // A client predating this setting cannot reset an owner's prices
            // or undo an explicit opt-out. The transaction below still checks CAS.
            let conn = self.conn.lock().await;
            let (revision, previous) = resource_settings(&conn)?;
            if revision != input.expected_revision {
                return Err(AppError::Conflict(
                    "resource prices changed; reload before saving".into(),
                ));
            }
            let mut defaults = previous.effective_codex_defaults();
            if previous.codex_defaults.is_none() {
                defaults.enabled &= input.settings.effective_codex_defaults().enabled;
            }
            input.settings.codex_defaults.get_or_insert(defaults);
            if input.settings.claude_defaults.is_none() {
                input.settings.claude_defaults = previous.claude_defaults;
            }
        }
        let json = serde_json::to_string(&input.settings).map_err(db_error)?;
        if json.len() > 1024 * 1024 {
            return Err(AppError::BadRequest(
                "resource price document is too large".into(),
            ));
        }
        // Derive from the authoritative catalog, never from a previous
        // overlay. Removing or retargeting an alias must be atomic in v1/v2.
        let catalog = self.pricing_catalog();
        if catalog.is_empty() {
            return Err(AppError::Conflict("publish text model prices first".into()));
        }
        let catalog_revision = catalog.revision().to_string();
        let now = Utc::now().timestamp_millis();
        use crate::supplier_prices::quota;
        let inputs = quota::Inputs::read(&*self.conn.lock().await)?;
        let bindings = inputs.version();
        let mappings = input.settings.exact_aliases.clone();
        let (mut text, overlays) = tokio::task::spawn_blocking(move || {
            let mut text = catalog.execution_snapshot(now / 1000).map_err(db_error)?;
            let plan = inputs.derive(&catalog, now / 1000, &mappings);
            let overlays = plan.serialize()?;
            quota::apply(&mut text, plan.global);
            Ok::<_, AppError>((text, overlays))
        })
        .await
        .map_err(db_error)??;
        overlay_text_mappings(&mut text, &input.settings)?;
        let text_json = text.canonical_json().map_err(db_error)?;
        let text_revision = PricingSnapshot::revision_of_canonical_json(&text_json);
        let mut resources = text;
        overlay(&mut resources, &input.settings, true)?;
        {
            let conn = self.conn.lock().await;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_error)?;
            if self.pricing_catalog().revision() != catalog_revision
                || quota::version(&tx)? != bindings
            {
                return Err(AppError::Conflict(
                    "model prices changed; reload before saving".into(),
                ));
            }
            let (revision, _) = resource_settings(&tx)?;
            if revision != input.expected_revision {
                return Err(AppError::Conflict(
                    "resource prices changed; reload before saving".into(),
                ));
            }
            let next = revision
                .checked_add(1)
                .ok_or_else(|| db_error("price revision exhausted"))?;
            let current = read_settings_meta(&tx)?;
            if current.revision.as_deref() != Some(text_revision.as_str()) {
                let effective = if current.revision.is_some() {
                    now + PUBLISH_MIN_LEAD_MS
                } else {
                    now
                };
                tx.execute("INSERT INTO share_value_pricing_snapshots VALUES(?1,?2,?3,'resource-mappings',?4) ON CONFLICT(revision) DO UPDATE SET payload_json=excluded.payload_json WHERE share_value_pricing_snapshots.payload_json='{}'",params![text_revision,text_json,effective,now]).map_err(db_error)?;
                tx.execute("INSERT INTO share_value_pricing_config VALUES(1,?1,?2) ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision,version=excluded.version",params![text_revision,current.version.checked_add(1).ok_or_else(|| db_error("text price version exhausted"))?]).map_err(db_error)?;
            }
            tx.execute("INSERT INTO resource_price_catalog VALUES(1,?1,?2,?3) ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision,payload_json=excluded.payload_json,updated_at_ms=excluded.updated_at_ms",params![next,json,now]).map_err(db_error)?;
            tx.execute(
                "INSERT INTO resource_price_history VALUES(?1,?2,?3,?4)",
                params![next, json, actor, now],
            )
            .map_err(db_error)?;
            quota::publish(&tx, bindings, overlays)?;
            publish(&tx, now)?;
            // Owner-price overlays are re-derived by the sync below, off the lock.
            // Alias changes also affect text-only installations; force their
            // normal publication worker to derive v1 again.
            tx.execute("UPDATE share_value_pricing_publication SET published_catalog_revision=NULL WHERE singleton=1",[]).map_err(db_error)?;
            tx.commit().map_err(db_error)?;
        }
        self.sync_value_tariff_from_catalog().await?;
        self.resource_price_settings().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_fixture() -> PricingSnapshot {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/share-value-pricing-v1.json"
        ))
        .unwrap();
        let snapshot: PricingSnapshot =
            serde_json::from_value(fixture["snapshot"].clone()).unwrap();
        assert_eq!(
            snapshot.revision().unwrap(),
            fixture["revision"].as_str().unwrap()
        );
        assert!(!snapshot.canonical_json().unwrap().contains("\"resources\""));
        snapshot
    }

    #[test]
    fn claude_search_is_v2_only_and_respects_overrides_and_old_settings() {
        let mut base = text_fixture();
        let name = "claude-sonnet-test";
        base.models
            .insert(name.into(), base.models["text-model"].clone());
        let mut settings: ResourcePriceSettings =
            serde_json::from_value(serde_json::json!({"models":{},"exactAliases":{}})).unwrap();
        overlay_text_mappings(&mut base, &settings).unwrap();
        assert!(base.models[name].resources.is_empty());
        let publish = |settings: &ResourcePriceSettings| {
            let mut next = base.clone();
            overlay(&mut next, settings, true).unwrap();
            assert!(
                !next.models["text-model"]
                    .resources
                    .contains_key("tool.web_search")
            );
            next.models[name].resources.get("tool.web_search").cloned()
        };
        assert_eq!(publish(&settings).as_deref(), Some("10000000000"));
        settings.claude_defaults = Some(ClaudeDefaults {
            enabled: true,
            web_search: "123".into(),
        });
        assert_eq!(publish(&settings).as_deref(), Some("123"));
        settings.claude_defaults.as_mut().unwrap().enabled = false;
        assert_eq!(publish(&settings), None);
        settings.claude_defaults = None;
        settings.models.insert(
            name.into(),
            BTreeMap::from([("tool.web_search".into(), "0".into())]),
        );
        assert_eq!(publish(&settings).as_deref(), Some("0"));
    }

    #[test]
    fn bounded_codex_defaults_are_exact_and_only_published_on_v2() {
        let mut base = text_fixture();
        for name in [
            "gpt-6.2-sol",
            "gpt-6.3-astra",
            "gpt-5.6-luna",
            "gpt-5",
            "gpt-60",
        ] {
            base.models
                .insert(name.into(), base.models["text-model"].clone());
        }
        let mut settings = ResourcePriceSettings::default();
        let text_revision = base.revision().unwrap();
        overlay_text_mappings(&mut base, &settings).unwrap();
        assert_eq!(base.revision().unwrap(), text_revision);
        let mut snapshot = base.clone();
        overlay(&mut snapshot, &settings, true).unwrap();
        let direct = &snapshot.models["gpt-image-2"];
        assert!(direct.rates.is_empty());
        assert_eq!(direct.resources.len(), 10);
        assert_eq!(
            direct.resources["image.output/codex-v1/images/gpt-image-2/1024x1024/medium"],
            "200000000000"
        );
        let web = "tool.web_search/codex-v1/http/web_search";
        let marker = "tool.web_search/codex-bounded-v1/http/web_search";
        for name in ["gpt-6.2-sol", "gpt-6.3-astra", "gpt-5.6-luna", "gpt-5"] {
            let prices = &snapshot.models[name].resources;
            assert_eq!(prices.len(), 34);
            assert_eq!(prices[web], "30000000000");
            assert_eq!(prices[marker], "0");
            assert_eq!(
                prices["image.output/codex-v1/images-bridge/gpt-image-2/reference/low/mask"],
                "100000000000"
            );
            assert_eq!(
                prices["image.output/codex-bounded-v1/ws/gpt-image-2/1024x1024/medium"],
                "0"
            );
            assert!(
                !prices
                    .keys()
                    .any(|k| k.starts_with("tool.file_search")
                        || k.starts_with("tool.code_execution"))
            );
        }
        assert!(snapshot.models["text-model"].resources.is_empty());
        assert!(snapshot.models["gpt-60"].resources.is_empty());

        // Older, explicitly restricted prices stay restricted until opt-in.
        settings.models.insert(
            "gpt-6.2-sol".into(),
            BTreeMap::from([(web.into(), "1".into())]),
        );
        let mut legacy = base.clone();
        overlay(&mut legacy, &settings, true).unwrap();
        assert_eq!(legacy.models["gpt-6.2-sol"].resources.len(), 1);
        assert!(!legacy.models.contains_key("gpt-image-2"));
        settings.codex_defaults = Some(codex::CodexDefaults {
            web_search: "123".into(),
            ..Default::default()
        });
        for rate in ["1", "0"] {
            settings
                .models
                .get_mut("gpt-6.2-sol")
                .unwrap()
                .insert(web.into(), rate.into());
            let mut updated = base.clone();
            overlay(&mut updated, &settings, true).unwrap();
            let prices = &updated.models["gpt-6.2-sol"].resources;
            assert_eq!(prices[web], rate);
            assert!(!prices.contains_key(marker));
            assert_eq!(prices["tool.web_search/codex-v1/ws/web_search"], "123");
        }
        settings
            .models
            .get_mut("gpt-6.2-sol")
            .unwrap()
            .insert(marker.into(), "0".into());
        assert!(overlay(&mut base.clone(), &settings, true).is_err());
        settings.models.clear();
        settings.codex_defaults.as_mut().unwrap().enabled = false;
        let mut disabled = base.clone();
        overlay(&mut disabled, &settings, true).unwrap();
        assert!(!disabled.models.contains_key("gpt-image-2"));
        assert!(disabled.models["gpt-6.2-sol"].resources.is_empty());
        for invalid in ["0", "-1", "1.1", "9223372036854775808"] {
            settings.codex_defaults.as_mut().unwrap().web_search = invalid.into();
            assert!(overlay(&mut base.clone(), &settings, true).is_err());
        }
    }

    #[test]
    fn hosted_prices_and_binding_verification_publish_independently() {
        let resource = "tool.web_search/codex-v1/http/web_search";
        let binding = "a".repeat(64);
        let setting = HostedToolVerification {
            model: "text-model".into(),
            resource: resource.into(),
            binding,
        };
        let mut settings = ResourcePriceSettings {
            models: BTreeMap::from([(
                "text-model".into(),
                BTreeMap::from([(resource.into(), "10000000000".into())]),
            )]),
            ..Default::default()
        };
        let mut snapshot = text_fixture();
        overlay(&mut snapshot, &settings, true).unwrap();
        let marker = "tool.web_search/codex-verified-v1/b44bd4059dfdfacec290de1e143066533c136ea93b92d63fb5d032c363feb180";
        assert!(!snapshot.models["text-model"].resources.contains_key(marker));
        let first = snapshot.revision().unwrap();
        settings.hosted_tool_verifications.push(setting);
        overlay(&mut snapshot, &settings, true).unwrap();
        assert_eq!(snapshot.models["text-model"].resources[marker], "0");
        assert_ne!(snapshot.revision().unwrap(), first);
        settings.hosted_tool_verifications[0].resource = resource.replace("/http/", "/ws/");
        assert!(overlay(&mut snapshot, &settings, true).is_err());
        settings.hosted_tool_verifications.clear();
        overlay(&mut snapshot, &settings, true).unwrap();
        assert_eq!(snapshot.revision().unwrap(), first);
    }
    #[test]
    fn signed_capability_selects_independent_tariffs_and_stale_fetch_cannot_downgrade() {
        let conn = crate::test_support::database().unwrap();
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        let snapshot = text_fixture();
        let json = snapshot.canonical_json().unwrap();
        let revision = snapshot.revision().unwrap();
        conn.execute(
            "INSERT INTO share_value_pricing_snapshots VALUES(?1,?2,1,'fixture',1)",
            params![revision, json],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO share_value_pricing_config VALUES(1,?1,1)",
            params![revision],
        )
        .unwrap();
        let settings = ResourcePriceSettings {
            models: BTreeMap::from([(
                "text-model".into(),
                BTreeMap::from([("tool.web_search".into(), "1000000".into())]),
            )]),
            ..Default::default()
        };
        conn.execute(
            "INSERT INTO resource_price_catalog VALUES(1,1,?1,1)",
            params![serde_json::to_string(&settings).unwrap()],
        )
        .unwrap();
        publish(&conn, 1).unwrap();
        let fetch = |resources: bool, at| {
            let operation = ValueOperation::Fetch(FetchPayload {
                daily_web_search_shares: None,
                token_market_search_shares: resources.then(|| serde_json::from_value(
                    serde_json::json!({"shares":{"s":{"messages":{"binding":"b"},"responses":null}}})
                ).unwrap()),
                known_revision: None,
                supported_tariff_policies: if resources {
                    vec![RESOURCE_TARIFF_POLICY.into(), crate::token_market::search::CAPABILITY.into()]
                } else {
                    vec![]
                },
            });
            match apply_value_operation(&conn, "installation", operation, at).unwrap() {
                ValueOutcome::Manifest { raw, .. } => {
                    serde_json::from_str::<PricingSnapshot>(&raw.unwrap().3).unwrap()
                }
                _ => panic!("first fetch requires a complete manifest"),
            }
        };
        let resource = fetch(true, 100);
        assert_eq!(resource.schema_version, 2);
        assert_ne!(resource.revision().unwrap(), revision);
        let resource_revision = resource.revision().unwrap();
        for activate in [false, true] {
            let operation = |storage_schema| {
                let ack = AckPayload {
                    revision: resource_revision.clone(),
                    storage_schema,
                };
                if activate {
                    ValueOperation::Active(ack)
                } else {
                    ValueOperation::Ack(ack)
                }
            };
            assert!(matches!(
                apply_value_operation(&conn, "installation", operation(3), 101),
                Err(AppError::Conflict(_))
            ));
            apply_value_operation(&conn, "installation", operation(5), 101).unwrap();
        }
        let declared = || {
            conn.query_row(
            "SELECT token_market_search_json IS NOT NULL FROM installation_value_capabilities WHERE installation_id='installation'",
            [], |r| r.get::<_,bool>(0)).unwrap()
        };
        assert_eq!(fetch(false, 90).schema_version, 2);
        assert!(declared());
        assert_eq!(fetch(false, 110).revision().unwrap(), revision);
        assert!(!declared());
        assert!(matches!(
            apply_value_operation(
                &conn,
                "installation",
                ValueOperation::Ack(AckPayload {
                    revision: resource_revision,
                    storage_schema: 5,
                }),
                111
            ),
            Err(AppError::Conflict(_))
        ));
        // Older Servers continue acknowledging the independent v1 tariff.
        apply_value_operation(
            &conn,
            "installation",
            ValueOperation::Ack(AckPayload {
                revision: revision.clone(),
                storage_schema: 3,
            }),
            111,
        )
        .unwrap();
        assert_eq!(
            read_settings_meta(&conn).unwrap().revision.as_deref(),
            Some(revision.as_str())
        );
        assert!(
            resource.models["text-model"]
                .resources
                .contains_key("tool.web_search")
        );
        // Historical payload retention must not erase the v2 storage gate.
        let mut replacement = settings;
        replacement
            .models
            .get_mut("text-model")
            .unwrap()
            .insert("tool.web_search".into(), "2000000".into());
        conn.execute(
            "UPDATE resource_price_catalog SET payload_json=?1 WHERE singleton=1",
            params![serde_json::to_string(&replacement).unwrap()],
        )
        .unwrap();
        publish(&conn, 2).unwrap();
        assert_eq!(fetch(true, 120).schema_version, 2);
        let archived = resource.revision().unwrap();
        conn.execute(
            "UPDATE share_value_pricing_snapshots SET payload_json='{}' WHERE revision=?1",
            params![archived],
        )
        .unwrap();
        for active in [false, true] {
            let operation = |storage_schema| {
                let ack = AckPayload {
                    revision: archived.clone(),
                    storage_schema,
                };
                if active {
                    ValueOperation::Active(ack)
                } else {
                    ValueOperation::Ack(ack)
                }
            };
            assert!(matches!(
                apply_value_operation(&conn, "installation", operation(3), 121),
                Err(AppError::Conflict(_))
            ));
            apply_value_operation(&conn, "installation", operation(5), 121).unwrap();
        }
    }

    #[tokio::test]
    async fn resource_price_cas_keeps_drafts_and_alias_removal_publishes_both_policies() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        store.reload_pricing_catalog().await.unwrap();
        let initial = store.resource_price_settings().await.unwrap();
        assert_eq!(
            initial["settings"]["codexDefaults"],
            initial["recommendedCodexDefaults"]
        );
        assert_eq!(initial["settings"]["codexDefaults"]["enabled"], true);
        let target =
            {
                let conn = store.conn.lock().await;
                let snapshot: PricingSnapshot =
                    serde_json::from_str(&read_settings_raw(&conn).unwrap().unwrap().3).unwrap();
                let active = read_resource_settings_raw(&conn).unwrap().unwrap();
                let live: PricingSnapshot = serde_json::from_str(&active.3).unwrap();
                assert!(live.models["gpt-image-2"].resources.contains_key(
                    "image.output/codex-bounded-v1/images/gpt-image-2/1024x1024/medium"
                ));
                assert!(!snapshot.models.values().any(|m| !m.resources.is_empty()));
                snapshot.models.keys().next().unwrap().clone()
            };
        let settings = ResourcePriceSettings {
            models: BTreeMap::from([(
                target.clone(),
                BTreeMap::from([("tool.web_search".into(), "0".into())]),
            )]),
            exact_aliases: BTreeMap::from([("private-runtime-model".into(), target)]),
            codex_defaults: Some(codex::CodexDefaults {
                enabled: false,
                web_search: "123".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let first = store
            .edit_resource_prices(
                ResourcePriceEdit {
                    expected_revision: initial["revision"].as_u64().unwrap(),
                    settings: settings.clone(),
                },
                "owner",
            )
            .await
            .unwrap();
        assert!(matches!(
            store
                .edit_resource_prices(
                    ResourcePriceEdit {
                        expected_revision: 0,
                        settings: settings.clone()
                    },
                    "stale"
                )
                .await,
            Err(AppError::Conflict(_))
        ));
        assert_eq!(
            store.resource_price_settings().await.unwrap()["settings"],
            first["settings"]
        );
        let mut removed = settings;
        removed.exact_aliases.clear();
        removed.codex_defaults = None; // Older editors omit the field.
        store
            .edit_resource_prices(
                ResourcePriceEdit {
                    expected_revision: 1,
                    settings: removed,
                },
                "owner",
            )
            .await
            .unwrap();
        let current = store.resource_price_settings().await.unwrap();
        assert_eq!(
            current["settings"]["codexDefaults"],
            first["settings"]["codexDefaults"]
        );
        assert_eq!(current["settings"]["codexDefaults"]["enabled"], false);
        assert_eq!(current["settings"]["codexDefaults"]["webSearch"], "123");
        let conn = store.conn.lock().await;
        for raw in [
            read_settings_raw(&conn).unwrap(),
            read_resource_settings_raw(&conn).unwrap(),
        ] {
            let snapshot: PricingSnapshot = serde_json::from_str(&raw.unwrap().3).unwrap();
            assert!(!snapshot.exact_aliases.contains_key("private-runtime-model"));
        }
        assert_eq!(
            conn.query_row("SELECT count(*) FROM resource_price_history", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
}
