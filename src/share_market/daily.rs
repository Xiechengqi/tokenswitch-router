//! What daily quota (`crate::share_daily`) borrows from the seat product: the
//! per-Share control queue and the rules for a usable Share. The two products
//! share a sequence, never a subscription.
use super::*;
use crate::provider_presentation::{self, PublicProviderIdentity};

pub(crate) fn enqueue_tx(
    conn: &Connection,
    share_id: &str,
    subscription_id: &str,
    entitlement_id: &str,
    email: &str,
    policy: Option<&ShareUserPolicy>,
    now: &str,
) -> Result<String, AppError> {
    let id = Uuid::new_v4().to_string();
    let policy_json = policy
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| AppError::Internal(format!("encode daily grant policy: {error}")))?;
    conn.execute(
        "INSERT INTO share_control_operations (
            id, share_id, share_sequence, entitlement_id, subscription_id, action, email,
            policy_json, status, attempts, created_at, updated_at, next_attempt_at, product)
         SELECT ?1, ?2, COALESCE(MAX(share_sequence), 0) + 1, ?3, ?4, ?5, ?6, ?7,
                'pending', 0, ?8, ?8, ?8, 'daily'
         FROM share_control_operations WHERE share_id = ?2",
        params![
            id,
            share_id,
            entitlement_id,
            subscription_id,
            if policy.is_some() { "upsert" } else { "revoke" },
            email,
            policy_json,
            now
        ],
    )
    .map_err(map_db("enqueue daily grant operation"))?;
    Ok(id)
}

pub(super) fn owns_tx(conn: &Connection, operation_id: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT product = 'daily' FROM share_control_operations WHERE id = ?1",
        params![operation_id],
        |row| row.get(0),
    )
    .map_err(map_db("read control operation product"))
}

