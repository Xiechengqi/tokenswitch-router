//! Share discovery uses the signed Client control plane. Only a Client that
//! advertises a catalog generation can opt into shared, user-independent data.
mod capabilities;
mod gateway;
pub(crate) use capabilities::{Capabilities, ModelFacts, codex_defaults};
pub(crate) use gateway::GatewayModels;
mod zen;
mod zen_probes;
use super::*;
use axum::{
    body::Bytes,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::RwLock;
use std::time::{Duration, Instant};
pub(crate) use zen::{V2 as ZEN_DIAGNOSTICS_V2, ZenQuery};

pub(crate) const SCOPE: &str = "x-tokenswitch-catalog-scope";
const TTL: u64 = 900;
const ACTIVE: u64 = 1800;
const IDLE: u64 = 6 * 3600;
const MAX_AGE: u64 = 3600;
const MAX_SLOTS: usize = 96;
pub(crate) const MAX_BYTES: usize = 2 * 1024 * 1024;
const APPS: [&str; 3] = ["codex", "claude", "gemini"];

#[derive(Default)]
pub(crate) struct Catalogs {
    scopes: RwLock<HashMap<String, (String, String, Instant)>>,
    slots: RwLock<HashMap<Key, Arc<CatalogSlot>>>,
    // One snapshot per Share/app. Installation and provider must also match.
    facts: RwLock<HashMap<(String, String), Arc<ModelFacts>>>,
    zen_reads: zen::ReadLimit,
    zen_probe_reads: zen::ReadLimit,
}
#[derive(Clone, Hash, PartialEq, Eq, Serialize)]
struct Key {
    id: String,
    installation: String,
    domain: String,
    scope: String,
    revision: i64,
    provider: String,
    app: String,
    version: Option<String>,
    blocks: u64,
    policy: String,
    zen: bool,
}
/// A refresh can hold the async lock for 15s. Keep a read-only pointer to
/// the last completed result so a concurrent refresh cannot turn a fresh
/// explicit model denial into "unknown" and allow a first paid attempt.
/// The index and snapshot locks are never held during network I/O.
#[derive(Default)]
struct CatalogSlot {
    refresh: Mutex<Slot>,
    current: RwLock<Option<Arc<Catalog>>>,
}
#[derive(Default)]
struct Slot {
    value: Option<Arc<Catalog>>,
    used: Option<Instant>,
    attempt: Option<Instant>,
    failures: u32,
    reads: u64,
    hits: u64,
    refreshes: u64,
    errors: u64,
}
struct Catalog {
    body: Bytes,
    no_thinking: HashSet<String>,
    models: std::collections::HashSet<String>,
    filtered: Vec<String>,
    etag: String,
    updated: i64,
    when: Instant,
}
#[derive(PartialEq, Clone, Copy)]
enum Read {
    Peek,
    User,
    Manual,
    Maintain,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogRead {
    Normal,
    Manual,
    ZenProbes,
}

impl CatalogRead {
    fn path(self, key: &Key) -> String {
        let query = {
            let mut q = url::form_urlencoded::Serializer::new(String::new());
            q.append_pair("shareId", &key.id)
                .append_pair("app", &key.app)
                .append_pair("providerId", &key.provider)
                .append_pair("scope", &key.scope);
            if self == Self::ZenProbes {
                q.append_pair("zenTestProbes", "true");
            }
            if self == Self::Manual {
                q.append_pair("refreshBuddy", "true");
            }
            if let Some(version) = &key.version {
                q.append_pair("version", version);
            }
            q.finish()
        };
        format!("/_share-router/model-catalog?{query}")
    }
}

impl Catalogs {
    pub(super) async fn retire_installation(&self, installation: &str) {
        self.scopes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (id, _, _)| id != installation);
        self.slots
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, _| key.installation != installation);
        self.facts
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, f| f.installation != installation);
    }

    pub(super) fn forget_share(&self, id: &str) {
        self.scopes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.slots
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k, _| k.id != id);
        self.facts
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(share, _), _| share != id);
    }

    // A bulk prune can preserve leased Shares. Only forget committed deletions.
    pub(super) fn prune_deleted(&self, conn: &Connection) {
        let ids = self
            .facts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(|(id, _)| id.clone())
            .collect::<HashSet<_>>();
        if ids.is_empty() {
            return;
        }
        let Ok(mut query) = conn.prepare("SELECT value FROM json_each(?1) WHERE NOT EXISTS (SELECT 1 FROM shares WHERE share_id=value)") else { return };
        if let Ok(missing) =
            query.query_map(params![json!(ids).to_string()], |r| r.get::<_, String>(0))
        {
            for id in missing.flatten() {
                self.forget_share(&id);
            }
        }
    }

    pub(super) async fn observe(&self, id: &str, installation: &str, scope: Option<String>) {
        let mut scopes = self.scopes.write().unwrap_or_else(|e| e.into_inner());

        if let Some(scope) =
            scope.filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            scopes.insert(id.into(), (installation.into(), scope, Instant::now()));
        } else {
            scopes.remove(id);
        }
    }
    fn slot(&self, key: &Key, read: Read) -> Option<Arc<CatalogSlot>> {
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = slots.get(key) {
            return Some(slot.clone());
        }
        if read == Read::Peek {
            return None;
        }
        // Evicting large response bodies must not restart the idle timer.
        if read == Read::Maintain
            && self
                .facts(&key.id, &key.installation, &key.provider, &key.app)
                .is_some_and(|f| f.when.elapsed().as_secs() < IDLE)
        {
            return None;
        }
        // Never evict a hot entry just to prewarm an idle Share.
        slots.retain(|old, slot| {
            let superseded = old.id == key.id
                && (old.scope != key.scope || (old.app == key.app && old.version == key.version));
            !superseded
                && slot.refresh.try_lock().map_or(true, |s| {
                    s.attempt.is_none_or(|at| at.elapsed().as_secs() < MAX_AGE)
                })
        });
        if slots.len() >= MAX_SLOTS && read == Read::Maintain {
            return None;
        }
        if slots.len() >= MAX_SLOTS {
            let victim = slots
                .iter()
                .filter(|(_, s)| Arc::strong_count(s) == 1)
                .filter_map(|(k, s)| {
                    s.refresh
                        .try_lock()
                        .ok()
                        .map(|s| (k.clone(), s.used.or(s.attempt)))
                })
                .min_by_key(|(_, time)| *time)?
                .0;
            slots.remove(&victim);
        }
        let slot = Arc::new(CatalogSlot::default());
        slots.insert(key.clone(), slot.clone());
        Some(slot)
    }
}
impl Slot {
    fn fresh(&self) -> bool {
        self.value
            .as_ref()
            .is_some_and(|v| v.when.elapsed().as_secs() < TTL)
    }
    fn should_fetch(&self, read: Read) -> bool {
        // A hit marks the directory active. The independent maintenance loop
        // refreshes soft-expired entries without adding latency to CLI startup.
        if read == Read::Peek
            || (read == Read::User
                && self
                    .value
                    .as_ref()
                    .is_some_and(|v| v.when.elapsed().as_secs() < MAX_AGE))
        {
            return false;
        }
        if read == Read::Maintain
            && self.attempt.is_some_and(|v| v.elapsed().as_secs() < IDLE)
            && self.used.is_none_or(|v| v.elapsed().as_secs() > ACTIVE)
        {
            return false;
        }
        let retry = match self.failures {
            0 | 1 => 30,
            2 => 60,
            _ => 300,
        };
        if self.attempt.is_some_and(|v| v.elapsed().as_secs() < retry) {
            return false;
        }
        read == Read::Manual || !self.fresh()
    }
}

