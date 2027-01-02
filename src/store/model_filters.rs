//! Coordinates Provider admission changes with immutable Share Market service contracts.
use super::*;
use crate::models::{
    ShareProviderModelPolicy, ShareProviderModelPolicyScope, ShareProviderModelPolicySource,
};
use crate::request_model_filter::{RequestModelFilter, covers_effective};
use crate::share_market::RentServiceSnapshot;
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BindingRule {
    pub provider_id: String,
    #[serde(
        default,
        deserialize_with = "crate::request_model_filter::optional_filter"
    )]
    pub filter: Option<RequestModelFilter>,
}
pub(crate) type Rules = BTreeMap<String, BindingRule>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SignedIntent {
    installation_id: String,
    payload: Value,
    timestamp_ms: i64,
    nonce: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Reserve {
        #[serde(rename = "operationId")]
        operation_id: Uuid,
        shares: BTreeMap<String, Rules>,
    },
    Pending,
    Confirm {
        receipts: BTreeMap<String, String>,
        shares: BTreeMap<String, Rules>,
    },
}

fn err(e: impl std::fmt::Display) -> AppError {
    AppError::Internal(e.to_string())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishedPolicy {
    provider_id: String,
    bundle_id: Option<String>,
    supported_apps: Vec<String>,
    scope: Option<ShareProviderModelPolicyScope>,
    source: Option<ShareProviderModelPolicySource>,
    policy: Option<ShareProviderModelPolicy>,
}
type Published = BTreeMap<String, PublishedPolicy>;

fn descriptor_policies(share: &ShareDescriptor) -> Result<Published, AppError> {
    published_policies(&share.bindings, &share.app_providers, &share.app_runtimes)
}

fn published_policies(
    bindings: &BTreeMap<String, String>,
    providers: &ShareAppProviders,
    runtimes: &ShareAppRuntimes,
) -> Result<Published, AppError> {
    let mut result = Published::new();
    for (app, id) in bindings {
        let (providers, runtime) = match app.as_str() {
            "claude" => (&providers.claude, &runtimes.claude),
            "codex" => (&providers.codex, &runtimes.codex),
            "gemini" => (&providers.gemini, &runtimes.gemini),
            _ => continue,
        };
        let bound = providers.iter().find(|p| &p.id == id);
        let runtime = runtime.as_ref();
        let runtime_policy = runtime.and_then(|r| r.model_policy.as_ref());
        let bound_policy = bound.and_then(|p| p.model_policy.as_ref());
        let binding_missing = !providers.is_empty() && bound.is_none();
        let filtered = [runtime_policy, bound_policy]
            .into_iter()
            .flatten()
            .any(|p| p.request_filter().is_some());
        if filtered
            && (binding_missing
                || runtime_policy
                    .zip(bound_policy)
                    .is_some_and(|(r, b)| r != b)
                || runtime
                    .and_then(|r| r.model_policy_scope)
                    .zip(bound.and_then(|p| p.model_policy_scope))
                    .is_some_and(|(r, b)| r != b))
        {
            return Err(AppError::BadRequest(
                "The request model filter must agree with the bound Provider and its scope".into(),
            ));
        }
        let runtime = runtime.filter(|_| !binding_missing);
        result.insert(
            app.clone(),
            PublishedPolicy {
                provider_id: id.clone(),
                bundle_id: bound.and_then(|p| p.bundle_id.clone()),
                supported_apps: bound.map(|p| p.supported_apps.clone()).unwrap_or_default(),
                scope: bound
                    .and_then(|p| p.model_policy_scope)
                    .or_else(|| runtime.and_then(|r| r.model_policy_scope)),
                source: bound
                    .and_then(|p| p.model_policy_source)
                    .or_else(|| runtime.and_then(|r| r.model_policy_source)),
                policy: runtime
                    .and_then(|r| r.model_policy.clone())
                    .or_else(|| bound_policy.cloned()),
            },
        );
    }
    Ok(result)
}

fn preview_policies(conn: &Connection, id: &str) -> Result<(Published, bool), AppError> {
    if let Some(published) = read_published(conn, id)? {
        return Ok((published, true));
    }
    let (bindings, providers, runtimes): (String, String, String) = conn
        .query_row(
            "SELECT COALESCE(bindings_json, '{}'), COALESCE(app_providers_json, '{}'),
                    COALESCE(app_runtimes_json, '{}') FROM shares WHERE share_id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(err)?;
    let policies = published_policies(
        &serde_json::from_str(&bindings).map_err(err)?,
        &serde_json::from_str(&providers).map_err(err)?,
        &serde_json::from_str(&runtimes).map_err(err)?,
    )?;
    Ok((policies, false))
}

fn binding_rules(published: &Published) -> Rules {
    published
        .iter()
        .map(|(app, p)| {
            (
                app.clone(),
                BindingRule {
                    provider_id: p.provider_id.clone(),
                    filter: p.policy.as_ref().and_then(|p| p.request_filter()).cloned(),
                },
            )
        })
        .collect()
}

fn read_published(conn: &Connection, id: &str) -> Result<Option<Published>, AppError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT provider_model_policies_json FROM shares WHERE share_id=?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(err)?
        .flatten();
    raw.as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(err)
}

pub(super) fn publish_descriptor(
    conn: &Connection,
    share: &ShareDescriptor,
) -> Result<(), AppError> {
    let published = serde_json::to_string(&descriptor_policies(share)?).map_err(err)?;
    conn.execute(
        "UPDATE shares SET provider_model_policies_json=?2 WHERE share_id=?1",
        params![share.share_id, published],
    )
    .map_err(err)?;
    Ok(())
}

// A missing binding row only means unknown capabilities, never an unusable Share.
pub(super) fn catalog_binding(
    conn: &Connection,
    id: &str,
    app: &str,
) -> Result<(String, String, Option<ShareProviderModelPolicy>), AppError> {
    let (installation, provider, raw) = conn.query_row(
        "SELECT s.installation_id, COALESCE(b.provider_id,''), s.provider_model_policies_json
         FROM shares s LEFT JOIN share_bindings b ON s.share_id=b.share_id AND b.app_type=?2
         WHERE s.share_id=?1",
        params![id, app],
        |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?)),
    )?;
    let mut published: Published =
        serde_json::from_str(raw.as_deref().unwrap_or("{}")).map_err(err)?;
    Ok((
        installation,
        provider,
        published.remove(app).and_then(|p| p.policy),
    ))
}