/// How long the Client should honour the grant. Only trials end by themselves.
pub(super) fn duration_seconds_tx(
    conn: &Connection,
    operation_id: &str,
) -> Result<Option<u64>, AppError> {
    Ok(conn
        .query_row(
            "SELECT duration_seconds FROM share_daily_operations WHERE operation_id = ?1",
            params![operation_id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()
        .map_err(map_db("read daily grant duration"))?
        .flatten()
        .and_then(|seconds| u64::try_from(seconds).ok()))
}

/// The Client confirmed the operation. Anything but the dispatched terms
/// counts as a refusal: `share_daily` then queues what puts it right.
pub(super) fn applied_tx(
    conn: &Connection,
    operation_id: &str,
    edit_id: &str,
    applied_at_ms: i64,
    effective: Option<&ShareUserPolicy>,
    now: &str,
) -> Result<(), AppError> {
    let patch: String = conn
        .query_row(
            "SELECT patch_json FROM share_edit_requests WHERE id = ?1",
            params![edit_id],
            |row| row.get(0),
        )
        .map_err(map_db("read acknowledged daily grant"))?;
    let operation = serde_json::from_str::<ShareSettingsPatch>(&patch)
        .ok()
        .and_then(|patch| patch.managed_grant)
        .ok_or_else(|| AppError::Internal("acknowledged daily grant is invalid".into()))?;
    let share_id: String = conn
        .query_row(
            "SELECT share_id FROM share_control_operations WHERE id = ?1",
            params![operation_id],
            |row| row.get(0),
        )
        .map_err(map_db("read acknowledged daily Share"))?;
    let policy = match (&operation.action, &operation.policy) {
        (ShareManagedGrantAction::Upsert, Some(requested)) => {
            let policy = match effective {
                Some(policy) => policy.clone(),
                None => control_policy::materialize_policy(
                    requested,
                    operation.duration_seconds,
                    applied_at_ms,
                )?,
            };
            if !control_policy::effective_policy_matches(&operation, applied_at_ms, &policy) {
                return rejected_tx(
                    conn,
                    operation_id,
                    Some("the Client applied different terms"),
                    Some("control_reply_mismatch"),
                    now,
                );
            }
            Some(policy)
        }
        _ => None,
    };
    apply_control_grant_effect(
        conn,
        &share_id,
        if policy.is_some() { "upsert" } else { "revoke" },
        &operation.email,
        &operation.entitlement_id,
        policy.as_ref(),
        Some(applied_at_ms),
        now,
    )?;
    conn.execute(
        "UPDATE share_control_operations
         SET status = 'applied', updated_at = ?2, applied_at = ?2, last_error = NULL
         WHERE id = ?1 AND status = 'dispatched'",
        params![operation_id, now],
    )
    .map_err(map_db("complete daily grant operation"))?;
    crate::share_daily::control::finished_tx(
        conn,
        operation_id,
        parse_time(now)?.timestamp_millis(),
    )
}

/// A retry may already be in the Client's inbox. Retire that edit before
/// closing the operation so it cannot block the next buyer or charge twice.
pub(crate) fn expire_retry_tx(
    conn: &Connection,
    operation_id: &str,
    now: &str,
) -> Result<(), AppError> {
    conn.execute(
        "UPDATE share_edit_requests SET status='cancelled',retired_at=?2,updated_at=?2
         WHERE status='pending' AND id=(SELECT edit_id FROM share_control_operations
             WHERE id=?1 AND status='dispatched')",
        params![operation_id, now],
    )?;
    rejected_tx(
        conn,
        operation_id,
        Some("Client refused activation"),
        None,
        now,
    )
}

/// Never a dead letter: a rejected operation leaves the queue so other buyers
/// are not blocked, and `share_daily` queues a fresh one.
pub(super) fn rejected_tx(
    conn: &Connection,
    operation_id: &str,
    error: Option<&str>,
    code: Option<&str>,
    now: &str,
) -> Result<(), AppError> {
    conn.execute(
        "UPDATE share_control_operations
         SET status = 'rejected', updated_at = ?2, last_error = ?3,
             last_error_code = COALESCE(?4, last_error_code), next_attempt_at = NULL
         WHERE id = ?1 AND status IN ('pending', 'dispatched')",
        params![operation_id, now, error, code],
    )
    .map_err(map_db("reject daily grant operation"))?;
    crate::share_daily::control::finished_tx(
        conn,
        operation_id,
        parse_time(now)?.timestamp_millis(),
    )
}

/// Withdraws whatever is still queued for this subscription. Returns true when
/// some grant may have reached the Client and has to be undone there.
pub(crate) fn withdraw_tx(
    conn: &Connection,
    subscription_id: &str,
    reason: &str,
    now: &str,
) -> Result<bool, AppError> {
    Ok(retire_unconfirmed_grant_tx(conn, subscription_id, reason, now)?.had_dispatched)
}

/// A busy Share or Router answers route checks without a verdict.
const ROUTE_VERDICT_SECS: i64 = 5 * 60;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Route {
    /// Only a successful public probe proves a missing tunnel has returned.
    Online {
        confirmed_ms: Option<i64>,
    },
    Entry,
    Offline,
}

pub(crate) fn route_tx(conn: &Connection, share: &str, now: i64) -> Result<Route, AppError> {
    use crate::share_route_probe::public_path_failure;
    let mut checks = conn.batch_rows(crate::db::By::Share,
        "SELECT status,coalesce(reason,''),checked_at,share_id FROM (
            SELECT status,reason,checked_at,share_id,row_number() OVER (PARTITION BY share_id ORDER BY checked_at DESC,id DESC) AS n
            FROM share_health_checks WHERE share_id IN (SELECT value FROM json_each(?1))
              AND status!='unknown' AND checked_at BETWEEN ?2 AND ?3
        ) WHERE n<=2 ORDER BY n",
        params![share, now - ROUTE_VERDICT_SECS, now],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?.into_iter();
    let Some((status, reason, checked)) = checks.next() else {
        return Ok(Route::Offline);
    };
    if status == "healthy" {
        return Ok(Route::Online {
            confirmed_ms: (reason == "probe_succeeded").then_some(checked * 1000),
        });
    }
    // A single failed recheck can be noise. A missing tunnel is conclusive.
    let blip = matches!(
        reason.as_str(),
        "probe_client_timeout"
            | "probe_client_error"
            | "probe_client_unreachable"
            | "probe_client_rejected"
    ) && checks
        .next()
        .is_some_and(|(status, reason, _)| status == "unhealthy" && public_path_failure(&reason));
    Ok(
        if status == "unhealthy" && (public_path_failure(&reason) || blip) {
            Route::Entry
        } else {
            Route::Offline
        },
    )
}

/// Why buyers cannot use this Share right now, as far as its Client and the
/// route checks tell.
pub(crate) fn blocking_reason_tx(
    conn: &Connection,
    share_id: &str,
    app: &str,
    now: DateTime<Utc>,
) -> Result<Option<String>, AppError> {
    let route = route_tx(conn, share_id, now.timestamp())?;
    blocking_reason_for_route_tx(conn, share_id, app, now, route)
}

pub(crate) fn blocking_reason_for_route_tx(
    conn: &Connection,
    share_id: &str,
    app: &str,
    now: DateTime<Utc>,
    route: Route,
) -> Result<Option<String>, AppError> {
    let availability = evaluate_share_market_service_availability_tx(
        conn,
        share_id,
        app,
        Some(route != Route::Offline),
        None,
        None,
        now,
    )?;
    if availability.blocking_reason.as_deref() == Some("share_inactive")
        && let Some(reason) = availability
            .reasons
            .iter()
            .find(|reason| matches!(reason.as_str(), "share_expired" | "share_tokens_exhausted"))
    {
        return Ok(Some(reason.clone()));
    }
    if route != Route::Entry
        && !(availability.blocking_reason.as_deref() == Some("runtime_stale")
            && crate::share_daily::outage::awaiting_refresh(
                conn,
                share_id,
                now.timestamp_millis(),
            )?)
    {
        return Ok(availability.blocking_reason);
    }
    // Runtime refresh also uses the public URL. Check every blocking reason,
    // including quota and credentials which are tested after freshness.
    let seller = availability.reasons.into_iter().find(|r| {
        !matches!(
            r.as_str(),
            "runtime_stale" | "share_near_expiry" | "model_degraded" | "provider_degraded"
        )
    });
    Ok(Some(seller.unwrap_or_else(|| {
        crate::share_daily::outage::ROUTER_ENTRY.into()
    })))
}

const LAST_SUCCESS: &str = "SELECT MAX(at) AS success FROM (
           SELECT MAX(checked_at) AS at FROM share_model_health_checks
           WHERE share_id = ?1 AND app_type = ?2 AND status IN ('success', 'degraded')
           UNION ALL
           SELECT last_success_at FROM share_request_health_evidence
           WHERE share_id = ?1 AND COALESCE(last_app_type, ?2) = ?2
         )";

/// The last time anything is known to have been served for this App: a probe,
/// or a request, whichever model it used. In seconds.
pub(crate) fn last_success_tx(
    conn: &Connection,
    share_id: &str,
    app: &str,
) -> Result<Option<i64>, AppError> {
    conn.batch_scalar(crate::db::By::Share, LAST_SUCCESS, params![share_id, app])
        .map_err(map_db("read last model success"))
}

/// Whether the last success is so recent that no model has failed three checks
/// since. False while no success is known.
pub(super) fn succeeded_recently_tx(
    conn: &Connection,
    share_id: &str,
    app: &str,
) -> Result<bool, AppError> {
    conn.batch_scalar(crate::db::By::Share,
        &format!("SELECT success IS NOT NULL AND NOT EXISTS(
           SELECT 1 FROM share_model_health_checks
           WHERE share_id = ?1 AND app_type = ?2 AND status = 'failed' AND checked_at > recent.success
           GROUP BY requested_model HAVING COUNT(*) >= 3) FROM ({LAST_SUCCESS}) recent"),
        params![share_id, app],
    )
    .map_err(map_db("read failures since the last success"))
}

/// When every currently fresh model entered its failing streak, in
/// milliseconds: the first failure after the last success, not the third.
pub(crate) fn model_unavailable_since_tx(
    conn: &Connection,
    share_id: &str,
    app: &str,
    now: DateTime<Utc>,
) -> Result<Option<i64>, AppError> {
    let success = last_success_tx(conn, share_id, app)?.unwrap_or(0);
    let now = now.timestamp();
    conn.query_row(
        "WITH starts AS (
           SELECT state.requested_model, MIN(failed.checked_at) AS first_failed_at
           FROM share_model_health_state state
           LEFT JOIN share_model_health_checks failed
             ON failed.share_id = state.share_id
            AND failed.app_type = state.app_type
            AND failed.requested_model = state.requested_model
            AND failed.status = 'failed'
            AND failed.checked_at > ?4
           WHERE state.share_id = ?1 AND state.app_type = ?2 AND state.last_checked_at >= ?3
           GROUP BY state.requested_model
         )
         SELECT CASE WHEN COUNT(*) > 0 AND COUNT(first_failed_at) = COUNT(*)
                     THEN MAX(first_failed_at) * 1000 END
         FROM starts",
        params![
            share_id,
            app,
            now - crate::share_model_health::MODEL_HEALTH_EVIDENCE_FRESHNESS_SECS,
            success.max(now - 24 * 60 * 60)
        ],
        |row| row.get(0),
    )
    .map_err(map_db("read model unavailable start"))
}