impl AppStore {
    async fn catalog_key(&self, id: &str, app: &str, version: Option<&str>) -> Option<Key> {
        let (installation, scope, seen) = self
            .catalogs
            .scopes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)?
            .clone();
        if seen.elapsed().as_secs() > 660 {
            return None;
        }
        self.catalog_binding(id, app, version, installation, scope)
            .await
    }

    async fn catalog_binding(
        &self,
        id: &str,
        app: &str,
        version: Option<&str>,
        installation: String,
        scope: String,
    ) -> Option<Key> {
        let conn = self.conn.lock().await;
        if !crate::online_client_market::allow_traffic(&conn, &installation, id).ok()? {
            return None;
        }
        let (domain, revision, provider, runtimes, blocks) = conn
            .query_row(
                "SELECT s.subdomain, s.config_revision, b.provider_id, s.app_runtimes_json,
                    COALESCE((SELECT revision FROM share_requested_model_block_policies
                              WHERE share_id=s.share_id), 0)
               FROM shares s
               JOIN share_bindings b ON s.share_id=b.share_id
               JOIN installations i ON i.id=s.installation_id AND i.lifecycle='active'
              WHERE s.share_id=?1 AND s.installation_id=?2 AND b.app_type=?3
                AND s.share_status='active'
                AND (s.expires_at IS NULL OR julianday(s.expires_at)>julianday('now'))
                AND CASE ?3 WHEN 'claude' THEN s.enabled_claude
                            WHEN 'codex' THEN s.enabled_codex
                            WHEN 'gemini' THEN s.enabled_gemini END=1",
                params![id, installation, app],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        parse_request_runtimes(row.get(3)?)?,
                        row.get::<_, u64>(4)?,
                    ))
                },
            )
            .ok()?;
        let runtime = runtime_provider_for_app(&runtimes, app)?;
        if runtime.available == Some(false)
            || runtime.quota_blocked == Some(true)
            || crate::share_market::provider_auth_failed(runtime.health.as_ref())
        {
            return None;
        }
        let policy = serde_json::to_string(&runtime.model_policy).ok()?;
        Some(Key {
            id: id.into(),
            installation,
            scope,
            domain,
            revision,
            provider,
            app: app.into(),
            version: version.map(str::to_owned),
            blocks,
            policy,
            zen: runtime.provider_type.as_deref() == Some("opencode_zen"),
        })
    }

    async fn catalog_read(&self, config: &Config, key: &Key, read: Read) -> Option<Arc<Catalog>> {
        let handle = self.catalogs.slot(key, read)?;
        let mut slot = if read == Read::Peek {
            handle.refresh.try_lock().ok()?
        } else {
            handle.refresh.lock().await
        };
        if read == Read::User || read == Read::Manual {
            slot.used = Some(Instant::now());
            slot.reads += 1;
            if read == Read::User
                && slot
                    .value
                    .as_ref()
                    .is_some_and(|v| v.when.elapsed().as_secs() < MAX_AGE)
            {
                slot.hits += 1;
            }
        }
        if slot.should_fetch(read) {
            slot.refreshes += 1;
            let start = Instant::now();
            let result = timeout(
                Duration::from_secs(15),
                self.fetch_catalog(config, key, read == Read::Manual),
            )
            .await
            .unwrap_or(Err(true));
            slot.attempt = Some(Instant::now());
            match result {
                Ok(value) => {
                    slot.value = Some(Arc::new(value));
                    slot.failures = 0;
                }
                Err(transient) => {
                    slot.errors += 1;
                    slot.failures = slot.failures.saturating_add(1);
                    if !transient {
                        slot.value = None;
                    }
                }
            }
            *handle.current.write().unwrap_or_else(|e| e.into_inner()) = slot.value.clone();
            tracing::debug!(share_id=%key.id,app=%key.app,elapsed_ms=start.elapsed().as_millis(),failures=slot.failures,"Share catalog refresh");
        }
        if read == Read::Maintain {
            return None;
        }
        let value = slot.value.clone()?;
        if value.when.elapsed().as_secs() >= MAX_AGE {
            return None;
        }
        drop(slot);
        // Recheck after a slow fetch or waiting on another caller.
        (self
            .catalog_key(&key.id, &key.app, key.version.as_deref())
            .await
            .as_ref()
            == Some(key))
        .then_some(value)
    }

    async fn signed_catalog_bytes(
        &self,
        config: &Config,
        key: &Key,
        purpose: CatalogRead,
    ) -> Result<Vec<u8>, bool> {
        let secret = self
            .installation_control_secret(&key.installation)
            .await
            .map_err(|_| false)?
            .filter(|s| !s.is_empty())
            .ok_or(false)?;
        let path = purpose.path(key);
        let request =
            crate::tunnel_http::catalog(format!("{}{path}", config.tunnel_url(&key.domain)))
                .map_err(|_| false)?;
        let mut response = self
            .tunnel_gets
            .authorize(
                request,
                &path,
                &key.installation,
                &secret,
                ControlTime::now(),
            )
            .send()
            .await
            .map_err(|_| true)?;
        if response.status() != StatusCode::OK {
            return Err(matches!(response.status().as_u16(), 429 | 502 | 504));
        }
        if response.headers().get(SCOPE).and_then(|v| v.to_str().ok()) != Some(&key.scope) {
            return Err(false);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| true)? {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err(false);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn fetch_catalog(
        &self,
        config: &Config,
        key: &Key,
        manual: bool,
    ) -> Result<Catalog, bool> {
        let mut bytes = self
            .signed_catalog_bytes(
                config,
                key,
                if manual {
                    CatalogRead::Manual
                } else {
                    CatalogRead::Normal
                },
            )
            .await?;
        let mut doc: Value = serde_json::from_slice(&bytes).map_err(|_| false)?;
        let policy: Option<crate::models::ShareProviderModelPolicy> =
            serde_json::from_str(&key.policy).map_err(|_| false)?;
        let rows = doc[if key.version.is_some() {
            "models"
        } else {
            "data"
        }]
        .as_array_mut()
        .ok_or(false)?;
        if rows.len() > 4096 {
            return Err(false);
        }
        let mut filtered = Vec::new();
        let changed = crate::proxy::model_list::filter_catalog(&mut doc, &key.app, |id| {
            if self.is_requested_model_blocked(&key.id, &key.app, id) {
                filtered.push(id.to_owned());
                return false;
            }
            policy
                .as_ref()
                .and_then(|p| p.request_filter())
                .is_none_or(|f| f.allows(id))
        });
        let rows = doc[if key.version.is_some() {
            "models"
        } else {
            "data"
        }]
        .as_array()
        .ok_or(false)?;
        let no_thinking = rows
            .iter()
            .filter(|row| explicitly_no_thinking(row))
            .filter_map(model_id)
            .map(str::to_ascii_lowercase)
            .collect();
        let models = rows
            .iter()
            .filter_map(model_id)
            .map(str::to_owned)
            .collect();
        if changed {
            bytes = serde_json::to_vec(&doc).map_err(|_| false)?
        }
        let updated = Utc::now().timestamp();
        let when = Instant::now();
        self.catalogs.remember(key, rows, updated, when);
        let etag = format!("\"{:x}\"", Sha256::digest(&bytes));
        Ok(Catalog {
            models,
            no_thinking,
            body: bytes.into(),
            filtered,
            etag,
            updated,
            when,
        })
    }

    pub(crate) async fn refresh_active_catalogs(&self, config: &Config, active: HashSet<String>) {
        let ids = {
            let mut scopes = self
                .catalogs
                .scopes
                .write()
                .unwrap_or_else(|e| e.into_inner());
            scopes.retain(|_, (_, _, at)| at.elapsed().as_secs() < MAX_AGE);
            scopes.keys().cloned().collect::<Vec<_>>()
        };
        stream::iter(ids)
            .for_each_concurrent(4, |id| {
                let active = &active;
                async move {
                    if self.catalog_online(&id, active).await.unwrap_or(false) {
                        self.maintain_catalogs(config, &id).await;
                    }
                }
            })
            .await;
    }

    async fn maintain_catalogs(&self, config: &Config, id: &str) {
        for app in APPS {
            let version = (app == "codex").then_some("0.177.0");
            if let Some(key) = self.catalog_key(id, app, version).await {
                self.catalog_read(config, &key, Read::Maintain).await;
            }
        }
        let active = self
            .catalogs
            .slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter(|k| k.id == id && k.app == "codex" && k.version.as_deref() != Some("0.177.0"))
            .cloned()
            .collect::<Vec<_>>();
        for key in active {
            if self
                .catalog_key(id, "codex", key.version.as_deref())
                .await
                .as_ref()
                == Some(&key)
            {
                self.catalog_read(config, &key, Read::Maintain).await;
            }
        }
    }

    pub(crate) async fn cached_models(
        &self,
        config: &Config,
        id: &str,
        email: &str,
        list: &crate::proxy::model_list::ModelList,
        headers: &HeaderMap,
    ) -> Option<Response> {
        let app = list.app;
        let version = list.cache_variant()?;
        let key = self.catalog_key(id, app, version).await?;
        let Some(value) = self.catalog_read(config, &key, Read::User).await else {
            // A rejected control read cannot authorize a stale response. Defer
            // to the original per-user endpoint for its normal error semantics.
            return None;
        };
        if !matches!(
            self.user_can_invoke_share(email, id, Some(app)).await,
            Ok(true)
        ) {
            return Some(StatusCode::FORBIDDEN.into_response());
        }
        tracing::info!(
            share_id = id,
            app,
            age_seconds = value.when.elapsed().as_secs(),
            "Share model catalog served"
        );
        Some(
            list.catalog(
                self,
                id,
                headers,
                value.body.clone(),
                Some(&value.etag),
                true,
            )
            .await,
        )
    }
}

// An absent capability is unknown. Never infer a limitation from the name.
fn explicitly_no_thinking(row: &Value) -> bool {
    if capabilities::unverified(row) {
        return false;
    }
    for key in [
        "supports_reasoning",
        "supportsReasoning",
        "supports_thinking",
        "supportsThinking",
    ] {
        if let Some(value) = row[key].as_bool() {
            return !value;
        }
    }
    row.get("supported_reasoning_levels")
        .or_else(|| row.get("reasoningEfforts"))
        .and_then(Value::as_array)
        .is_some_and(|levels| {
            // An empty list only says that no level is known.
            !levels.is_empty()
                && levels
                    .iter()
                    .all(|v| v.get("effort").unwrap_or(v) == "none")
        })
}

pub(crate) fn model_id(row: &Value) -> Option<&str> {
    row.get("slug")
        .or_else(|| row.get("id"))?
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
}

// Browser projections are allowlisted. Raw manifests can contain instructions,
// account metadata and client-specific fields that do not belong on the dashboard.
fn public_model(row: &Value) -> Option<Value> {
    let (id, caps) = capabilities::listed(row)?;
    Some(public_row(id, &caps))
}

fn public_row(id: &str, caps: &Capabilities) -> Value {
    let mut row = json!(caps);
    row["id"] = json!(id);
    row
}

impl AppStore {
    fn visible_models(&self, key: &Key, models: impl Iterator<Item = Value>) -> Vec<Value> {
        use crate::models::ShareProviderModelPolicy;
        let Ok(policy) = serde_json::from_str::<Option<ShareProviderModelPolicy>>(&key.policy)
        else {
            return vec![];
        };
        models
            .filter(|row| {
                let Some(id) = model_id(row) else {
                    return false;
                };
                let id = if key.app == "gemini" {
                    id.strip_prefix("models/").unwrap_or(id)
                } else {
                    id
                };
                !self.is_requested_model_blocked(&key.id, &key.app, id)
                    && match &policy {
                        Some(ShareProviderModelPolicy::Single { upstream_model }) => {
                            upstream_model == id
                        }
                        Some(p) => p.request_filter().is_none_or(|f| f.allows(id)),
                        None => true,
                    }
            })
            .collect()
    }

    async fn stale_group(&self, id: &str, app: &str) -> Option<Value> {
        let facts = self
            .catalogs
            .facts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(id.to_owned(), app.to_owned()))
            .cloned()?;
        // Re-check the live binding and its current policy even after a failed
        // refresh. A scope is needed for control reads, never for this projection.
        let key = self
            .catalog_binding(id, app, None, facts.installation.clone(), String::new())
            .await?;
        if key.provider != facts.provider {
            return None;
        }
        let rows = self.visible_models(
            &key,
            facts.models.iter().map(|(id, caps)| public_row(id, caps)),
        );
        Some(json!({"app":app,"state":"stale","updatedAt":facts.updated,"models":rows}))
    }

    pub(crate) async fn catalog_online(
        &self,
        id: &str,
        active: &HashSet<String>,
    ) -> Result<bool, AppError> {
        let conn = self.conn.lock().await;
        let domain = conn
            .query_row(
                "SELECT COALESCE(subdomain,'') FROM shares WHERE share_id=?1",
                params![id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| AppError::Internal(e.to_string()))?
            .ok_or_else(|| AppError::NotFound("Share not found".into()))?;
        Ok(active.contains(&domain))
    }

    pub(crate) async fn browser_catalog(
        &self,
        config: &Config,
        id: &str,
        email: Option<&str>,
        manual: bool,
        online: bool,
    ) -> Result<Value, AppError> {
        let owner = if let Some(email) = email {
            self.lookup_share_owner_email(id)
                .await?
                .is_some_and(|o| o.eq_ignore_ascii_case(email))
        } else {
            false
        };
        let mut apps = Vec::new();
        for app in APPS {
            let version = (app == "codex").then_some("0.177.0");
            let Some(key) = self.catalog_key(id, app, version).await else {
                apps.extend(self.stale_group(id, app).await);
                continue;
            };
            let allowed = if let Some(email) = email {
                self.user_can_invoke_share(email, id, Some(app)).await?
            } else {
                false
            };
            let mode = if !online {
                Read::Peek
            } else if manual {
                Read::Manual
            } else if allowed {
                Read::User
            } else {
                Read::Peek
            };
            let Some(value) = self.catalog_read(config, &key, mode).await else {
                apps.push(
                    self.stale_group(id, app)
                        .await
                        .unwrap_or_else(|| json!({"app":app,"state":"pending","models":[]})),
                );
                continue;
            };
            let Ok(doc) = serde_json::from_slice::<Value>(&value.body) else {
                continue;
            };
            let rows = doc[if version.is_some() { "models" } else { "data" }]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(public_model);
            let rows = self.visible_models(&key, rows);
            let mut group = json!({
                "app":app, "updatedAt":value.updated,
                "state":if online && value.when.elapsed().as_secs()<TTL {"ready"} else {"stale"},
                "models":rows
            });
            if owner
                && let Some(handle) = self.catalogs.slot(&key, Read::Peek)
                && let Ok(slot) = handle.refresh.try_lock()
            {
                group["filtered"] = json!(value.filtered);
                group["cache"] = json!({"reads":slot.reads,"hits":slot.hits,"refreshes":slot.refreshes,"errors":slot.errors});
            }
            apps.push(group);
        }
        Ok(
            json!({"shareId":id,"apps":apps,"supported":!apps.is_empty() || self.catalogs.scopes.read().unwrap_or_else(|e|e.into_inner()).contains_key(id)}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_thinking_requires_a_catalog_declaration() {
        assert!(!explicitly_no_thinking(&json!({"id":"test"})));
        assert!(!explicitly_no_thinking(
            &json!({"supported_reasoning_levels":[{"effort":"low"}]})
        ));
        assert!(explicitly_no_thinking(&json!({"supports_reasoning":false})));
        assert!(!explicitly_no_thinking(
            &json!({"supported_reasoning_levels":[]})
        ));
        assert!(explicitly_no_thinking(
            &json!({"reasoningEfforts":["none"]})
        ));
    }

    #[test]
    fn only_discloses_listed_capabilities() {
        assert!(public_model(&json!({"slug":"hidden","visibility":"hide"})).is_none());
        let out = public_model(&json!({
            "slug":"one", "base_instructions":"private", "account":"private",
            "input_modalities":["image"],
            "supported_reasoning_levels":[{"effort":"low","description":"private"}]
        }))
        .unwrap();
        assert_eq!(out["reasoning"][0], "low");
        assert!(!out.to_string().contains("private"));
    }
    #[test]
    fn only_manual_catalog_refresh_signs_buddy_recheck() {
        let key = Key {
            id: "share".into(),
            installation: "test".into(),
            domain: "domain".into(),
            scope: "scope".into(),
            revision: 1,
            provider: "id&refreshBuddy=false".into(),
            app: "codex".into(),
            version: Some("0.177.0".into()),
            blocks: 0,
            policy: "null".into(),
            zen: false,
        };
        for purpose in [
            CatalogRead::Normal,
            CatalogRead::Manual,
            CatalogRead::ZenProbes,
        ] {
            let path = purpose.path(&key);
            let pairs = url::form_urlencoded::parse(path.split_once('?').unwrap().1.as_bytes())
                .collect::<std::collections::HashMap<_, _>>();
            assert_eq!(pairs["providerId"], key.provider);
            assert_eq!(
                pairs.get("refreshBuddy").map(|s| s.as_ref()),
                (purpose == CatalogRead::Manual).then_some("true")
            );
            assert_eq!(
                pairs.contains_key("zenTestProbes"),
                purpose == CatalogRead::ZenProbes
            );
        }
    }
    impl Catalogs {
        pub(crate) async fn seed_market_catalog(&self, id: &str, models: HashSet<String>) {
            self.seed_app_catalog(id, "install", 1, "codex", models)
                .await;
        }
        pub(crate) async fn seed_app_catalog(
            &self,
            id: &str,
            installation: &str,
            revision: i64,
            app: &str,
            models: HashSet<String>,
        ) {
            let key = Key {
                id: id.into(),
                installation: installation.into(),
                domain: "test".into(),
                scope: "a".repeat(64),
                revision,
                provider: "provider".into(),
                app: app.into(),
                version: None,
                blocks: 0,
                policy: "null".into(),
                zen: false,
            };
            self.observe(id, installation, Some(key.scope.clone()))
                .await;
            let handle = self.slot(&key, Read::Manual).unwrap();
            let value = Arc::new(Catalog {
                no_thinking: Default::default(),
                when: Instant::now(),
                body: Bytes::new(),
                filtered: vec![],
                etag: String::new(),
                models,
                updated: 100,
            });
            *handle.current.write().unwrap() = Some(value);
        }
    }

    #[tokio::test]
    async fn market_respects_a_fresh_denial_during_catalog_refresh() {
        let cache = Catalogs::default();
        cache
            .seed_market_catalog("share", ["allowed".to_owned()].into())
            .await;
        let handle = cache.slots.read().unwrap().values().next().unwrap().clone();
        let _refresh = handle.refresh.lock().await;
        let status = |rev, model: &str| {
            cache.market_support("share", "install", rev, "codex", "provider", model)
        };
        assert_eq!(status(1, "allowed"), Some((true, 100)));
        assert_eq!(status(1, "denied"), Some((false, 100)));
        assert_eq!(status(2, "denied"), None);
        cache
            .observe("share", "install", Some("b".repeat(64)))
            .await;
        assert_eq!(status(1, "allowed"), None);
    }

    #[test]
    fn idle_warmup_and_retry_limits() {
        let mut slot = Slot::default();
        assert!(slot.should_fetch(Read::Maintain));
        assert!(!slot.should_fetch(Read::Peek));
        slot.attempt = Some(Instant::now());
        assert!(!slot.should_fetch(Read::Manual));
        slot.attempt = Some(Instant::now() - Duration::from_secs(1000));
        assert!(!slot.should_fetch(Read::Maintain));
        slot.attempt = Some(Instant::now() - Duration::from_secs(IDLE));
        assert!(slot.should_fetch(Read::Maintain));
        slot.attempt = Some(Instant::now() - Duration::from_secs(1000));
        slot.used = Some(Instant::now());
        assert!(slot.should_fetch(Read::Maintain));
        slot.value = Some(Arc::new(Catalog {
            no_thinking: Default::default(),
            when: Instant::now() - Duration::from_secs(TTL + 1),
            body: Bytes::new(),
            filtered: vec![],
            etag: String::new(),
            models: Default::default(),
            updated: 0,
        }));
        assert!(!slot.should_fetch(Read::User));
        assert!(slot.should_fetch(Read::Maintain));
        Arc::get_mut(slot.value.as_mut().unwrap()).unwrap().when =
            Instant::now() - Duration::from_secs(MAX_AGE + 1);
        assert!(slot.should_fetch(Read::User));
    }
}

// Read only the current binding's fresh signed catalog. Never load a
// catalog from the network in a market allocation transaction.
impl Catalogs {
    pub(crate) fn no_thinking(&self, id: &str, installation: &str, model: &str) -> bool {
        let scopes = self.scopes.read().unwrap_or_else(|e| e.into_inner());
        let Some((owner, scope, seen)) = scopes.get(id) else {
            return false;
        };
        if owner != installation || seen.elapsed().as_secs() > 660 {
            return false;
        }
        let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
        let model = model.to_ascii_lowercase();
        slots
            .iter()
            .filter(|(k, _)| k.id == id && k.installation == installation && k.scope == *scope)
            .filter_map(|(_, s)| s.current.read().unwrap_or_else(|e| e.into_inner()).clone())
            .filter(|v| v.when.elapsed().as_secs() < TTL)
            .any(|v| v.no_thinking.contains(&model))
    }

    pub(crate) fn market_support(
        &self,
        id: &str,
        installation: &str,
        revision: u64,
        app: &str,
        provider: &str,
        model: &str,
    ) -> Option<(bool, i64)> {
        self.with_market_catalog(
            id,
            installation,
            revision,
            app,
            provider,
            |models, updated| (models.contains(model), updated),
        )
    }
    pub(crate) fn with_market_catalog<T>(
        &self,
        id: &str,
        installation: &str,
        revision: u64,
        app: &str,
        provider: &str,
        read: impl FnOnce(&std::collections::HashSet<String>, i64) -> T,
    ) -> Option<T> {
        let scopes = self.scopes.read().unwrap_or_else(|e| e.into_inner());
        let (owner, scope, seen) = scopes.get(id)?;
        if owner != installation || seen.elapsed().as_secs() > 660 {
            return None;
        }
        let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
        let current = slots
            .iter()
            .filter(|(k, _)| {
                k.id == id
                    && k.installation == installation
                    && k.scope == *scope
                    && k.revision == revision as i64
                    && k.app == app
                    && k.provider == provider
            })
            .filter_map(|(_, s)| {
                let value = s.current.read().unwrap_or_else(|e| e.into_inner());
                value
                    .as_ref()
                    .filter(|v| v.when.elapsed().as_secs() < TTL)
                    .cloned()
            })
            .max_by_key(|v| v.when)?;
        drop(slots);
        drop(scopes);
        Some(read(&current.models, current.updated))
    }
}