pub(crate) fn stored_rules(conn: &Connection, id: &str) -> Result<Rules, AppError> {
    if let Some(published) = read_published(conn, id)? {
        return Ok(binding_rules(&published));
    }
    // Shares predating request filters can confirm their original unrestricted bindings.
    let row: Option<String> = conn
        .query_row(
            "SELECT bindings_json FROM shares WHERE share_id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?
        .flatten();
    let legacy: BTreeMap<String, String> =
        serde_json::from_str(row.as_deref().unwrap_or("{}")).map_err(err)?;
    Ok(legacy
        .into_iter()
        .map(|(app, provider_id)| {
            (
                app,
                BindingRule {
                    provider_id,
                    filter: None,
                },
            )
        })
        .collect())
}

/// Runtime snapshots update health and quotas. Only the descriptor can change
/// the published model policy or its scope, including when an older snapshot arrives last.
pub(super) fn reconcile_runtime(
    conn: &Connection,
    snapshot: &mut ShareRuntimeSnapshotResponse,
    previous: &ShareAppProviders,
) -> Result<(), AppError> {
    let published = read_published(conn, &snapshot.share_id)?.unwrap_or_default();
    for (app, runtime, providers, old) in [
        (
            "claude",
            &mut snapshot.app_runtimes.claude,
            &mut snapshot.app_providers.claude,
            &previous.claude,
        ),
        (
            "codex",
            &mut snapshot.app_runtimes.codex,
            &mut snapshot.app_providers.codex,
            &previous.codex,
        ),
        (
            "gemini",
            &mut snapshot.app_runtimes.gemini,
            &mut snapshot.app_providers.gemini,
            &previous.gemini,
        ),
    ] {
        let strip_unpublished_filter = |policy: &mut Option<ShareProviderModelPolicy>| {
            if let Some(ShareProviderModelPolicy::Passthrough { request_filter }) = policy {
                *request_filter = None;
            }
        };
        if let Some(r) = runtime.as_mut() {
            strip_unpublished_filter(&mut r.model_policy);
        }
        for provider in providers.iter_mut() {
            strip_unpublished_filter(&mut provider.model_policy);
        }
        let Some(p) = published.get(app) else {
            continue;
        };
        if !providers.iter().any(|item| item.id == p.provider_id) {
            if let Some(bound) = old.iter().find(|item| item.id == p.provider_id) {
                providers.push(bound.clone());
            }
        }
        if let Some(bound) = providers.iter_mut().find(|item| item.id == p.provider_id) {
            bound.bundle_id.clone_from(&p.bundle_id);
            bound.supported_apps.clone_from(&p.supported_apps);
            bound.model_policy.clone_from(&p.policy);
            bound.model_policy_scope = p.scope;
            bound.model_policy_source = p.source;
        }
        if let Some(r) = runtime.as_mut() {
            r.model_policy.clone_from(&p.policy);
            r.model_policy_scope = p.scope;
            r.model_policy_source = p.source;
        }
    }
    Ok(())
}

fn protect_contracts(
    conn: &Connection,
    id: &str,
    before: &Rules,
    next: &Rules,
) -> Result<(), AppError> {
    if !next.iter().any(|(app, rule)| {
        rule.filter
            .as_ref()
            .is_some_and(|f| !f.covers(before.get(app).and_then(|old| old.filter.as_ref())))
    }) {
        return Ok(());
    }
    let mut stmt = conn.prepare("SELECT service_snapshot_json, required_app, contract_apps_json FROM share_market_subscriptions
        WHERE share_id=?1 AND status NOT IN ('released','grant_failed')").map_err(err)?;
    let rentals = stmt
        .query_map(params![id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    if rentals.is_empty() {
        return Ok(());
    }
    let legacy = share_requested_model_blocks_from_conn(conn, id)?.blocked_models_by_app;
    for (snapshot_json, primary, apps_json) in rentals {
        let snapshot: Option<RentServiceSnapshot> = serde_json::from_str(&snapshot_json).ok();
        let apps: Vec<String> = apps_json
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for (app, rule) in next {
            let Some(filter) = rule.filter.as_ref() else {
                continue;
            };
            if !apps.is_empty() && !apps.contains(app)
                || apps.is_empty() && primary.as_ref().is_some_and(|p| !p.is_empty() && p != app)
            {
                continue;
            }
            let old = snapshot
                .as_ref()
                .and_then(|s| s.apps.iter().find(|s| &s.app == app));
            let blocked = legacy.get(app).map(Vec::as_slice).unwrap_or_default();
            let previous = match old {
                Some(snapshot) if snapshot.legacy_blocked_models.is_some() => {
                    snapshot.request_filter.as_ref()
                }
                _ => before.get(app).and_then(|rule| rule.filter.as_ref()),
            };
            if !covers_effective(
                Some(filter),
                blocked,
                previous,
                old.and_then(|s| s.legacy_blocked_models.as_deref())
                    .unwrap_or(blocked),
            ) {
                return Err(AppError::coded_conflict(
                    "share_market_contract_settings_protected",
                    "The request model filter would narrow an active rental contract",
                    json!({"shareId": id, "app": app}),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn ensure_orders_open(conn: &Connection, id: &str) -> Result<(), AppError> {
    let pending: bool = conn
        .batch_scalar(
            crate::db::By::Share,
            "SELECT EXISTS(SELECT 1 FROM share_model_filter_intents WHERE share_id=?1)",
            params![id],
        )
        .map_err(err)?;
    if pending {
        return Err(AppError::coded_conflict(
            "share_model_filter_sync_pending",
            "The Provider model policy is being synchronized. Request a new quote after synchronization.",
            json!({"shareId":id}),
        ));
    }
    Ok(())
}

pub(crate) fn protect_descriptor(
    conn: &Connection,
    share: &ShareDescriptor,
) -> Result<(), AppError> {
    let next = binding_rules(&descriptor_policies(share)?);
    if next.values().any(|rule| rule.filter.is_some()) {
        protect_contracts(
            conn,
            &share.share_id,
            &stored_rules(conn, &share.share_id)?,
            &next,
        )?;
    }
    Ok(())
}

pub(super) fn migration_preview(
    conn: &Connection,
    id: &str,
    app: &str,
    old: &ShareRequestedModelBlocks,
) -> Result<Value, AppError> {
    let ids = old
        .blocked_models_by_app
        .get(app)
        .filter(|ids| !ids.is_empty())
        .ok_or_else(|| AppError::Conflict("No legacy blocks remain for this App".into()))?;
    let (generation, fingerprint, installation): (i64, Option<String>, String) = conn
        .query_row(
            "SELECT descriptor_generation, descriptor_fingerprint, installation_id
             FROM shares WHERE share_id = ?1",
            params![id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(err)?;
    let (published, confirmed) = preview_policies(conn, id)?;
    let provider = published.get(app);
    let filter = provider
        .and_then(|p| p.policy.as_ref())
        .and_then(|p| p.request_filter());
    let ready = confirmed
        && generation > 0
        && fingerprint.as_ref().is_some_and(|s| !s.is_empty())
        && filter.is_some_and(|f| ids.iter().all(|id| !f.allows(id)));
    let mut affected = BTreeSet::new();
    let mut apps = BTreeSet::new();
    if let Some(provider) = provider {
        let global = provider.scope == Some(ShareProviderModelPolicyScope::Global);
        let mut stmt = conn
            .prepare("SELECT share_id FROM shares WHERE installation_id=?1")
            .map_err(err)?;
        let rows = stmt
            .query_map(params![installation], |r| r.get::<_, String>(0))
            .map_err(err)?;
        for row in rows {
            let other = row.map_err(err)?;
            let (metadata, _) = preview_policies(conn, &other)?;
            for (name, p) in metadata {
                if (name == app && p.provider_id == provider.provider_id)
                    || (global && provider.bundle_id.is_some() && p.bundle_id == provider.bundle_id)
                {
                    affected.insert(other.clone());
                    apps.insert(name);
                }
            }
        }
        if global {
            apps.extend(provider.supported_apps.iter().cloned());
        }
    }
    let mut result = json!({
        "app": app,
        "providerId": provider.map(|p| &p.provider_id),
        "scope": provider.and_then(|p| p.scope),
        "policy": provider.and_then(|p| p.policy.as_ref()),
        "revision": old.revision,
        "generation": generation,
        "fingerprint": fingerprint,
        "legacyModels": ids,
        "affectedShares": affected.len(),
        "apps": apps,
        "ready": ready
    });
    let preview_identity = (
        id,
        &installation,
        provider.and_then(|p| p.bundle_id.as_ref()),
        &affected,
        &result,
    );
    result["token"] = json!(crate::api::sha256_hex(
        &serde_json::to_vec(&preview_identity).map_err(err)?
    ));
    Ok(result)
}

impl AppStore {
    pub(crate) async fn preview_legacy_filter(
        &self,
        id: &str,
        app: &str,
    ) -> Result<Value, AppError> {
        let conn = self.conn.lock().await;
        migration_preview(
            &conn,
            id,
            app,
            &share_requested_model_blocks_from_conn(&conn, id)?,
        )
    }

    pub(crate) async fn model_filter_intents(
        &self,
        input: SignedIntent,
    ) -> Result<Value, AppError> {
        let conn = self.conn.lock().await;
        let identity = get_installation(&conn, &input.installation_id)?
            .ok_or_else(|| AppError::Unauthorized("installation not found".into()))?;
        verify_signed_share_request(
            &conn,
            &identity.public_key,
            &input.installation_id,
            "share_provider_model_filter_v1",
            &input.payload,
            input.timestamp_ms,
            &input.nonce,
            &input.signature,
        )?;
        let op: Operation = serde_json::from_value(input.payload)
            .map_err(|e| AppError::BadRequest(e.to_string()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let installation = input.installation_id;
        let mut receipts = BTreeMap::<String, String>::new();
        match op {
            Operation::Reserve {
                operation_id,
                shares,
            } => {
                let operation_id = operation_id.to_string();
                for (id, next) in shares {
                    ensure_share_id_writable_by_installation(&tx, &id, &installation)?;
                    if next.len() > 3
                        || next.iter().any(|(app, rule)| {
                            !matches!(app.as_str(), "claude" | "codex" | "gemini")
                                || rule.provider_id.is_empty()
                        })
                    {
                        return Err(AppError::BadRequest("Invalid Provider binding".into()));
                    }
                    // An unpublished Share cannot have quotes or rentals. Its first descriptor
                    // is checked again inside the publication transaction.
                    if get_share_owner_binding(&tx, &id)?.is_none() {
                        continue;
                    }
                    let before = stored_rules(&tx, &id)?;
                    protect_contracts(&tx, &id, &before, &next)?;
                    let target = serde_json::to_string(&next).map_err(err)?;
                    let pending: Option<(String, String, String)> = tx
                        .query_row(
                            "SELECT target_json, intent_id, operation_id FROM share_model_filter_intents
                             WHERE share_id = ?1 AND installation_id = ?2",
                            params![id, installation],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )
                        .optional()
                        .map_err(err)?;
                    let receipt = if let Some((old_target, receipt, old_operation)) = pending {
                        if old_operation != operation_id || old_target != target {
                            return Err(AppError::coded_conflict(
                                "share_model_filter_sync_pending",
                                "Previous Provider model policy synchronization is pending",
                                json!({"shareId": id}),
                            ));
                        }
                        receipt
                    } else {
                        let receipt = Uuid::new_v4().to_string();
                        tx.execute(
                            "INSERT INTO share_model_filter_intents
                             (share_id, installation_id, intent_id, target_json, operation_id)
                             VALUES (?1, ?2, ?3, ?4, ?5)",
                            params![id, installation, receipt, target, operation_id],
                        )
                        .map_err(err)?;
                        receipt
                    };
                    receipts.insert(id, receipt);
                }
            }
            Operation::Pending => {
                let mut stmt = tx
                    .prepare("SELECT share_id, intent_id FROM share_model_filter_intents WHERE installation_id = ?1")
                    .map_err(err)?;
                let rows = stmt
                    .query_map(params![installation], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(err)?;
                for row in rows {
                    let (id, receipt) = row.map_err(err)?;
                    receipts.insert(id, receipt);
                }
            }
            Operation::Confirm {
                receipts: received,
                shares,
            } => {
                for (id, receipt) in received {
                    let Some(current) = shares.get(&id) else {
                        continue;
                    };
                    let owns: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM share_model_filter_intents
                         WHERE share_id = ?1 AND installation_id = ?2 AND intent_id = ?3)",
                            params![id, installation, receipt],
                            |row| row.get(0),
                        )
                        .map_err(err)?;
                    if !owns {
                        continue;
                    }
                    if &stored_rules(&tx, &id)? == current {
                        tx.execute(
                            "DELETE FROM share_model_filter_intents
                             WHERE share_id = ?1 AND installation_id = ?2 AND intent_id = ?3",
                            params![id, installation, receipt],
                        )
                        .map_err(err)?;
                    } else {
                        receipts.insert(id, receipt);
                    }
                }
            }
        }
        tx.commit().map_err(err)?;
        Ok(json!({"receipts": receipts}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_model_filter_publication_requires_a_matching_binding_and_scope() {
        let bindings = BTreeMap::from([("codex".into(), "selected".into())]);
        let filter = serde_json::from_value::<ShareProviderModelPolicy>(json!({
            "mode": "passthrough", "requestFilter": {"mode": "denylist", "models": ["blocked"]}
        }))
        .unwrap();
        let mut providers = ShareAppProviders::default();
        providers.codex.push(ShareAppProvider {
            id: "other".into(),
            model_policy: Some(filter.clone()),
            model_policy_scope: Some(ShareProviderModelPolicyScope::Global),
            ..Default::default()
        });
        let runtimes = ShareAppRuntimes {
            codex: Some(ShareUpstreamProvider {
                model_policy: Some(filter),
                model_policy_scope: Some(ShareProviderModelPolicyScope::PerApp),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(published_policies(&bindings, &providers, &runtimes).is_err());
        providers.codex[0].id = "selected".into();
        assert!(published_policies(&bindings, &providers, &runtimes).is_err());
        providers.codex[0].model_policy_scope = Some(ShareProviderModelPolicyScope::PerApp);
        assert!(published_policies(&bindings, &providers, &runtimes).is_ok());
    }
}