/// Both the displayed limits and the recovery time come from one observation.
/// The hard block, like required_app_hard_failure, can come from either source.
fn account_quota(
    metadata: &AppMetadata,
    app: &str,
) -> (
    Option<crate::models::ShareUpstreamQuota>,
    bool,
    bool,
    Option<i64>,
) {
    let Some(id) = metadata
        .bindings
        .get(app)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return (None, false, false, None);
    };
    let candidates = app_provider_candidates(&metadata.providers, app);
    let bound = candidates.iter().find(|p| p.id == id);
    if !candidates.is_empty() && bound.is_none() {
        return (None, false, false, None);
    }
    let runtime = app_runtime(&metadata.runtimes, app);
    let blocked = runtime.and_then(|p| p.quota_blocked) == Some(true)
        || bound.and_then(|p| p.quota_blocked) == Some(true);
    let quota = [
        bound.and_then(|p| p.quota.as_ref()),
        runtime.and_then(|p| p.quota.as_ref()),
    ]
    .into_iter()
    .flatten()
    // A simultaneous copy can lack the request evidence and the reset.
    .max_by_key(|q| {
        (
            q.queried_at,
            q.blocked_reason.as_deref() == Some(crate::account_credits::REASON),
        )
    })
    .cloned();
    let auth_failed = !blocked
        && !bound.is_some_and(|p| !p.enabled)
        && (provider_auth_failed(runtime.and_then(|p| p.health.as_ref()))
            || provider_auth_failed(bound.and_then(|p| p.health.as_ref())));
    // A renewed runtime can be ahead of the provider snapshot. Devin's
    // planPeriodEndAt only describes billing, never account expiry.
    let expiry = |direct: Option<&str>, quota: Option<&crate::models::ShareUpstreamQuota>| {
        parse_provider_expiry(direct)
            .or_else(|| parse_provider_expiry(quota?.subscription_period_end.as_deref()))
    };
    let account_end = runtime
        .and_then(|p| expiry(p.subscription_expires_at.as_deref(), p.quota.as_ref()))
        .or_else(|| {
            bound.and_then(|p| expiry(p.subscription_expires_at.as_deref(), p.quota.as_ref()))
        });
    (
        quota,
        blocked,
        auth_failed,
        account_end.map(|at| at.timestamp_millis()),
    )
}

