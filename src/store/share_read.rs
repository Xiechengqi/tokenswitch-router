//! Projections of stored data only. Never use recovery for incoming descriptors.
use super::*;
use crate::models::{
    ProviderModelProbe, ShareAppProvider, ShareProviderHealth, ShareUpstreamQuota,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::{LazyLock, Mutex};

pub(super) fn warn(id: &str, field: &'static str, kind: &'static str) {
    const INTERVAL: StdDuration = StdDuration::from_secs(600);
    const LIMIT: usize = 4096;
    static SEEN: LazyLock<Mutex<HashMap<(String, &'static str), StdInstant>>> =
        LazyLock::new(Default::default);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let key = (id.to_owned(), field);
    if seen.get(&key).is_some_and(|t| t.elapsed() < INTERVAL) {
        return;
    }
    if seen.len() >= LIMIT {
        seen.retain(|_, t| t.elapsed() < INTERVAL);
        if seen.len() >= LIMIT {
            return;
        }
    }
    seen.insert(key, StdInstant::now());
    drop(seen);
    let safe = id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let share_id = if safe {
        id.to_owned()
    } else {
        gateway_share_label(id)
    };
    tracing::warn!(%share_id, field, kind, "invalid stored Share field");
}

pub(super) struct Snapshot<'a> {
    id: &'a str,
    version: u16,
    // A missing provider cannot prove a change of account or execution identity.
    pub lost: bool,
    pub cleaned: bool,
}

impl<'a> Snapshot<'a> {
    pub fn new(id: &'a str, version: u16) -> Self {
        Self {
            id,
            version,
            lost: false,
            cleaned: false,
        }
    }

    fn lost(&mut self, field: &'static str) {
        self.lost = true;
        warn(self.id, field, "provider");
    }

    // Only visit the JSON tree when the normal typed decode failed.
    fn decode<T: DeserializeOwned + Default>(
        &mut self,
        raw: Option<String>,
        field: &'static str,
        recover: impl FnOnce(&mut Self, serde_json::Map<String, Value>) -> T,
    ) -> T {
        let Some(raw) = raw else {
            return T::default();
        };
        if let Ok(v) = serde_json::from_str(&raw) {
            return v;
        }
        self.cleaned = true;
        match serde_json::from_str(&raw) {
            Ok(Value::Object(v)) => recover(self, v),
            _ => {
                self.lost(field);
                T::default()
            }
        }
    }

    fn entry<T: DeserializeOwned>(&mut self, mut v: Value, field: &'static str) -> Option<T> {
        if let Ok(p) = T::deserialize(&v) {
            return Some(p);
        }
        if let Some(m) = v.as_object_mut() {
            if let Some(q) = m
                .get("quota")
                .filter(|q| !q.is_null() && ShareUpstreamQuota::deserialize(*q).is_err())
            {
                if crate::account_credits::inferred(
                    m.get("quotaBlocked").and_then(Value::as_bool),
                    q["blockedReason"].as_str(),
                ) {
                    m.remove("quotaBlocked");
                }
                m.remove("quota");
                warn(self.id, field, "quota");
            }
            if m.get("health")
                .is_some_and(|h| !h.is_null() && ShareProviderHealth::deserialize(h).is_err())
            {
                m.remove("health");
                warn(self.id, field, "health");
            }
            if m.get("modelProbe")
                .is_some_and(|p| !p.is_null() && ProviderModelProbe::deserialize(p).is_err())
            {
                m.remove("modelProbe");
                warn(self.id, field, "model_probe");
            }
        }
        serde_json::from_value(v).map_err(|_| self.lost(field)).ok()
    }

    fn clean_quota(
        &mut self,
        field: &'static str,
        provider: Option<&str>,
        quota: &mut Option<ShareUpstreamQuota>,
        blocked: &mut Option<bool>,
    ) {
        if validate_share_quota_projection(self.version, provider, quota.as_ref()).is_err() {
            crate::account_credits::clear_inferred(blocked, quota);
            *quota = None;
            self.cleaned = true;
            warn(self.id, field, "quota");
        }
    }

    fn clean_app(
        &mut self,
        field: &'static str,
        app: &str,
        provider: Option<&str>,
        quota: &mut Option<ShareUpstreamQuota>,
        blocked: &mut Option<bool>,
        probe: &mut Option<ProviderModelProbe>,
    ) {
        self.clean_quota(field, provider, quota, blocked);
        if probe
            .as_ref()
            .is_some_and(|p| validate_provider_model_probe(app, p).is_err())
        {
            *probe = None;
            self.cleaned = true;
            warn(self.id, field, "model_probe");
        }
    }

    pub fn upstream(&mut self, raw: Option<String>) -> Option<ShareUpstreamProvider> {
        const FIELD: &str = "upstream_provider_json";
        let mut p: ShareUpstreamProvider =
            self.decode(raw, FIELD, |s, v| s.entry(Value::Object(v), FIELD))?;
        self.clean_quota(
            FIELD,
            p.provider_type.as_deref(),
            &mut p.quota,
            &mut p.quota_blocked,
        );
        Some(p)
    }

    pub fn runtimes(&mut self, raw: Option<String>, requests: bool) -> ShareAppRuntimes {
        const FIELD: &str = "app_runtimes_json";
        let mut apps: ShareAppRuntimes = self.decode(raw, FIELD, |s, values| {
            let mut apps = ShareAppRuntimes::default();
            for (key, v) in values {
                let slot = match key.as_str() {
                    "claude" => &mut apps.claude,
                    "codex" => &mut apps.codex,
                    "gemini" => &mut apps.gemini,
                    "kiro" => &mut apps.kiro,
                    "cursor" => &mut apps.cursor,
                    "antigravity" => &mut apps.antigravity,
                    "copilot" => &mut apps.copilot,
                    _ => {
                        s.lost(FIELD);
                        continue;
                    }
                };
                if !v.is_null() {
                    *slot = s.entry(v, FIELD);
                }
            }
            apps
        });
        if requests {
            crate::account_credits::for_requests(&mut apps);
        }
        // Match the write validators. All slots still get structural recovery above.
        for (app, p) in [
            ("claude", &mut apps.claude),
            ("codex", &mut apps.codex),
            ("gemini", &mut apps.gemini),
        ] {
            if let Some(p) = p {
                self.clean_app(
                    FIELD,
                    app,
                    p.provider_type.as_deref(),
                    &mut p.quota,
                    &mut p.quota_blocked,
                    &mut p.model_probe,
                );
            }
        }
        apps
    }

    pub fn providers(&mut self, raw: Option<String>) -> ShareAppProviders {
        const FIELD: &str = "app_providers_json";
        let mut apps: ShareAppProviders = self.decode(raw, FIELD, |s, values| {
            let mut apps = ShareAppProviders::default();
            for (key, v) in values {
                let group = match key.as_str() {
                    "claude" => &mut apps.claude,
                    "codex" => &mut apps.codex,
                    "gemini" => &mut apps.gemini,
                    _ => {
                        s.lost(FIELD);
                        continue;
                    }
                };
                let Value::Array(entries) = v else {
                    s.lost(FIELD);
                    continue;
                };
                // An unreadable duplicate must not make a binding unique.
                let mut lost_ids = HashSet::new();
                for entry in entries {
                    let id = entry["id"].as_str().map(str::to_owned);
                    if let Some(provider) = s.entry::<ShareAppProvider>(entry, FIELD) {
                        group.push(provider);
                    } else if let Some(id) = id {
                        lost_ids.insert(id);
                    }
                }
                group.retain(|p| !lost_ids.contains(&p.id));
            }
            apps
        });
        for (app, group) in [
            ("claude", &mut apps.claude),
            ("codex", &mut apps.codex),
            ("gemini", &mut apps.gemini),
        ] {
            for p in group {
                self.clean_app(
                    FIELD,
                    app,
                    p.provider_type.as_deref(),
                    &mut p.quota,
                    &mut p.quota_blocked,
                    &mut p.model_probe,
                );
            }
        }
        apps
    }
}

#[derive(Default)]
pub(crate) struct Access {
    pub version: u16,
    pub(super) adjusted_version: bool,
    pub bindings: BTreeMap<String, String>,
    pub(super) bindings_unreadable: bool,
    pub(super) dropped_binding: bool,
    pub grants: BTreeMap<String, ShareUserGrant>,
    pub policy: Option<crate::share_capabilities::ShareCapabilityPolicy>,
}

// Migration 0020 used 0/1 before this column held a contract version.
pub(crate) fn version(row: &Row<'_>, column: usize, id: &str) -> crate::db::Result<u16> {
    Ok(project_version(row.get(column)?, id).0)
}

fn project_version(raw: crate::db::types::Value, id: &str) -> (u16, bool) {
    use crate::db::types::Value::Integer;
    let projected = match raw {
        Integer(0 | 1) => return (12, false),
        Integer(v) if v > i64::from(SHARE_CONTRACT_VERSION) => SHARE_CONTRACT_VERSION,
        Integer(v) if v >= i64::from(MIN_SHARE_CONTRACT_VERSION) => return (v as u16, false),
        _ => 12,
    };
    warn(id, "share_access_policy_version", "version");
    (projected, true)
}

pub(crate) fn bindings(id: &str, raw: Option<String>) -> Option<BTreeMap<String, String>> {
    read_bindings(id, raw).map(|(map, _)| map)
}

fn read_bindings(id: &str, raw: Option<String>) -> Option<(BTreeMap<String, String>, bool)> {
    let Ok(mut map) = parse_share_bindings(raw) else {
        warn(id, "bindings_json", "decode");
        return None;
    };
    let count = map.len();
    map.retain(|app, provider| validate_share_binding(app, provider).is_ok());
    let dropped = count != map.len();
    if dropped {
        warn(id, "bindings_json", "binding");
    }
    Some((map, dropped))
}

fn grants(id: &str, version: u16, raw: Option<String>) -> Option<BTreeMap<String, ShareUserGrant>> {
    const FIELD: &str = "user_grants_json";
    if raw.as_deref().is_none_or(|v| v.trim().is_empty()) {
        warn(id, FIELD, "missing");
        return Some(BTreeMap::new());
    }
    let mut grants = parse_share_user_grants(raw).ok()?;
    if grants.iter().any(|(key, g)| {
        !key.eq_ignore_ascii_case(&g.email)
            || g.policy.parallel_limit == Some(0)
            || g.policy.token_limit == Some(0)
            || g.policy
                .value_quota
                .as_ref()
                .is_some_and(|q| g.policy.token_limit.is_some() || q.limit_picos().is_err())
    }) {
        return None;
    }
    if normalize_share_grants(version, &mut grants).is_err() {
        warn(id, FIELD, "policy");
        clear_shadow_metering(version, &mut grants);
    } else if version >= crate::models::GRANT_CAPABILITY_CONTRACT_VERSION {
        // The strict validator already checked every projected operation.
        return Some(grants);
    }
    for grant in grants.values_mut() {
        if version < crate::models::GRANT_CAPABILITY_CONTRACT_VERSION
            && grant.effective_operations.is_none()
        {
            continue;
        }
        let allowed = grant
            .policy
            .allowed_operations
            .as_deref()
            .unwrap_or_default();
        let effective = grant.effective_operations.get_or_insert_with(Vec::new);
        let count = effective.len();
        if !grant.active
            || crate::share_capabilities::validate_operations(allowed).is_err()
            || crate::share_capabilities::validate_operations(effective).is_err()
        {
            effective.clear();
        } else {
            effective.retain(|op| allowed.contains(op));
        }
        if count != effective.len() {
            warn(id, FIELD, "operations");
        }
    }
    Some(grants)
}

// Invocation checks use share_bindings. A damaged JSON copy only prevents
// readers that need the provider inventory from using this Share.
pub(super) fn access(
    row: &Row<'_>,
    id: &str,
    [v, b, g, p]: [usize; 4],
) -> crate::db::Result<Option<Access>> {
    let (version, adjusted_version) = project_version(row.get(v)?, id);
    let Some(mut grants) = grants(id, version, row.get(g)?) else {
        warn(id, "user_grants_json", "access");
        return Ok(None);
    };
    let policy = row
        .get::<_, Option<String>>(p)?
        .map(|raw| serde_json::from_str(&raw))
        .transpose();
    let policy = match policy {
        Ok(policy) if validate_share_contract(version, policy.as_ref()).is_ok() => policy,
        _ => {
            warn(id, "capability_policy_json", "policy");
            for grant in grants.values_mut() {
                if let Some(ops) = &mut grant.effective_operations {
                    ops.clear();
                }
            }
            Some(Default::default())
        }
    };
    let bindings = read_bindings(id, row.get(b)?);
    let bindings_unreadable = bindings.is_none();
    let (bindings, dropped_binding) = bindings.unwrap_or_default();
    Ok(Some(Access {
        version,
        adjusted_version,
        policy,
        grants,
        bindings_unreadable,
        dropped_binding,
        bindings,
    }))
}

pub(super) fn required_access(
    row: &Row<'_>,
    id: &str,
    columns: [usize; 4],
) -> crate::db::Result<Access> {
    access(row, id, columns)?.ok_or_else(|| {
        crate::db::Error::FromSqlConversionFailure(
            columns[2],
            crate::db::types::Type::Text,
            "parse canonical Share user grants failed".into(),
        )
    })
}

pub(crate) fn bound_access(
    row: &Row<'_>,
    id: &str,
    columns: [usize; 4],
) -> crate::db::Result<Option<Access>> {
    Ok(access(row, id, columns)?.filter(|a| !a.bindings_unreadable))
}

pub(super) enum Purpose<'a> {
    Page(Option<&'a str>),
    Supply,
    Observe,
    Sample(&'a mut HashSet<String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReconciliationScope {
    Full,
    AccessOnly,
    Unavailable,
}

pub(crate) struct ReconciliationShare {
    pub status: String,
    pub owner_email: String,
    pub grants: Option<String>,
    pub scope: ReconciliationScope,
}

// Only a missing row means the Share was deleted. A cleaned snapshot cannot
// support comparisons with the immutable contract, but leaves access intact.
pub(crate) fn reconciliation(
    c: &Connection,
    id: &str,
) -> Result<Option<ReconciliationShare>, AppError> {
    Ok(c.query_row(
        "SELECT share_status, COALESCE(owner_email,''), user_grants_json,
            share_access_policy_version, bindings_json, capability_policy_json,
            app_runtimes_json, app_providers_json FROM shares WHERE share_id=?1",
        params![id],
        |r| {
            let grants: Option<String> = r.get(2)?;
            let scope = if let Some(a) = access(r, id, [3, 4, 2, 5])?
                && grants.as_deref().is_some_and(|v| !v.trim().is_empty())
            {
                let mut snapshot = Snapshot::new(id, a.version);
                snapshot.runtimes(r.get(6)?, false);
                snapshot.providers(r.get(7)?);
                if a.bindings_unreadable || snapshot.cleaned {
                    ReconciliationScope::AccessOnly
                } else {
                    ReconciliationScope::Full
                }
            } else {
                ReconciliationScope::Unavailable
            };
            Ok(ReconciliationShare {
                status: r.get(0)?,
                owner_email: r.get(1)?,
                grants,
                scope,
            })
        },
    )
    .optional()?)
}