/// Only the bound runtime's public model ID may appear in a buyer's curl example.
pub(crate) fn sample_model_tx(
    conn: &Connection,
    share: &str,
    app: &str,
) -> Result<Option<String>, AppError> {
    use crate::models::ShareProviderModelPolicy;
    let raw: Option<String> = conn
        .batch_row(crate::db::By::Share,
            "SELECT app_runtimes_json, bindings_json,share_id FROM shares WHERE share_id IN (SELECT value FROM json_each(?1)) AND app_type=?2",
            params![share, app],
            |r| {
                if share_read::bindings(share, r.get(1)?).is_some_and(|map| map.contains_key(app)) {
                    r.get(0)
                } else {
                    Ok(None)
                }
            },
        )
        .optional()?
        .flatten();
    let runtimes = raw
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    let Some(runtime) = app_runtime(&runtimes, app) else {
        return Ok(None);
    };
    let Some(probe) = &runtime.model_probe else {
        return Ok(None);
    };
    let model = &probe.wire_model;
    let allowed = match &runtime.model_policy {
        Some(ShareProviderModelPolicy::Single { upstream_model }) => upstream_model == model,
        Some(ShareProviderModelPolicy::Passthrough { request_filter }) => {
            request_filter.as_ref().is_none_or(|f| f.allows(model))
        }
        None => false,
    };
    Ok((allowed && !model.trim().is_empty()).then(|| model.clone()))
}

#[derive(Clone)]
pub(crate) struct DailyShare {
    pub installation: String,
    pub owner_email: String,
    pub name: Option<String>,
    pub account_end_ms: Option<i64>,
    pub expires_ms: Option<i64>,
    pub app: String,
    pub bound_provider: Option<String>,
    pub parallel_limit: Option<i64>,
    /// The Share enforces per-operation permissions, so a grant must name them.
    pub adopted: bool,
    pub grants: BTreeMap<String, ShareUserGrant>,
    pub capability: Option<ShareMarketAppCapability>,
    pub quota: Option<crate::models::ShareUpstreamQuota>,
    pub quota_blocked: bool,
    pub authentication_failed: bool,
    pub tokens_exhausted: bool,
    /// As the Client reports it, only to compare with what was sold. Pages
    /// show `identity()`, which does not take a self-entered source's word.
    pub reported: PublicProviderIdentity,
    /// A self-entered source: neither its plan nor its limits can be confirmed.
    pub custom: bool,
    /// The same by the profile calls run on. None when it was not reported.
    pub custom_profile: Option<bool>,
    /// What the seller calls a self-entered source.
    pub custom_name: Option<String>,
}

impl DailyShare {
    /// Brand and logo as any visitor may see them.
    pub(crate) fn identity(&self) -> PublicProviderIdentity {
        if self.custom {
            provider_presentation::custom_source()
        } else {
            self.reported.clone()
        }
    }

    /// The plan buyers may rely on.
    pub(crate) fn level(&self) -> Option<&str> {
        self.capability
            .as_ref()
            .filter(|_| !self.custom)?
            .subscription_level
            .as_deref()
    }
}

/// The seller's own words, short and on one line. An address is not a name.
fn custom_name(metadata: &AppMetadata, reported: &PublicProviderIdentity) -> Option<String> {
    reported.family_id.as_ref()?;
    let name: String = reported
        .display_name
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !hidden(*c))
        .collect();
    let name = name.split(' ').filter(|word| !word.is_empty());
    let name: String = name
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect();
    let text = name.to_lowercase();
    let providers = &metadata.providers;
    let address = text.contains("://")
        || (providers.claude.iter())
            .chain(&providers.codex)
            .chain(&providers.gemini)
            .filter_map(|p| url::Url::parse(p.api_url.as_deref()?).ok())
            .filter_map(|url| url.host_str().map(str::to_lowercase))
            .any(|host| text.contains(&host));
    (!address && !name.is_empty()).then(|| name.trim_end().to_owned())
}

/// Control characters, and the marks that reorder or hide the text around them.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

pub(crate) fn share_tx(conn: &Connection, share_id: &str) -> Result<Option<DailyShare>, AppError> {
    conn.page_value(share_id, || read_share(conn, share_id))
}

fn read_share(conn: &Connection, share_id: &str) -> Result<Option<DailyShare>, AppError> {
    let row = conn
        .batch_row(crate::db::By::Share,
            "SELECT installation_id, owner_email, app_type, parallel_limit,
                    capability_policy_json IS NOT NULL,
                    COALESCE(user_grants_json, '{}'), COALESCE(bindings_json, '{}'),
                    app_runtimes_json, app_providers_json, token_limit>=0 AND tokens_used>=token_limit,
                    subdomain, expires_at, market_source_json, share_access_policy_version,share_id
             FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))",
            params![share_id],
            |row| {
                let version = share_read::version(row, 13, share_id)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, bool>(4)? || version >= crate::models::GRANT_CAPABILITY_CONTRACT_VERSION,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, bool>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, Option<String>>(12)?,
                ))
            },
        )
        .optional()
        .map_err(map_db("read daily Share"))?;
    let Some((
        installation,
        owner_email,
        app,
        parallel_limit,
        adopted,
        grants,
        bindings,
        runtimes,
        providers,
        tokens_exhausted,
        name,
        expires_at,
        source,
    )) = row
    else {
        return Ok(None);
    };
    let metadata = AppMetadata::with_bindings(
        share_read::bindings(share_id, Some(bindings)).unwrap_or_default(),
        runtimes.as_deref(),
        providers.as_deref(),
    );
    let (quota, quota_blocked, authentication_failed, account_end_ms) =
        account_quota(&metadata, &app);
    let capability = app_capabilities(&metadata, &app, false)
        .into_iter()
        .find(|capability| capability.app == app);
    let source = source.and_then(|raw| serde_json::from_str(&raw).ok());
    let custom =
        provider_presentation::is_custom(&metadata.bindings, &metadata.providers, source.as_ref());
    let reported = metadata.public_identity();
    Ok(Some(DailyShare {
        installation,
        owner_email: owner_email.trim().to_ascii_lowercase(),
        name,
        account_end_ms,
        expires_ms: parse_provider_expiry(Some(&expires_at))
            .filter(|at| chrono::Datelike::year(at) < 2090)
            .map(|at| at.timestamp_millis()),
        bound_provider: metadata.bindings.get(&app).cloned(),
        app,
        parallel_limit: parallel_limit.filter(|limit| *limit > 0),
        adopted,
        grants: serde_json::from_str(&grants).unwrap_or_default(),
        capability,
        quota,
        quota_blocked,
        authentication_failed,
        tokens_exhausted,
        custom,
        custom_profile: provider_presentation::custom_profile(source.as_ref()),
        custom_name: if custom {
            custom_name(&metadata, &reported)
        } else {
            None
        },
        reported,
    }))
}

/// Conditions that do not depend on the moment: a healthy Share that fails
/// one of these can never be sold. The Token Market is not one of them: the
/// seller may list the same Share there as well.
pub(crate) fn unsellable_reason_tx(
    conn: &Connection,
    share_id: &str,
) -> Result<Option<&'static str>, AppError> {
    let (status, free): (String, bool) = conn
        .batch_row(crate::db::By::Share,
            "SELECT share_status, COALESCE(free_access, 0),share_id FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))",
            params![share_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(map_db("read daily Share status"))?;
    if status != "active" {
        return Ok(Some("share_inactive"));
    }
    if ensure_share_market_app_scope_supported_tx(conn, share_id).is_err() {
        return Ok(Some("client_upgrade_required"));
    }
    if free || pending_free_access_tx(conn, share_id)? {
        return Ok(Some("free_access"));
    }
    let other: Option<&'static str> = conn
        .batch_scalar::<i64>(crate::db::By::Share,
            "SELECT CASE
                WHEN EXISTS(SELECT 1 FROM share_market_listings
                    WHERE share_id = ?1 AND status = 'active' AND deleted_at IS NULL)
                  OR EXISTS(SELECT 1 FROM share_market_subscriptions
                    WHERE share_id = ?1 AND status NOT IN ('released', 'grant_failed')) THEN 1
                WHEN EXISTS(SELECT 1 FROM online_client_leases lease JOIN shares ON shares.share_id = ?1
                    WHERE lease.installation_id = shares.installation_id AND lease.released_at IS NULL) THEN 2
                ELSE 0 END",
            params![share_id],
        )
        .map(|kind| match kind {
            1 => Some("seat_listing"),
            2 => Some("client_lease"),
            _ => None,
        })
        .map_err(map_db("check other products on a daily Share"))?;
    Ok(other)
}

/// The tariff that meters this Share's grants: with tools and images where the
/// Client can price them, text only otherwise. None until it has acknowledged
/// one.
pub(crate) fn tariff_tx(
    conn: &Connection,
    share_id: &str,
) -> Result<Option<&'static str>, AppError> {
    let installation: String = conn
        .batch_row(crate::db::By::Share,
            "SELECT installation_id,share_id FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))",
            params![share_id],
            |row| row.get(0),
        )
        .map_err(map_db("read daily Share installation"))?;
    crate::store::share_value_quotas::acknowledged_tariff(conn, &installation)
}

/// Sends what was just queued now instead of at the worker's next pass. The
/// worker is the safety net, so a failure here costs seconds, not the order.
/// Kept on the heap: every order ends here, and what it takes to reach a
/// Client would otherwise be part of the frame of each caller above it.
pub(crate) fn deliver(state: &ServerState) -> futures_util::future::BoxFuture<'_, ()> {
    Box::pin(async move {
        if let Err(error) = run_once(state).await {
            tracing::warn!(%error, "immediate daily grant delivery failed");
        }
    })
}

pub(crate) fn daily_apps() -> Vec<String> {
    market_allowed_apps()
}
