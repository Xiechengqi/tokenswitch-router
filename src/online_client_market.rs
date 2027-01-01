//! Online Client supply. Installation IDs address the physical control plane.
//! Lease IDs scope every customer URL, wallet contract and cleanup decision.
use crate::market_platform_contracts as wallet;
use crate::{
    ServerState,
    db::{Connection, OptionalExtension, Transaction, params},
    error::AppError,
    market_provider_contacts::{CONTACT_WINDOW, provider_contacts},
    models::AuthSession,
    share_daily::{maintenance, views::client_share_use},
};
use axum::{
    Json, Router,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use chrono::{Datelike, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub(crate) mod ai_reach;
pub(crate) mod changes;
pub(crate) mod console;
mod entry;
pub(crate) mod expiry;
pub(crate) mod idle;
pub(crate) mod lifecycle;
pub(crate) mod moves;
pub(crate) mod outage;
pub(crate) mod price_changes;
mod reconcile;
#[cfg(test)]
pub(crate) use reconcile::apply_egress;
pub(crate) use reconcile::run;
mod record;
pub(crate) use record::{RentalRecord, of as rental_records, reclaimed_early_tx};
mod seller;
mod shares;
mod upgrades;
pub(crate) use shares::{
    allow_traffic, bind_share, check_nonce, check_share_id, namespace, rented_shares, share_owner,
    share_workspace_sql,
};

trait Database<T> {
    fn market(self) -> Result<T, AppError>;
}
impl<T> Database<T> for crate::db::Result<T> {
    fn market(self) -> Result<T, AppError> {
        self.map_err(|e| AppError::Internal(format!("online Client Market database: {e}")))
    }
}
type Reply = Result<Json<Value>, AppError>;
fn conflict(s: &str) -> AppError {
    AppError::Conflict(s.into())
}
fn missing() -> AppError {
    AppError::NotFound("online Client rental not found".into())
}
async fn actor(s: &ServerState, h: &HeaderMap) -> Result<AuthSession, AppError> {
    crate::api::resolve_router_session(s, h)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))
}
pub fn router() -> Router<ServerState> {
    Router::new()
        .merge(moves::routes())
        .route(
            "/v1/client-market/online/listings",
            get(listings).layer(axum::middleware::from_fn(
                crate::client_market_audit::private_response,
            )),
        )
        .route(
            "/v1/client-market/online/installations/:id/preflight",
            post(preflight),
        )
        .route(
            "/v1/client-market/online/installations/:id/verify-provider",
            post(verify_listing_provider),
        )
        .route(
            "/v1/client-market/online/installations/:id/retry",
            post(retry),
        )
        .route(
            "/v1/client-market/online/installations/:id/listing",
            get(listing_status)
                .post(list)
                .delete(unlist)
                .patch(seller::update_listing),
        )
        .route(
            "/v1/client-market/online/installations/:id/listing/pause",
            post(seller::pause),
        )
        .route(
            "/v1/client-market/online/installations/:id/listing/resume",
            post(seller::resume),
        )
        .route(
            "/v1/client-market/online/installations/:id/quote",
            post(quote),
        )
        .route("/v1/client-market/online/quotes/:id/commit", post(commit))
        .route(
            "/v1/client-market/online/leases",
            get(mine).layer(axum::middleware::from_fn(
                crate::client_market_audit::private_response,
            )),
        )
        .route(
            "/v1/client-market/online/seller-inventory",
            get(seller_inventory),
        )
        .route("/v1/client-market/online/leases/:id/keep", post(idle::keep))
        .route(
            "/v1/client-market/online/leases/:id/onboarding",
            post(onboarding),
        )
        .route(
            "/v1/client-market/online/leases/:id/upgrade",
            post(upgrades::start),
        )
        .route(
            "/v1/client-market/online/leases/:id/upgrade/status",
            get(upgrades::status),
        )
        .route(
            "/v1/client-market/online/leases/:id/restart",
            post(upgrades::restart),
        )
        .route(
            "/v1/client-market/online/leases/:id/restart/status",
            get(upgrades::restart_status),
        )
        .route("/v1/client-market/online/leases/:id/end", post(end))
        .route(
            "/v1/client-market/online/leases/:id/price-change/withdraw",
            post(price_changes::withdraw),
        )
        .route(
            "/v1/client-market/online/leases/:id/reclaim",
            post(seller::reclaim),
        )
        .route(
            "/v1/client-market/online/leases/:id/reclaim/cancel",
            post(seller::cancel_reclaim),
        )
        .route("/v1/client-market/online/egress/:challenge", post(egress))
        .layer(axum::middleware::from_fn(
            crate::client_market_audit::private_response,
        ))
}
#[derive(Deserialize, Serialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Hardware {
    arch: String,
    cpu: Option<f64>,
    memory_bytes: Option<f64>,
    disk_bytes: Option<f64>,
}
impl Hardware {
    fn validate(&self) -> Result<(), AppError> {
        if !matches!(self.arch.as_str(), "x86_64" | "aarch64")
            || [self.cpu, self.memory_bytes, self.disk_bytes]
                .into_iter()
                .flatten()
                .any(|x| !x.is_finite() || x <= 0.0 || x > 9_007_199_254_740_991.0)
        {
            return Err(conflict("invalid hardware snapshot"));
        }
        Ok(())
    }
}
#[derive(Deserialize, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grant {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    buyer_id: Option<String>,
    lease_id: String,
    tenant_email: String,
    alias: String,
    expires_at: i64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientStatus {
    move_accounts: Option<usize>,
    move_providers: Option<usize>,
    move_shares: Option<usize>,
    #[serde(default)]
    exclusive_management: bool,
    #[serde(default)]
    upgrade_busy: bool,
    awaiting_return: Option<String>,
    capability: String,
    #[serde(default)]
    owner_rental: bool,
    /// The Client accepts a grant on its own subdomain (`grant.alias` equal to
    /// its tunnel subdomain) instead of only a `rent-…` alias.
    #[serde(default)]
    physical_host_lease: bool,
    owner_email: String,
    listed_owner: Option<String>,
    sequence: i64,
    grant: Option<Grant>,
    running_lease: Option<String>,
    switching: bool,
    fenced: bool,
    cleanup_safe: bool,
    hardware: Option<Hardware>,
    #[serde(default)]
    ai_reach: Value,
    events: Vec<AccessEvent>,
    version: String,
}
#[derive(Deserialize)]
struct AccessEvent {
    #[serde(default)]
    occurrences: Option<u32>,
    id: String,
    kind: String,
    at: i64,
}
async fn rpc(s: &ServerState, id: &str, path: &str, body: Value) -> Result<ClientStatus, AppError> {
    let timeout = match path {
        "/_ctl/market/command" => 15,
        _ => 3,
    };
    let status: ClientStatus = control(s, id, path, body, timeout).await?;
    if status.capability != "marketLeaseV1" {
        return Err(conflict("Client does not support marketLeaseV1"));
    }
    Ok(status)
}
pub(crate) async fn management_protected(s: &ServerState, id: &str) -> Result<bool, AppError> {
    let c = s.store.conn.lock().await;
    c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_protection WHERE installation_id=?1) OR EXISTS(SELECT 1 FROM online_client_listings WHERE installation_id=?1 AND unlist_pending=1)",
        params![id],|r|r.get(0)).market()
}
pub(crate) async fn control<T: serde::de::DeserializeOwned>(
    s: &ServerState,
    id: &str,
    path: &str,
    body: Value,
    timeout: u64,
) -> Result<T, AppError> {
    control_with(s, id, path, body, timeout, |error| {
        AppError::ServiceUnavailable(format!(
            "Client did not confirm marketLeaseV1 operation: {error}"
        ))
    })
    .await
}

/// `control` for the process operations (restart, shutdown). It keeps the
/// Client's refusal so the person who asked learns why.
pub(crate) async fn process_control<T: serde::de::DeserializeOwned>(
    s: &ServerState,
    id: &str,
    path: &str,
    body: Value,
    timeout: u64,
) -> Result<T, AppError> {
    control_with(s, id, path, body, timeout, process_control_error).await
}

/// Asks the Client to restart. The caller has checked who may. Returns the
/// Router's operation id, which the status endpoints take.
pub(crate) async fn start_process_restart(
    s: &ServerState,
    id: &str,
    actor_email: &str,
    actor_role: crate::store::process_operations::ProcessActorRole,
    lease_id: Option<&str>,
    actor: Value,
) -> Result<String, AppError> {
    use crate::store::process_operations::{
        NewProcessOperation, ProcessOperationKind, ProcessOperationOutcome,
    };
    if s.proxy
        .active_client_route_for_installation(id)
        .await
        .is_none()
    {
        return Err(AppError::ServiceUnavailable("Client is offline".into()));
    }
    let operation = s
        .store
        .begin_installation_process_operation(NewProcessOperation {
            installation_id: id,
            kind: ProcessOperationKind::Restart,
            actor_email,
            actor_role,
            lease_id,
            reason: None,
            client_online: true,
        })
        .await?;
    let reply = process_control::<Value>(s, id, "/_ctl/market/restart", actor, 30).await;
    let failure = reply.as_ref().err().map(ToString::to_string);
    let outcome = match (&reply, &failure) {
        (Ok(reply), _) => ProcessOperationOutcome::Accepted {
            strategy: None,
            client_operation_id: reply["operationId"].as_str(),
        },
        (Err(_), failure) => ProcessOperationOutcome::Failed(failure.as_deref().unwrap_or("")),
    };
    s.store
        .finish_installation_process_operation(&operation, outcome)
        .await?;
    reply.map(|_| operation)
}

/// The restart's progress. While the Router has not seen the new process, a
/// failure the Client recorded ends the wait early.
pub(crate) async fn process_restart_status(
    s: &ServerState,
    id: &str,
    operation_id: &str,
    actor: Value,
) -> Result<crate::store::process_operations::ProcessOperationStatus, AppError> {
    use crate::store::process_operations::{ProcessOperationKind, ProcessOperationOutcome};
    let status = s
        .store
        .installation_process_operation_status(id, operation_id, ProcessOperationKind::Restart)
        .await?;
    let Some(client_operation) = status
        .client_operation_id
        .as_deref()
        .filter(|_| status.status == "pending")
    else {
        return Ok(status);
    };
    let mut query = actor;
    query["operationId"] = json!(client_operation);
    // The Client is often mid-restart here; no answer is not a failure.
    let Ok(reply) = process_control::<Value>(s, id, "/_ctl/market/restart-status", query, 10).await
    else {
        return Ok(status);
    };
    let operation = &reply["operation"];
    if operation["status"].as_str() != Some("failed") {
        return Ok(status);
    }
    let message = operation["message"]
        .as_str()
        .filter(|message| !message.trim().is_empty())
        .unwrap_or("The Client could not restart");
    s.store
        .finish_installation_process_operation(
            operation_id,
            ProcessOperationOutcome::Failed(message),
        )
        .await?;
    s.store
        .installation_process_operation_status(id, operation_id, ProcessOperationKind::Restart)
        .await
}

fn process_control_error(error: crate::ctl_client::CtlError) -> AppError {
    let detail = match &error {
        crate::ctl_client::CtlError::Rejected {
            message: Some(message),
            ..
        } => message.clone(),
        _ => error.to_string(),
    };
    match (error.http_status(), error.error_code()) {
        // Clients older than the process control paths answer 404 or 405.
        (Some(404 | 405), _) => conflict(
            "This Client version does not support the requested operation. Upgrade it first",
        ),
        (Some(403), Some("workspace_leased")) => {
            conflict("The Client is rented; end the lease first")
        }
        (Some(403), _) => AppError::Forbidden(format!("The Client refused the request: {detail}")),
        (Some(409), _) => conflict(&format!("The Client is busy: {detail}")),
        _ => {
            AppError::ServiceUnavailable(format!("The Client did not confirm the request: {error}"))
        }
    }
}

async fn control_with<T: serde::de::DeserializeOwned>(
    s: &ServerState,
    id: &str,
    path: &str,
    body: Value,
    timeout: u64,
    map_error: fn(crate::ctl_client::CtlError) -> AppError,
) -> Result<T, AppError> {
    let route = s
        .proxy
        .active_client_route_for_installation(id)
        .await
        .ok_or_else(|| AppError::ServiceUnavailable("Client is offline".into()))?;
    let secret = s
        .store
        .installation_control_secret(id)
        .await?
        .ok_or_else(|| conflict("missing Client control identity"))?;
    let _web = s.proxy.web_control(&route).await?;
    crate::ctl_client::post_control_with_timeout(
        route.route_target(),
        id,
        &secret,
        path,
        body.to_string(),
        std::time::Duration::from_secs(timeout),
    )
    .await
    .map_err(map_error)
}
fn stamp() -> i64 {
    Utc::now().timestamp()
}
fn queue(c: &Connection, id: &str, seq: i64, action: Value) -> Result<(), AppError> {
    c.execute("INSERT INTO online_client_operations(installation_id,sequence,request_json,next_attempt) VALUES(?1,?2,?3,0)
        ON CONFLICT(installation_id) DO UPDATE SET sequence=excluded.sequence,request_json=excluded.request_json,next_attempt=0,attempts=0,delivery_attempts=0,waiting_reconnect=0,last_attempt_at=NULL,last_error=NULL",
        params![id,seq,json!({"sequence":seq,"action":action}).to_string()]).market()?;
    Ok(())
}
fn advance(c: &Connection, id: &str) -> Result<i64, AppError> {
    c.query_row("UPDATE online_client_listings SET sequence=sequence+1,updated_at=unixepoch() WHERE installation_id=?1 RETURNING sequence",params![id],|r|r.get(0)).market()
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Offer {
    cycle_price_minor: i64,
    free_days: Option<u32>,
    #[serde(default)]
    trial_hours: u32,
    #[serde(default)]
    title: Option<String>,
    idle_release: Option<bool>,
    acknowledged: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Readiness {
    owner_verified: bool,
    activated: bool,
    capable: bool,
    share_clear: bool,
    unlisted: bool,
    #[serde(skip_serializing)]
    host_sync_pending: bool,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ListingBlocker {
    AlreadyListed,
    ListingChanged,
    OwnerUnverified,
    Inactive,
    UpgradeRequired,
    Offline,
    ShareInUse,
    WorkspaceBusy,
    ControlUnavailable,
    ConsoleUnreachable,
    EgressUnverified,
    HardwareUnavailable,
    ProviderVerification,
    EmailVerification,
    ProviderPaused,
    ProviderConflict,
}

impl ListingBlocker {
    fn error(self) -> AppError {
        use ListingBlocker::*;
        let (status, message) = match self {
            AlreadyListed => (
                StatusCode::CONFLICT,
                "Client already listed or being listed",
            ),
            ListingChanged => (
                StatusCode::CONFLICT,
                "the listing changed during verification",
            ),
            OwnerUnverified => (
                StatusCode::FORBIDDEN,
                "verified installation owner required",
            ),
            Inactive => (
                StatusCode::CONFLICT,
                "activate this Client and enable its tunnel",
            ),
            UpgradeRequired => (
                StatusCode::CONFLICT,
                "upgrade this Client to support exclusive rentals",
            ),
            Offline => (StatusCode::CONFLICT, "Client must be online"),
            ShareInUse => (
                StatusCode::CONFLICT,
                "wait for Share buyers to finish and close any seat listings first",
            ),
            WorkspaceBusy => (StatusCode::CONFLICT, "Client workspace is busy"),
            ControlUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Client did not confirm the check",
            ),
            ConsoleUnreachable => (StatusCode::CONFLICT, "The Client console can't be opened"),
            EgressUnverified => (StatusCode::CONFLICT, "Client egress could not be verified"),
            HardwareUnavailable => (
                StatusCode::CONFLICT,
                "Client hardware report is unavailable",
            ),
            ProviderVerification => (
                StatusCode::FORBIDDEN,
                "a verified Provider account is required for paid rentals",
            ),
            EmailVerification => (
                StatusCode::FORBIDDEN,
                "sign in with a verified account email",
            ),
            ProviderPaused => (
                StatusCode::FORBIDDEN,
                "paid rentals are paused for this Provider",
            ),
            ProviderConflict => (StatusCode::CONFLICT, "conflicting Market Provider identity"),
        };
        AppError::Coded {
            status,
            code: "CLIENT_LISTING_BLOCKED",
            message: message.into(),
            details: json!({"reason": self}),
        }
    }
}

impl Readiness {
    fn initial_blocker(&self) -> Option<ListingBlocker> {
        (!self.unlisted)
            .then_some(ListingBlocker::AlreadyListed)
            .or_else(|| self.seller_blocker())
    }

    fn seller_blocker(&self) -> Option<ListingBlocker> {
        if !self.owner_verified {
            Some(ListingBlocker::OwnerUnverified)
        } else if !self.activated {
            Some(ListingBlocker::Inactive)
        } else if !self.capable {
            Some(ListingBlocker::UpgradeRequired)
        } else if !self.share_clear {
            Some(ListingBlocker::ShareInUse)
        } else if self.host_sync_pending {
            Some(ListingBlocker::ControlUnavailable)
        } else {
            None
        }
    }
}

impl ClientStatus {
    fn workspace_blocker(&self, owner: &str) -> Option<ListingBlocker> {
        if self.capability != "marketLeaseV1" || !self.exclusive_management {
            Some(ListingBlocker::UpgradeRequired)
        } else if !self.owner_email.eq_ignore_ascii_case(owner) {
            Some(ListingBlocker::OwnerUnverified)
        } else if self.grant.is_some()
            || self.running_lease.is_some()
            || self.awaiting_return.is_some()
            || self.switching
            || self.upgrade_busy
            || !self.cleanup_safe
        {
            Some(ListingBlocker::WorkspaceBusy)
        } else {
            None
        }
    }
}

fn console_blocker(c: &Connection, id: &str) -> Result<Option<ListingBlocker>, AppError> {
    let previous: Option<String> = c
        .query_row(
            "SELECT probe_error FROM online_client_listings WHERE installation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .market()?
        .flatten();
    Ok(console::unreachable(c, id, previous.as_deref(), stamp())
        .then_some(ListingBlocker::ConsoleUnreachable))
}

async fn probe_listing(
    s: &ServerState,
    id: &str,
    challenge: &str,
) -> Result<ClientStatus, AppError> {
    control(
        s,
        id,
        "/_ctl/market/check",
        json!({"challenge": challenge}),
        10,
    )
    .await
}

fn paid_listing_blocker(
    c: &Connection,
    a: &AuthSession,
) -> Result<Option<ListingBlocker>, AppError> {
    match crate::market_provider_finance::require_paid_offer_setup_tx(c, &a.user_id) {
        Ok(()) => return Ok(None),
        Err(AppError::Forbidden(_)) => (),
        Err(e) => return Err(e),
    }
    let account: Option<(bool, Option<String>)> = c
        .query_row(
            "SELECT u.email_verified_at IS NOT NULL, p.status FROM users u
         LEFT JOIN market_provider_profiles p ON p.user_id=u.id
         WHERE u.id=?1 AND u.email_normalized=lower(trim(?2)) AND u.status='active'",
            params![a.user_id, a.email],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .market()?;
    Ok(Some(match account {
        Some((true, status)) => match status.as_deref() {
            Some("paused") => ListingBlocker::ProviderPaused,
            Some("retired" | "identity_conflict") => ListingBlocker::ProviderConflict,
            _ => ListingBlocker::ProviderVerification,
        },
        _ => ListingBlocker::EmailVerification,
    }))
}

fn readiness(c: &Connection, id: &str, email: &str) -> Result<Readiness, AppError> {
    c.query_row("SELECT i.owner_verified_at IS NOT NULL,
        i.lifecycle='active' AND i.client_activated_at IS NOT NULL AND coalesce(t.enabled,0)=1,
        i.market_lease_v1=1, NOT EXISTS(SELECT 1 FROM online_client_share_buyers WHERE installation_id=i.id)
            AND NOT EXISTS(SELECT 1 FROM share_market_listings WHERE installation_id=i.id AND status='active'),
        NOT EXISTS(SELECT 1 FROM online_client_listings l WHERE l.installation_id=i.id AND l.state!='unlisted'
            AND NOT (l.state='locking' AND l.check_json IS NULL AND l.challenge_until IS NOT NULL AND l.challenge_until<unixepoch())),
        EXISTS(SELECT 1 FROM online_client_listings l WHERE l.installation_id=i.id AND l.unlist_pending=1)
        FROM installations i LEFT JOIN installation_client_tunnels t ON t.installation_id=i.id
        WHERE i.id=?1 AND lower(trim(i.owner_email))=lower(?2)",params![id,email],
        |r|Ok(Readiness {owner_verified:r.get(0)?,activated:r.get(1)?,capable:r.get(2)?,share_clear:r.get(3)?,unlisted:r.get(4)?,host_sync_pending:r.get(5)?}))
        .optional().market()?.ok_or_else(missing)
}
fn listing_provider_transaction<'c>(
    c: &'c Connection,
    id: &str,
    a: &AuthSession,
    paid: bool,
) -> Result<Transaction<'c>, AppError> {
    let tx = c.transaction().market()?;
    if let Some(reason) = readiness(&tx, id, &a.email)?.initial_blocker() {
        return Err(reason.error());
    }
    if paid {
        return ensure_paid_provider(c, tx, a);
    }
    let now = Utc::now().to_rfc3339();
    if let crate::market_provider_identity::MarketProviderIdentityResolution::Conflict(conflict) =
        crate::market_provider_identity::ensure_market_provider_identity_tx(
            &tx,
            Some(&a.user_id),
            &a.email,
            &now,
        )?
    {
        drop(tx);
        crate::market_provider_identity::persist_market_provider_identity_conflict(
            c, &conflict, &now,
        )?;
        return Err(ListingBlocker::ProviderConflict.error());
    }
    Ok(tx)
}

/// Paid offers need the seller's provider identity. A first paid offer claims
/// it here; any other paid blocker (email, paused, conflict) is returned.
fn ensure_paid_provider<'c>(
    c: &'c Connection,
    tx: Transaction<'c>,
    a: &AuthSession,
) -> Result<Transaction<'c>, AppError> {
    let needs_claim = match paid_listing_blocker(&tx, a)? {
        None => false,
        Some(ListingBlocker::ProviderVerification) => true,
        Some(reason) => return Err(reason.error()),
    };
    let now = Utc::now().to_rfc3339();
    if let crate::market_provider_identity::MarketProviderIdentityResolution::Conflict(conflict) =
        crate::market_provider_identity::ensure_market_provider_identity_tx(
            &tx,
            Some(&a.user_id),
            &a.email,
            &now,
        )?
    {
        drop(tx);
        crate::market_provider_identity::persist_market_provider_identity_conflict(
            c, &conflict, &now,
        )?;
        return Err(ListingBlocker::ProviderConflict.error());
    }
    if needs_claim && let Some(reason) = paid_listing_blocker(&tx, a)? {
        return Err(reason.error());
    }
    Ok(tx)
}

async fn verify_listing_provider(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    listing_provider_transaction(&c, &id, &a, true)?
        .commit()
        .market()?;
    Ok(Json(json!({"paidReady": true})))
}

#[derive(Deserialize)]
struct Preflight {
    paid: bool,
}

async fn preflight(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<Preflight>,
) -> Reply {
    let a = actor(&s, &h).await?;
    let online = s
        .proxy
        .active_client_route_for_installation(&id)
        .await
        .is_some();
    let (checks, paid_blocker, share_use) = {
        let c = s.store.conn.lock().await;
        let checks = readiness(&c, &id, &a.email)?;
        let share_use = if checks.owner_verified && !checks.share_clear {
            client_share_use(&c, &id)?
        } else {
            None
        };
        (checks, paid_listing_blocker(&c, &a)?, share_use)
    };
    let blocker = checks
        .initial_blocker()
        .or((!online).then_some(ListingBlocker::Offline))
        .or(paid_blocker.filter(|reason| matches!(reason, ListingBlocker::ProviderConflict)));
    // Keep the original flags for older dashboards. A skipped live check is
    // distinguishable from an attempted one even when its flags are all false.
    let mut result = json!({
        "checks": checks, "online": online, "paidReady": paid_blocker.is_none(), "paidBlocker": paid_blocker, "workspace": false,
        "hardware": false, "egress": false, "ready": false, "blocker": blocker,
        "probeStatus": "skipped", "countryCode": null, "shareUse": share_use,
        "aiReach": ai_reach::public(&Value::Null, stamp()),
    });
    if blocker.is_some() {
        return Ok(Json(result));
    }
    let challenge = Uuid::new_v4().simple().to_string();
    {
        let c = s.store.conn.lock().await;
        c.execute(
            "DELETE FROM online_client_preflight WHERE expires_at<unixepoch()",
            [],
        )
        .market()?;
        c.execute("INSERT INTO online_client_preflight(challenge,installation_id,expires_at) VALUES(?1,?2,unixepoch()+30)",params![challenge,id]).market()?;
    }
    let status = probe_listing(&s, &id, &challenge).await;
    let c = s.store.conn.lock().await;
    let (ip, country): (Option<String>, Option<String>) = c.query_row(
        "DELETE FROM online_client_preflight WHERE challenge=?1 AND expires_at>=unixepoch() RETURNING egress_ip,country_code",
        params![challenge], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional().market()?.unwrap_or_default();
    let egress = ip.is_some();
    result["egress"] = json!(egress);
    result["egressIp"] = json!(ip);
    result["countryCode"] = json!(country);
    match status {
        Ok(st) => {
            result["probeStatus"] = json!("completed");
            result["exclusiveManagement"] = json!(st.exclusive_management);
            if egress {
                let now = stamp();
                result["aiReach"] =
                    ai_reach::public(&ai_reach::update(&Value::Null, &st.ai_reach, now), now);
            }
            let workspace_blocker = st.workspace_blocker(&a.email);
            let hardware = st.hardware.as_ref().is_some_and(|h| h.validate().is_ok());
            if hardware {
                result["resource"] = json!(st.hardware);
            }
            result["workspace"] = json!(workspace_blocker.is_none());
            result["hardware"] = json!(hardware);
            let blocker = workspace_blocker
                .or(console_blocker(&c, &id)?)
                .or((!hardware).then_some(ListingBlocker::HardwareUnavailable))
                .or((!egress).then_some(ListingBlocker::EgressUnverified))
                .or(if input.paid { paid_blocker } else { None });
            result["ready"] = json!(blocker.is_none());
            result["blocker"] = json!(blocker);
        }
        Err(AppError::ServiceUnavailable(_) | AppError::Conflict(_)) => {
            result["probeStatus"] = json!("unreachable");
            result["blocker"] = json!(ListingBlocker::ControlUnavailable);
        }
        Err(error) => return Err(error),
    }
    Ok(Json(result))
}

async fn retry(State(s): State<ServerState>, Path(id): Path<String>, headers: HeaderMap) -> Reply {
    let a = actor(&s, &headers).await?;
    let c = s.store.conn.lock().await;
    let rows=c.execute("UPDATE online_client_operations SET next_attempt=0 WHERE installation_id=?1 AND EXISTS
      (SELECT 1 FROM online_client_listings l WHERE l.installation_id=?1 AND l.seller_id=?2 AND (l.state='locking' OR (l.unlist_pending=1 AND json_extract(online_client_operations.request_json,'$.action.operation')='unlist')) AND l.sequence=online_client_operations.sequence)",params![id,a.user_id]).market()?;
    if rows != 1 {
        return Err(conflict("no pending listing operation"));
    }
    Ok(Json(json!({"queued":true})))
}
async fn list(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(v): Json<Offer>,
) -> Reply {
    let a = actor(&s, &h).await?;
    if !v.acknowledged {
        return Err(AppError::BadRequest(
            "invalid Client rental terms or missing acknowledgement".into(),
        ));
    }
    seller::validate_terms(v.cycle_price_minor, v.free_days, v.trial_hours)?;
    let title = seller::normalize_title(v.title.as_deref())?;
    if s.proxy
        .active_client_route_for_installation(&id)
        .await
        .is_none()
    {
        let c = s.store.conn.lock().await;
        if let Some(reason) = readiness(&c, &id, &a.email)?.initial_blocker() {
            return Err(reason.error());
        }
        return Err(ListingBlocker::Offline.error());
    }
    let challenge = Uuid::new_v4().simple().to_string();
    {
        let c = s.store.conn.lock().await;
        let tx = listing_provider_transaction(&c, &id, &a, v.cycle_price_minor > 0)?;
        let changed=tx.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,free_days,trial_hours,title,updated_at,challenge,challenge_until,idle_release)
            VALUES(?1,?2,lower(?3),'locking',1,1,?4,?5,?6,?8,unixepoch(),?7,unixepoch()+30,?9)
            ON CONFLICT(installation_id) DO UPDATE SET state='locking',revision=revision+1,sequence=sequence+1,seller_id=excluded.seller_id,owner_email=excluded.owner_email,
            cycle_price_minor=excluded.cycle_price_minor,free_days=excluded.free_days,trial_hours=excluded.trial_hours,title=excluded.title,idle_release=excluded.idle_release,paused_at=NULL,challenge=excluded.challenge,challenge_until=excluded.challenge_until,egress_ip=NULL,country_code=NULL,check_json=NULL,healthy=0,egress_checked_at=NULL,unlist_pending=0,unlisted_at=NULL
            WHERE state='unlisted' OR (state='locking' AND challenge_until<unixepoch() AND check_json IS NULL)",
            params![id,a.user_id,a.email,v.cycle_price_minor,v.free_days,v.trial_hours,challenge,title,v.idle_release.unwrap_or(true)]).market()?;
        if changed != 1 {
            return Err(ListingBlocker::AlreadyListed.error());
        }
        tx.commit().market()?;
    }
    let checked = probe_listing(&s, &id, &challenge).await;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    tx.execute_batch("SAVEPOINT verified_listing").market()?;
    let result = (|| {
        if let Some(reason) = readiness(&tx, &id, &a.email)?.seller_blocker() {
            return Err(reason.error());
        }
        let st = checked.map_err(|err| match err {
            AppError::ServiceUnavailable(_) | AppError::Conflict(_) => {
                ListingBlocker::ControlUnavailable.error()
            }
            err => err,
        })?;
        if let Some(reason) = st
            .workspace_blocker(&a.email)
            .or(console_blocker(&tx, &id)?)
        {
            return Err(reason.error());
        }
        let hardware = st
            .hardware
            .filter(|h| h.validate().is_ok())
            .ok_or_else(|| ListingBlocker::HardwareUnavailable.error())?;
        let snapshot = json!({"exclusiveManagement":st.exclusive_management, "ownerRental":st.owner_rental,
            "physicalHostLease":st.physical_host_lease,
            "aiReach":ai_reach::update(&Value::Null, &st.ai_reach, stamp()),
            "hardware":hardware, "version":st.version.chars().take(80).collect::<String>()});
        let (sequence, egress_verified): (i64, bool) = tx.query_row(
            "UPDATE online_client_listings SET sequence=max(sequence,?3+1),challenge=NULL,
             challenge_until=NULL,check_json=?4,hardware_at=unixepoch(),egress_checked_at=unixepoch()
             WHERE installation_id=?1 AND challenge=?2 AND challenge_until>=unixepoch() AND state='locking'
             RETURNING sequence,egress_ip IS NOT NULL",
            params![id, challenge, st.sequence, snapshot.to_string()], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional().market()?.ok_or_else(|| ListingBlocker::ListingChanged.error())?;
        if !egress_verified {
            return Err(ListingBlocker::EgressUnverified.error());
        }
        if v.cycle_price_minor > 0
            && let Some(reason) = paid_listing_blocker(&tx, &a)?
        {
            return Err(reason.error());
        }
        queue(
            &tx,
            &id,
            sequence,
            json!({"operation":"list","ownerEmail":a.email}),
        )?;
        Ok(())
    })();
    if let Err(e) = result {
        tx.execute_batch("ROLLBACK TO verified_listing; RELEASE verified_listing")
            .market()?;
        tx.execute("UPDATE online_client_listings SET state='unlisted',challenge=NULL WHERE installation_id=?1 AND challenge=?2",params![id,challenge]).market()?;
        tx.commit().market()?;
        return Err(e);
    }
    tx.execute_batch("RELEASE verified_listing").market()?;
    tx.commit().market()?;
    Ok(Json(json!({"state":"locking"})))
}

async fn egress(
    State(s): State<ServerState>,
    Path(challenge): Path<String>,
    h: HeaderMap,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
) -> Result<StatusCode, AppError> {
    if challenge.len() != 32 || !challenge.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(missing());
    }
    let meta = crate::client_meta::extract_client_metadata(&h, peer);
    let ip = meta
        .ip
        .ok_or_else(|| conflict("unavailable network source"))?;
    let valid: bool = {
        let c = s.store.conn.lock().await;
        c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_listings WHERE challenge=?1 AND challenge_until>=unixepoch() AND egress_ip IS NULL UNION ALL SELECT 1 FROM online_client_preflight WHERE challenge=?1 AND expires_at>=unixepoch() AND egress_ip IS NULL)",params![challenge],|r|r.get(0)).market()?
    };
    if !valid {
        return Err(missing());
    }
    let country = match meta.country_code {
        Some(v) => Some(v),
        None => s.store.lookup_geo_country_code_for_ip(&ip).await,
    };
    let c = s.store.conn.lock().await;
    if c.execute("UPDATE online_client_listings SET egress_ip=?2,country_code=?3 WHERE challenge=?1 AND challenge_until>=unixepoch() AND egress_ip IS NULL",params![challenge,ip,country]).market()?!=1 && c.execute("UPDATE online_client_preflight SET egress_ip=?2,country_code=?3 WHERE challenge=?1 AND expires_at>=unixepoch() AND egress_ip IS NULL",params![challenge,ip,country]).market()?!=1{return Err(missing())}
    Ok(StatusCode::NO_CONTENT)
}
async fn unlist(State(s): State<ServerState>, Path(id): Path<String>, h: HeaderMap) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    let owned:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM online_client_listings WHERE installation_id=?1 AND seller_id=?2)",params![id,a.user_id],|r|r.get(0)).market()?;
    if !owned {
        return Err(missing());
    }
    lifecycle::request_unlist(&tx, &id, stamp())?;
    tx.commit().market()?;
    Ok(Json(json!({"state":"unlisted"})))
}

/// Owner-only intent and delivery status, available after runtime cleanup.
async fn listing_status(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Reply {
    let a = actor(&s, &h).await?;
    let (state, pending, rented, unlisted_at, attempts, last_error, last_attempt) = {
        let c = s.store.conn.lock().await;
        c.query_row("SELECT l.state,l.unlist_pending,
            EXISTS(SELECT 1 FROM online_client_leases r WHERE r.installation_id=l.installation_id AND r.released_at IS NULL),
            l.unlisted_at,coalesce(o.delivery_attempts,0),o.last_error,o.last_attempt_at
            FROM online_client_listings l LEFT JOIN online_client_operations o USING(installation_id)
            WHERE l.installation_id=?1 AND l.seller_id=?2",params![id,a.user_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?,r.get::<_,bool>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,i64>(4)?,r.get::<_,Option<String>>(5)?,r.get::<_,Option<i64>>(6)?))).optional().market()?.ok_or_else(missing)?
    };
    let connected = s
        .proxy
        .active_client_route_for_installation(&id)
        .await
        .is_some();
    let sync = if !pending && state != "locking" {
        "confirmed"
    } else if rented {
        "after_rental"
    } else if connected {
        "pending"
    } else {
        "waiting_reconnect"
    };
    Ok(Json(
        json!({"state":state,"hostSyncState":sync,"unlistedAt":unlisted_at,"commandAttempts":attempts,"lastError":last_error,"lastAttemptAt":last_attempt}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Quote {
    revision: i64,
    #[serde(default)]
    auto_renew: bool,
}
struct Terms {
    seller: String,
    revision: i64,
    listing_price: i64,
    idle_release: bool,
    self_rental: bool,
    price: i64,
    days: Option<u32>,
    free_seconds_remaining: Option<i64>,
    trial: i64,
    /// The Client's own subdomain when the tenant is served on it; `None`
    /// keeps the legacy `rent-…` alias for Clients without that capability.
    host_label: Option<String>,
}
/// The public name a new lease on `id` would use: the Client's own subdomain
/// when its signed status says it can serve a tenant there.
fn lease_host_label(tx: &Connection, id: &str) -> Result<Option<String>, AppError> {
    tx.query_row(
        "SELECT t.subdomain FROM online_client_listings l
           JOIN installation_client_tunnels t ON t.installation_id=l.installation_id AND t.enabled=1
          WHERE l.installation_id=?1
            AND CASE WHEN json_valid(l.check_json)
                     THEN json_type(l.check_json,'$.physicalHostLease') IS 'true' ELSE 0 END",
        params![id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .market()
    .map(Option::flatten)
}

fn pending_free_seconds_by_seller(
    conn: &Connection,
    buyer: &str,
) -> Result<HashMap<String, i64>, AppError> {
    let mut stmt = conn
        .prepare(
            "SELECT r.seller_id, SUM(MAX(r.grant_until - r.created_at, 0))
         FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
         WHERE r.buyer_id=?1 AND r.state='starting' AND r.cutoff_at IS NULL
           AND q.free_days IS NOT NULL AND q.cycle_price_minor=0
         GROUP BY r.seller_id",
        )
        .market()?;
    stmt.query_map(params![buyer], |row| Ok((row.get(0)?, row.get(1)?)))
        .market()?
        .collect::<crate::db::Result<_>>()
        .market()
}

fn buyable(
    tx: &Transaction<'_>,
    id: &str,
    a: &AuthSession,
    revision: i64,
) -> Result<Terms, AppError> {
    crate::market_payments::require_new_wallet_orders_open_tx(tx)?;
    let changed = || conflict("Client availability or offer changed");
    let (seller, listing_price, days, trial, owner_capable, idle_release, available, previous): (String, i64, Option<u32>, i64, bool, bool, bool, Option<String>) =
        tx.query_row(
            "SELECT seller_id,cycle_price_minor,free_days,trial_hours*3600,owner_rental,idle_release,
                    availability='available',probe_error
               FROM online_client_supply
              WHERE installation_id=?1 AND revision=?2 AND (availability='available'
                 OR (availability='unavailable' AND probe_error='console_unreachable'))",
            params![id, revision],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
        )
        .optional()
        .market()?
        .ok_or_else(changed)?;
    // Both quote and commit come through here, before any funds are held.
    // Even a platform outage blocks new rentals. Recovery still needs a fresh offer.
    if console::unreachable(tx, id, previous.as_deref(), stamp()) {
        return Err(AppError::coded_conflict(
            "CLIENT_CONSOLE_UNREACHABLE",
            "This Client's console can't be opened. You weren't charged. Pick another one or try again later.",
            json!({}),
        ));
    }
    if !available {
        return Err(changed());
    }
    let self_rental = seller == a.user_id;
    let mut t = Terms {
        seller,
        revision,
        listing_price,
        self_rental,
        idle_release: !self_rental && listing_price == 0 && idle_release,
        price: if self_rental { 0 } else { listing_price },
        days: if self_rental { None } else { days },
        free_seconds_remaining: None,
        trial: if self_rental { 0 } else { trial },
        host_label: lease_host_label(tx, id)?,
    };
    if self_rental {
        if !owner_capable {
            return Err(conflict("upgrade this Client to rent your own listing"));
        }
        return Ok(t);
    }
    crate::market_access::ensure_product_access_tx(
        tx,
        &t.seller,
        &a.user_id,
        &a.email,
        "client_host",
        crate::market_access::pricing_kind_for_rate((t.price > 0).then_some(t.price)),
    )?;
    if t.price > 0 {
        crate::market_provider_finance::require_paid_offer_setup_tx(tx, &t.seller)?
    }
    if let Some(d) = t.days {
        let pending = pending_free_seconds_by_seller(tx, &a.user_id)?;
        let remaining = crate::market_common::read_free_usage_remaining_tx(
            tx,
            &a.user_id,
            &t.seller,
            "client_host",
            id,
            d,
            pending.get(&t.seller).copied().unwrap_or_default(),
        )?;
        if remaining <= 0 {
            return Err(AppError::coded_conflict(
                "CLIENT_FREE_ALLOWANCE_EXHAUSTED",
                "free rental allowance exhausted",
                json!({}),
            ));
        }
        t.free_seconds_remaining = Some(remaining);
    }
    Ok(t)
}
async fn quote(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(v): Json<Quote>,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    let result = create_quote(&tx, &id, &a, &v)?;
    tx.commit().market()?;
    Ok(Json(result))
}

fn create_quote(
    tx: &Transaction<'_>,
    installation: &str,
    buyer: &AuthSession,
    request: &Quote,
) -> Result<Value, AppError> {
    let terms = buyable(tx, installation, buyer, request.revision)?;
    let quote_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let expires_at = now.timestamp() + 120;
    let auto_renew = request.auto_renew && terms.price > 0;
    let termination = crate::client_market_termination::freeze_quote_tx(tx, &quote_id)?;
    let (trial_epoch, trial_seconds, funding) = if terms.price > 0 {
        let trial = crate::market_client_trials::state_tx(
            tx,
            &buyer.user_id,
            &terms.seller,
            installation,
            terms.trial,
        )?;
        let at = now.to_rfc3339();
        crate::market_commission::freeze_quote_tx(tx, &quote_id, &terms.seller, &at)?;
        let funding = crate::market_wallet::wallet_quote_funding_tx(
            tx,
            &buyer.user_id,
            terms.price,
            trial.remaining_seconds,
            &at,
        )?;
        (trial.epoch, trial.remaining_seconds, Some(funding))
    } else {
        (0, 0, None)
    };
    let projection = json!({
        "managementVersion":2, "revision": terms.revision, "listingPriceMinor": terms.listing_price, "selfRental": terms.self_rental,
        "cyclePriceMinor": terms.price, "trialSeconds": trial_seconds,
        "idleRelease": terms.idle_release, "freeDays": terms.days, "freeSecondsRemaining": terms.free_seconds_remaining,
        "autoRenew": auto_renew, "currency": "USD",
        "healthPolicy": "utc_hour_10_of_12_v1", "terminationPolicy": termination,
        "hostLabel": terms.host_label,
        // The seller pays the same rate for taking the machine back early.
        "reclaimCompensation": terms.price > 0 && !terms.self_rental && termination.rate_bps > 0,
    });
    tx.execute(
        "INSERT INTO online_client_quotes
            (id, installation_id, buyer_id, revision, cycle_price_minor, free_days, trial_epoch,
             projection_json, expires_at, auto_renew, idle_release)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            quote_id,
            installation,
            buyer.user_id,
            terms.revision,
            terms.price,
            terms.days,
            trial_epoch,
            projection.to_string(),
            expires_at,
            auto_renew,
            terms.idle_release
        ],
    )
    .market()?;
    Ok(
        json!({"id": quote_id,"maintenance":maintenance::view(tx,installation,now.timestamp_millis(),None,None)?, "expiresAt": expires_at, "expiresInSeconds": expires_at - now.timestamp(), "terms": projection, "walletFunding": funding}),
    )
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Confirm {
    acknowledged: bool,
    /// `end` rents for the trial only: no balance is required and the rental
    /// ends without a charge when the trial runs out. Older clients omit it.
    #[serde(default)]
    after_trial: Option<String>,
}
async fn commit(
    State(s): State<ServerState>,
    Path(q): Path<String>,
    h: HeaderMap,
    Json(v): Json<Confirm>,
) -> Reply {
    let a = actor(&s, &h).await?;
    if !v.acknowledged {
        return Err(AppError::BadRequest(
            "confirm the rental terms before renting".into(),
        ));
    }
    let trial_only = match v.after_trial.as_deref() {
        None | Some("continue") => false,
        Some("end") => true,
        Some(_) => return Err(AppError::BadRequest("invalid after-trial choice".into())),
    };
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    let receipt = commit_quote(&tx, &q, &a, trial_only)?;
    tx.commit().market()?;
    Ok(Json(receipt))
}

fn commit_quote(
    tx: &Transaction<'_>,
    q: &str,
    a: &AuthSession,
    trial_only: bool,
) -> Result<Value, AppError> {
    let replay = tx
        .query_row(
            "SELECT id,state FROM online_client_leases WHERE quote_id=?1 AND buyer_id=?2",
            params![q, a.user_id],
            |r| Ok(json!({"leaseId":r.get::<_,String>(0)?,"state":r.get::<_,String>(1)?})),
        )
        .optional()
        .market()?;
    if let Some(v) = replay {
        return Ok(v);
    }
    let (id, rev, auto, trial_epoch, trial, price, days, self_rental, listing_price, host_label, free_seconds_remaining, idle_release) = tx
        .query_row(
            "SELECT installation_id, revision, auto_renew, trial_epoch, json_extract(projection_json,'$.trialSeconds'),
                    cycle_price_minor, free_days, coalesce(json_extract(projection_json,'$.selfRental'),0),
                    coalesce(json_extract(projection_json,'$.listingPriceMinor'),cycle_price_minor),
                    json_extract(projection_json,'$.hostLabel'), json_extract(projection_json,'$.freeSecondsRemaining'),idle_release
               FROM online_client_quotes WHERE id=?1 AND buyer_id=?2 AND expires_at>unixepoch() AND json_extract(projection_json,'$.managementVersion')=2",
            params![q, a.user_id],
            |r| Ok((r.get::<_,String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_,i64>(4)?,
                r.get::<_,i64>(5)?, r.get::<_,Option<u32>>(6)?, r.get::<_,bool>(7)?, r.get::<_,i64>(8)?,
                r.get::<_,Option<String>>(9)?, r.get::<_,Option<i64>>(10)?, r.get::<_,bool>(11)?)),
        )
        .optional()
        .market()?
    .ok_or_else(|| AppError::coded_conflict("CLIENT_RENT_QUOTE_EXPIRED", "quote expired", json!({})))?;
    let t = buyable(tx, &id, a, rev)?;
    // The subdomain is part of what was quoted: a renamed or downgraded Client
    // must be quoted again.
    if (
        price,
        days,
        self_rental,
        listing_price,
        host_label.as_deref(),
        idle_release,
    ) != (
        t.price,
        t.days,
        t.self_rental,
        t.listing_price,
        t.host_label.as_deref(),
        t.idle_release,
    ) || free_seconds_remaining.is_some() && free_seconds_remaining != t.free_seconds_remaining
    {
        return Err(conflict("Client offer changed"));
    }
    // Trial-only needs a paid offer with trial time left and no renewal.
    let trial_only = trial_only && t.price > 0;
    if trial_only && (trial <= 0 || auto) {
        return Err(AppError::coded_conflict(
            "CLIENT_TRIAL_ONLY_UNAVAILABLE",
            "no trial remains for this Client, or automatic renewal is on",
            json!({}),
        ));
    }
    let now = Utc::now();
    let date = now.to_rfc3339();
    let lease = Uuid::new_v4().to_string();
    let alias = format!("rent-{}", &Uuid::new_v4().simple().to_string()[..20]);
    if t.price > 0 {
        crate::market_client_trials::state_tx(tx, &a.user_id, &t.seller, &id, t.trial)?
            .validate_quote(trial_epoch, trial)?;
        let contract = wallet::prepare_contract_tx(
            tx,
            &wallet::PrepareContract {
                product_kind: "client_host",
                product_ref: &lease,
                trial_scope_ref: &id,
                quote_id: &q,
                buyer_user_id: &a.user_id,
                provider_user_id: &t.seller,
                offer_revision: t.revision,
                billing_model: wallet::BillingModel::CalendarMonth,
                price_minor: t.price,
                auto_renew: auto,
                trial_only,
                trial_seconds: trial,
                trial_allowance_seconds: t.trial,
            },
            &date,
        )?;
        wallet::bind_client_installation_tx(
            tx, &contract, &lease, &lease, &a.user_id, &t.seller, &date,
        )?;
    }
    let until = if t.price > 0 && trial > 0 {
        now.timestamp() + trial.max(reconcile::TRIAL_GRANT_SECS)
    } else if t.price > 0 {
        crate::market_common::next_calendar_month_at(now, now.day())?.timestamp()
            + if auto {
                reconcile::RENEWAL_GRACE_SECS
            } else {
                0
            }
    } else if let Some(seconds) = t.free_seconds_remaining {
        now.timestamp() + seconds
    } else {
        (now + Duration::days(30)).timestamp()
    };
    let seq = advance(tx, &id)?;
    tx.execute("INSERT INTO online_client_leases(id,installation_id,quote_id,buyer_id,tenant_email,seller_id,alias,state,sequence,grant_until,created_at,management_version,host_label) VALUES(?1,?2,?3,?4,?5,?6,?7,'starting',?8,?9,?10,2,?11)",params![lease,id,q,a.user_id,a.email,t.seller,alias,seq,until,now.timestamp(),t.host_label]).market()?;
    crate::public_hosts::claim(
        tx,
        crate::public_hosts::NewPublicHost {
            label: &alias,
            route_id: &format!("lease:{lease}"),
            subject_id: &lease,
            installation_id: Some(&id),
            target_lane_id: &format!("client:{id}"),
            kind: crate::namespace::PublicHostKind::Client,
        },
    )
    .map_err(|e| conflict(&e.to_string()))?;
    tx.execute(
        "UPDATE public_hosts SET lifecycle='disabled' WHERE label=?1",
        params![alias],
    )
    .market()?;
    queue(
        tx,
        &id,
        seq,
        json!({"operation":"begin","grant":Grant{buyer_id:Some(a.user_id.clone()),lease_id:lease.clone(),tenant_email:a.email.clone(),alias:t.host_label.unwrap_or(alias),expires_at:until}}),
    )?;
    Ok(json!({"leaseId":lease,"state":"starting"}))
}

pub(crate) fn end_paused_tx(c: &Connection, contract: &str, now: i64) -> Result<(), AppError> {
    let (host, lease): (String, String) = c
        .query_row(
            "SELECT r.installation_id,r.id FROM online_client_leases r
         JOIN market_platform_contracts c ON r.id=c.product_ref
         WHERE c.id=?1 AND c.product_kind='client_host'",
            params![contract],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .market()?;
    reconcile::fence(c, &host, &lease, now)
}

async fn end(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(request): Json<crate::client_market_termination::TerminationRequest>,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    let (installation, state, reclaiming, seller): (String, String, bool, String) = tx
        .query_row(
            "SELECT installation_id,state,reclaim_effective_at IS NOT NULL AND reclaim_cancelled_at IS NULL AND reclaim_reason IS NOT 'idle',seller_id
               FROM online_client_leases WHERE id=?1 AND buyer_id=?2",
            params![id, a.user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .market()?
        .ok_or_else(missing)?;
    if matches!(state.as_str(), "starting" | "active") {
        let now = stamp();
        let at = chrono::DateTime::from_timestamp(now, 0)
            .unwrap()
            .to_rfc3339();
        if reclaiming {
            // The seller already asked for the Client back: leaving early is
            // never charged as the buyer's choice. Recorded exactly like the
            // reclaim executing on schedule (the seller's responsibility).
            seller::deny_buyer_if_requested_tx(&tx, &id)?;
            crate::client_market_termination::accept_tx(
                &tx,
                &id,
                Some(&seller),
                "provider_reclaim",
                None,
                &at,
            )?;
        } else {
            crate::client_market_termination::accept_tx(
                &tx,
                &id,
                Some(&a.user_id),
                "client_release",
                Some(&request),
                &at,
            )?;
        }
        reconcile::fence(&tx, &installation, &id, now)?;
    }
    let termination_id: Option<String> = tx
        .query_row(
            "SELECT id FROM client_market_terminations WHERE installation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .market()?;
    tx.commit().market()?;
    Ok(Json(
        json!({"leaseId":id,"terminationId":termination_id,"state":if matches!(state.as_str(),"active"|"starting"){"ending"}else{&state}}),
    ))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListingsQuery {
    include_available_hours24: Option<bool>,
    installation_id: Option<String>,
    #[serde(default)]
    owned_only: bool,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum BuyerAction {
    Rent,
    SelfRent,
    RequestAccess,
    Login,
    Unavailable,
}

struct ListingOffer {
    id: String,
    seller: String,
    availability: String,
    price: i64,
    free_days: Option<u32>,
    owner_rental: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RentalAccess {
    Direct,
    Approval,
}

/// Whether this catalog row is rentable stock for the buyer it was projected
/// for. A signed-out projection says `login`; that is direct stock unless the
/// seller asks for approval first.
pub(crate) fn listing_rental_access(item: &Value) -> Option<RentalAccess> {
    if item["owned"].as_bool() == Some(true) || !item["buyerBlockReason"].is_null() {
        return None;
    }
    match item["buyerAction"].as_str() {
        Some("rent") => Some(RentalAccess::Direct),
        Some("login") => Some(if item["accessPolicy"].as_str() == Some("approval") {
            RentalAccess::Approval
        } else {
            RentalAccess::Direct
        }),
        Some("request_access") => Some(RentalAccess::Approval),
        _ => None,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RentalStock {
    pub available: usize,
    pub from_cents: Option<i64>,
    pub approval: bool,
}

/// Stock and the advertised monthly floor. Direct rentals set the floor while
/// any exist; approval-first stock is only the fallback when none does.
pub(crate) fn rental_stock<'a>(listings: impl IntoIterator<Item = &'a Value>) -> RentalStock {
    let mut direct_count = 0;
    let mut approval_count = 0;
    let mut direct_lowest: Option<i64> = None;
    let mut approval_lowest: Option<i64> = None;
    for item in listings {
        let cents = item["cyclePriceMinor"].as_i64();
        match listing_rental_access(item) {
            Some(RentalAccess::Direct) => {
                direct_count += 1;
                if let Some(cents) = cents {
                    direct_lowest = Some(direct_lowest.map_or(cents, |low: i64| low.min(cents)));
                }
            }
            Some(RentalAccess::Approval) => {
                approval_count += 1;
                if let Some(cents) = cents {
                    approval_lowest =
                        Some(approval_lowest.map_or(cents, |low: i64| low.min(cents)));
                }
            }
            None => {}
        }
    }
    if direct_count > 0 {
        RentalStock {
            available: direct_count + approval_count,
            from_cents: direct_lowest,
            approval: false,
        }
    } else {
        RentalStock {
            available: approval_count,
            from_cents: approval_lowest,
            approval: approval_count > 0,
        }
    }
}

type BuyerEligibility = (BuyerAction, Option<&'static str>);

fn buyer_eligibility(
    conn: &Connection,
    buyer: Option<&ListingViewer>,
    offer: &ListingOffer,
    seller_eligibility: &mut HashMap<(String, bool), BuyerEligibility>,
    pending_free_seconds: &HashMap<String, i64>,
) -> Result<BuyerEligibility, AppError> {
    if offer.availability != "available" {
        return Ok((BuyerAction::Unavailable, None));
    }
    let Some(buyer) = buyer else {
        return Ok((BuyerAction::Login, None));
    };
    if buyer.user_id == offer.seller {
        return Ok((
            if offer.owner_rental {
                BuyerAction::SelfRent
            } else {
                BuyerAction::Unavailable
            },
            None,
        ));
    }

    let paid = offer.price > 0;
    let key = (offer.seller.clone(), paid);
    let seller_view = if let Some(action) = seller_eligibility.get(&key) {
        *action
    } else {
        use crate::market_access::{self, AccessState, PRODUCT_CLIENT_HOST};
        let pricing = market_access::pricing_kind_for_rate(paid.then_some(offer.price));
        let view = if !market_access::product_access_allowed_tx(
            conn,
            &offer.seller,
            &buyer.user_id,
            &buyer.email,
            PRODUCT_CLIENT_HOST,
            pricing,
        )? {
            let blocked = match market_access::blocked_access_tx(
                conn,
                &offer.seller,
                &buyer.user_id,
                &buyer.email,
                PRODUCT_CLIENT_HOST,
                pricing,
                Utc::now().timestamp_millis(),
            )? {
                AccessState::Requested { .. } => Some("approval_pending"),
                AccessState::Denied => Some("access_denied"),
                AccessState::Apply => None,
            };
            (BuyerAction::RequestAccess, blocked)
        } else if paid {
            match crate::market_provider_finance::require_paid_offer_setup_tx(conn, &offer.seller) {
                Ok(()) => (BuyerAction::Rent, None),
                Err(AppError::Forbidden(_)) => {
                    (BuyerAction::Unavailable, Some("paid_offer_unavailable"))
                }
                Err(other) => return Err(other),
            }
        } else {
            (BuyerAction::Rent, None)
        };
        seller_eligibility.insert(key, view);
        view
    };
    if let (BuyerAction::Rent, Some(days)) = (seller_view.0, offer.free_days) {
        if crate::market_common::read_free_usage_remaining_tx(
            conn,
            &buyer.user_id,
            &offer.seller,
            "client_host",
            &offer.id,
            days,
            pending_free_seconds
                .get(&offer.seller)
                .copied()
                .unwrap_or_default(),
        )? <= 0
        {
            return Ok((BuyerAction::Unavailable, Some("free_allowance_exhausted")));
        }
    }
    Ok(seller_view)
}

// Previous shop bundles expect a count of completed UTC hours on the unqualified URL.
fn legacy_available_hours(
    c: &Connection,
    viewer: Option<&str>,
) -> Result<HashMap<String, i64>, AppError> {
    let mut stmt = c.prepare(
        "SELECT installation_id, count(*) FROM (
             SELECT p.installation_id
             FROM online_client_probes p JOIN online_client_listings l ON l.installation_id=p.installation_id
             WHERE p.healthy=1 AND p.bucket >= (unixepoch()/3600-24)*12 AND p.bucket < (unixepoch()/3600)*12
               AND (l.state='listed' OR (l.seller_id=?1 AND l.state!='unlisted'))
             GROUP BY p.installation_id, p.bucket/12 HAVING count(DISTINCT p.bucket)>=10
         ) GROUP BY installation_id"
    ).market()?;
    stmt.query_map(params![viewer], |r| Ok((r.get(0)?, r.get(1)?)))
        .market()?
        .collect::<crate::db::Result<_>>()
        .market()
}

async fn listings(
    State(s): State<ServerState>,
    Query(query): Query<ListingsQuery>,
    h: HeaderMap,
) -> Reply {
    let viewer = crate::api::resolve_router_session(&s, &h).await?;
    let viewer = viewer.map(|session| ListingViewer {
        user_id: session.user_id,
        email: session.email,
    });
    Ok(Json(listings_value(s, query, viewer).await?))
}

/// Anonymous catalog view, byte-identical to what the public endpoint serves
/// to a signed-out browser. The SEO document layer renders this into the
/// statically served client-market page.
pub(crate) async fn public_listings_value(s: &ServerState) -> Result<Value, AppError> {
    let query = ListingsQuery {
        include_available_hours24: None,
        installation_id: None,
        owned_only: false,
    };
    listings_value(s.clone(), query, None).await
}

#[derive(Debug, Clone)]
pub(crate) struct ListingViewer {
    pub(crate) user_id: String,
    pub(crate) email: String,
}

/// The same catalog the endpoint serves, computed for an already authenticated
/// viewer rather than for whatever header one request carried.
pub(crate) async fn listings_value_for_viewer(
    s: &ServerState,
    viewer: ListingViewer,
) -> Result<Value, AppError> {
    let query = ListingsQuery {
        // The scanner never reads the field; None would pay for the legacy
        // availability-hours computation on every alert.
        include_available_hours24: Some(false),
        installation_id: None,
        owned_only: false,
    };
    listings_value(s.clone(), query, Some(viewer)).await
}

async fn listings_value(
    s: ServerState,
    query: ListingsQuery,
    viewer: Option<ListingViewer>,
) -> Result<Value, AppError> {
    if query.owned_only && viewer.is_none() {
        return Err(AppError::Unauthorized("login required".into()));
    }
    s.store
        .clone()
        .read(move |c| listings_tx(c, &s, query, viewer))
        .await
}

fn listings_tx(
    c: &Connection,
    s: &ServerState,
    query: ListingsQuery,
    viewer: Option<ListingViewer>,
) -> Result<Value, AppError> {
    let me = viewer.as_ref().map(|viewer| viewer.user_id.as_str());
    let scoped_installations = if let Some(id) = query.installation_id.as_deref() {
        Some(json!([id]).to_string())
    } else if query.owned_only {
        let mut rows = c
            .prepare("SELECT installation_id FROM online_client_listings WHERE seller_id=?1")
            .market()?;
        let ids = rows
            .query_map(params![me], |row| row.get::<_, String>(0))
            .market()?
            .collect::<crate::db::Result<Vec<_>>>()
            .market()?;
        Some(json!(ids).to_string())
    } else {
        None
    };
    let health =
        crate::store::installation_health_minutes_24h_for(c, scoped_installations.as_deref())?;
    let month = online_minutes_30d(c, scoped_installations.as_deref())?;
    let legacy_hours = query
        .include_available_hours24
        .unwrap_or(scoped_installations.is_none())
        .then(|| legacy_available_hours(c, me))
        .transpose()?;
    let owner_filter = if query.owned_only {
        "AND l.seller_id=?1"
    } else {
        ""
    };
    let item_filter = if query.installation_id.is_some() {
        "AND l.installation_id=?2"
    } else {
        "AND ?2 IS NULL"
    };
    let mut stmt = c.prepare(&format!(
        "SELECT l.installation_id, l.revision, l.state, l.cycle_price_minor, l.free_days, l.trial_hours,
                l.country_code, l.egress_ip, l.check_json, l.probe_healthy, l.observed_at, l.seller_id IS ?1,
                l.occupied, t.subdomain, coalesce(i.last_seen_ip!=l.egress_ip,0), mp.id,
                l.probe_error, o.delivery_attempts, i.created_at, l.availability, l.exclusive_management, l.owner_rental,
                l.title, l.owner_email, l.seller_id,l.idle_release
         FROM online_client_supply l
         JOIN installations i ON i.id=l.installation_id
         JOIN installation_client_tunnels t ON t.installation_id=l.installation_id
         LEFT JOIN market_provider_profiles mp ON mp.user_id=l.seller_id
         LEFT JOIN online_client_operations o ON o.installation_id=l.installation_id
         WHERE (l.state='listed' OR (l.seller_id=?1 AND (l.state!='unlisted' OR EXISTS(SELECT 1 FROM online_client_leases active WHERE active.installation_id=l.installation_id AND active.released_at IS NULL))))
           {owner_filter} {item_filter}
         ORDER BY (l.availability='available') DESC, i.created_at, l.installation_id"
    )).market()?;
    let now = stamp();
    let rows = stmt.query_map(params![me, query.installation_id], |r| {
        let installation: String = r.get(0)?;
        let check = r.get::<_, Option<String>>(8)?
            .and_then(|value| serde_json::from_str::<Value>(&value).ok()).unwrap_or_default();
        let owned: bool = r.get(11)?;
        // A Client that rents out its own subdomain sells that name, so the
        // shop shows it; other Clients stay behind a neutral label.
        let physical_host = check["physicalHostLease"].as_bool() == Some(true);
        let label = if owned || physical_host { r.get(13)? } else { public_label(&installation) };
        let (healthy, observed) = health.get(&installation).copied().unwrap_or_default();
        let rate = (observed > 0).then(|| crate::store::observed_online_rate(healthy, observed));
        let (online_30d, observed_30d, observed_days_30d) = month.get(&installation).copied().unwrap_or_default();
        let rate_30d = (observed_30d > 0).then(|| {
            crate::store::observed_online_rate(online_30d as usize, observed_30d as usize)
        });
        let offer = ListingOffer {
            id: installation,
            seller: r.get(24)?,
            availability: r.get(19)?,
            price: r.get(3)?,
            free_days: r.get(4)?,
            owner_rental: r.get(21)?,
        };
        let error = r.get::<_, Option<String>>(16)?;
        let mut item = json!({
            "installationId": offer.id, "revision": r.get::<_, i64>(1)?, "state": r.get::<_, String>(2)?,
            "idleRelease": r.get::<_,bool>(25)?, "cyclePriceMinor": offer.price, "freeDays": offer.free_days,
            "trialHours": r.get::<_, i64>(5)?, "country": r.get::<_, Option<String>>(6)?,
            "egressIp": crate::store::visible_host_ip(r.get(7)?, owned), "egressDiffers": r.get::<_, bool>(14)?,
            "aiReach": ai_reach::public(&check["aiReach"], now),
            "hardware": check["hardware"], "healthy": r.get::<_, bool>(9)?, "observedAt": r.get::<_, Option<i64>>(10)?,
            "owned": owned, "occupied": r.get::<_, bool>(12)?, "label": label,
            "clientUrl": owned.then(|| s.config.tunnel_url(&label)),
            "physicalHost": physical_host, "hostUrl": physical_host.then(|| s.config.tunnel_url(&label)),
            "providerId": r.get::<_, Option<String>>(15)?,
            "lastError": if owned { error.as_deref() } else { None },
            "attempts": if owned { r.get::<_, Option<i64>>(17)? } else { None },
            "registeredAt": r.get::<_, String>(18)?, "availability": offer.availability,
            "exclusiveManagement": r.get::<_, bool>(20)?, "ownerRental": offer.owner_rental,
            "onlineRate24h": rate, "observedMinutes24h": observed,
            "observationCoverage24h": crate::store::observation_coverage(observed),
            "onlineRate30d": rate_30d, "observedMinutes30d": observed_30d, "observedDays30d": observed_days_30d,
            "title": r.get::<_, Option<String>>(22)?, "sellerEmail": r.get::<_, String>(23)?,
        });
        if error.as_deref() == Some(console::ERROR) {
            item["consoleUnreachable"] = json!(true);
            if owned {
                item["consoleUnreachableSince"] = check["consoleUnreachableSince"].clone();
            }
        }
        if let Some(hours) = &legacy_hours {
            item["availableHours24"] = json!(hours.get(&offer.id).copied().unwrap_or_default());
        }
        Ok((item, offer))
    }).market()?.collect::<crate::db::Result<Vec<_>>>().market()?;
    let mut seller_eligibility = HashMap::new();
    let pending_free_seconds = match me {
        Some(buyer)
            if !query.owned_only && rows.iter().any(|(_, offer)| offer.free_days.is_some()) =>
        {
            pending_free_seconds_by_seller(c, buyer)?
        }
        _ => HashMap::new(),
    };
    // Public label (§展示与权限): the seller account's blocked requests in the
    // last 30 days, one batched read for the page, omitted at 0.
    let violations = crate::request_moderation::store::violations_30d_or_empty(
        c,
        rows.iter().map(|(_, offer)| offer.seller.as_str()),
        "client-market-catalog",
    );
    let records = record::of(c, rows.iter().map(|(_, offer)| offer.seller.as_str()), now);
    let mut listings = Vec::with_capacity(rows.len());
    for (mut item, offer) in rows {
        item["maintenance"] = json!(maintenance::view(
            c,
            &offer.id,
            Utc::now().timestamp_millis(),
            None,
            None
        )?);
        if let Some(count) = violations.get(&offer.seller) {
            item["violations30d"] = json!(count);
        }
        if let Some(record) = records.get(&offer.seller) {
            item["rentalRecord"] = json!(record);
        }
        let (action, reason) = buyer_eligibility(
            c,
            viewer.as_ref(),
            &offer,
            &mut seller_eligibility,
            &pending_free_seconds,
        )?;
        item["buyerAction"] = json!(action);
        if let Some(reason) = reason {
            item["buyerBlockReason"] = json!(reason);
        }
        let pricing_kind =
            crate::market_access::pricing_kind_for_rate((offer.price > 0).then_some(offer.price));
        let mode = crate::market_access::product_policy_mode_tx(
            c,
            &offer.seller,
            crate::market_access::PRODUCT_CLIENT_HOST,
            pricing_kind,
        )?;
        item["accessPolicy"] = json!(if mode == crate::market_access::MODE_WHITELIST {
            "approval"
        } else {
            "open"
        });
        listings.push(item);
    }
    Ok(json!({"listings":listings,"rentalsPaused":crate::market_payments::rentals_paused_tx(c)?}))
}
/// Online and observed minutes over the last 30 UTC days, and how many of
/// those days have any observation, from the retained daily rollup.
fn online_minutes_30d(
    c: &Connection,
    installation_ids: Option<&str>,
) -> Result<HashMap<String, (i64, i64, i64)>, AppError> {
    let scope = match installation_ids {
        Some(_) => "AND installation_id IN (SELECT value FROM json_each(?1))",
        None => "AND ?1 IS NULL",
    };
    let mut stmt = c
        .prepare(&format!(
            "SELECT installation_id, SUM(online_minutes), SUM(observed_minutes), SUM(observed_minutes>0)
               FROM installation_online_days WHERE day_utc>=date('now','-29 days')
               {scope}
              GROUP BY installation_id",
        ))
        .market()?;
    stmt.query_map(params![installation_ids], |r| {
        Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
    })
    .market()?
    .collect::<crate::db::Result<_>>()
    .market()
}

fn public_label(installation: &str) -> String {
    let short: String = installation
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    format!("client-{short}")
}
/// Business dates of a Client rental, shared by the tenant's and the seller's
/// views. `grant_until` is only the access window the Client enforces (it runs
/// past a trial, rolls forward for open-ended free rentals and adds grace to a
/// paid month), so it is never shown as a date except as the real end of a
/// fixed free term.
///
/// Needs `r` (the lease), `q` (its quote) and the [`LEASE_TERM_JOINS`].
const LEASE_TERM_COLUMNS: &str = "
    CASE WHEN c.status IN ('active','ending','suspended') THEN unixepoch(p.period_end) END,
    CASE WHEN c.status='active' AND c.renewal_policy='automatic' AND r.state='active'
          AND r.cutoff_at IS NULL AND r.released_at IS NULL
          AND (r.reclaim_effective_at IS NULL OR r.reclaim_cancelled_at IS NOT NULL)
         THEN unixepoch(p.period_end) END,
    CASE WHEN c.id IS NULL AND q.free_days IS NOT NULL THEN r.grant_until END,
    CASE WHEN r.state NOT IN ('starting','active') OR r.cutoff_at IS NOT NULL
         THEN coalesce(r.cutoff_at,r.released_at) END,
    CASE WHEN c.status IN ('pending_activation','trialing') AND c.paid_started_at IS NULL
          AND c.trial_seconds_remaining>0 THEN c.trial_seconds_remaining END";
pub(crate) const SUSPENSION_SINCE: &str = "CASE WHEN c.status='suspended' AND c.paid_started_at IS NOT NULL
    AND c.suspension_cause IS NULL AND c.renewal_policy='automatic'
    AND r.state='active' AND r.cutoff_at IS NULL AND r.released_at IS NULL THEN unixepoch(c.suspended_at) END";

pub(crate) fn read_suspension_end(
    row: &crate::db::Row<'_>,
    col: usize,
) -> crate::db::Result<Option<i64>> {
    Ok(row
        .get::<_, Option<i64>>(col)?
        .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
        .map(|since| wallet::suspension_deadline("client_host", since).timestamp()))
}

const LEASE_TERM_JOINS: &str = "
    LEFT JOIN market_platform_contracts c ON c.product_kind='client_host' AND c.product_ref=r.id
    LEFT JOIN market_platform_periods p ON p.contract_id=c.id AND p.sequence=c.current_period_sequence";
/// [`LEASE_TERM_COLUMNS`] for rows that are not rentals.
const NO_LEASE_TERM: &str = "NULL,NULL,NULL,NULL,NULL,NULL";

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LeaseTerm {
    suspension_ends_at: Option<i64>,
    /// End of the paid month, once a period exists and the contract still runs.
    paid_through: Option<i64>,
    /// When the wallet is charged next: only a running rental set to renew.
    next_charge_at: Option<i64>,
    /// Real end of a fixed free term.
    term_ends_at: Option<i64>,
    /// When a leaving rental stopped serving.
    ended_at: Option<i64>,
    /// Trial time left, only while the rental is in its trial.
    trial_seconds_remaining: Option<i64>,
}

impl LeaseTerm {
    fn read(row: &crate::db::Row<'_>, first: usize) -> crate::db::Result<Self> {
        Ok(Self {
            paid_through: row.get(first)?,
            next_charge_at: row.get(first + 1)?,
            term_ends_at: row.get(first + 2)?,
            ended_at: row.get(first + 3)?,
            trial_seconds_remaining: row.get(first + 4)?,
            suspension_ends_at: read_suspension_end(row, first + 5)?,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SellerItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    idle: Option<idle::View>,
    #[serde(flatten)]
    prices: Option<price_changes::PriceView>,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    share_use: Option<Value>,
    listing_id: Option<String>,
    label: String,
    state: String,
    cycle_price_minor: i64,
    tenant_email: Option<String>,
    termination_id: Option<String>,
    title: Option<String>,
    paused: bool,
    host_sync_pending: bool,
    sync_retry_available: bool,
    /// A scheduled reclaim that has not been cancelled.
    reclaim_effective_at: Option<i64>,
    reclaim_mode: Option<String>,
    /// The seller may reclaim this running rental now.
    reclaimable: bool,
    started_at: Option<i64>,
    end_reason: Option<String>,
    interrupted: bool,
    change: Option<changes::Status>,
    change_waiver: Option<Value>,
    /// Business dates; `endedAt` also dates the history row.
    #[serde(flatten)]
    term: LeaseTerm,
    #[serde(skip)]
    billing_from: Option<i64>,
    #[serde(skip)]
    contract_id: Option<String>,
    /// Service time of the current period as settlement recorded it.
    available_seconds: Option<i64>,
    unavailable_seconds: Option<i64>,
    settled_through: Option<String>,
    /// What this rental earned the seller so far, in wallet units: rent net
    /// of the platform fee plus any termination compensation. Same figures
    /// as the Owner audit. `None` for free rentals.
    income_units: Option<String>,
    /// The tenant account; only keys the public violation label.
    #[serde(skip)]
    tenant_user_id: Option<String>,
    /// The tenant's blocked requests in the last 30 days, omitted at 0.
    #[serde(rename = "violations30d", skip_serializing_if = "Option::is_none")]
    violations_30d: Option<i64>,
    /// What an early reclaim would pay the tenant now. Omitted when it never does.
    #[serde(skip_serializing_if = "Option::is_none")]
    reclaim_compensation: Option<crate::client_market_termination::ReclaimEstimate>,
    /// Taken from this rental's income for an early reclaim.
    #[serde(skip_serializing_if = "Option::is_none")]
    reclaim_paid_units: Option<String>,
}

const SELLER_HISTORY_PAGE_SIZE: i64 = 5;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SellerInventoryView {
    Current,
    History,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SellerInventoryQuery {
    view: Option<SellerInventoryView>,
    installation_id: Option<String>,
    search: Option<String>,
    page: Option<u32>,
}

#[derive(Default)]
struct SellerInventoryScope<'a> {
    seller_id: &'a str,
    installation_id: Option<&'a str>,
    view: Option<&'a str>,
    search: &'a str,
}

const SELLER_RENTAL_SCOPE: &str = "r.seller_id=?1
    AND (?2 IS NULL OR (l.seller_id=r.seller_id AND l.installation_id=?2))
    AND (?3 IS NULL OR (r.state='released')=(?3='history'))
    AND (?4='' OR instr(lower(coalesce(r.host_label,r.alias)),?4)>0
          OR instr(lower(coalesce(l.title,'')),?4)>0 OR instr(lower(r.tenant_email),?4)>0)";

async fn seller_inventory(
    State(s): State<ServerState>,
    Query(q): Query<SellerInventoryQuery>,
    headers: HeaderMap,
) -> Reply {
    let seller = actor(&s, &headers).await?;
    let conn = s.store.conn.lock().await;
    let mode = match q.view {
        Some(SellerInventoryView::History) => Some("history"),
        Some(SellerInventoryView::Current) => Some("current"),
        None => None,
    };
    let search = if mode == Some("history") {
        q.search.as_deref().unwrap_or("").trim().to_lowercase()
    } else {
        String::new()
    };
    let scope = SellerInventoryScope {
        seller_id: &seller.user_id,
        installation_id: q.installation_id.as_deref(),
        view: mode,
        search: &search,
    };
    let mut records = record::of(&conn, [scope.seller_id], stamp());
    let record = records.remove(scope.seller_id);
    if mode != Some("history") {
        return Ok(Json(
            json!({ "items": seller_items(&conn, &scope, -1, 0)?, "rentalRecord": record }),
        ));
    }
    let tx = conn.transaction().market()?;
    let total: i64 = tx
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM online_client_leases r
                  JOIN online_client_quotes q ON q.id=r.quote_id
                  JOIN online_client_listings l ON l.installation_id=r.installation_id
                  WHERE {SELLER_RENTAL_SCOPE}"
            ),
            params![
                scope.seller_id,
                scope.installation_id,
                scope.view,
                scope.search
            ],
            |row| row.get(0),
        )
        .market()?;
    let last = (total / SELLER_HISTORY_PAGE_SIZE
        + i64::from(total % SELLER_HISTORY_PAGE_SIZE != 0))
    .max(1);
    let page = i64::from(q.page.unwrap_or(1)).clamp(1, last);
    let items = seller_items(
        &tx,
        &scope,
        SELLER_HISTORY_PAGE_SIZE,
        (page - 1) * SELLER_HISTORY_PAGE_SIZE,
    )?;
    tx.commit().market()?;
    Ok(Json(
        json!({ "items": items, "total": total, "page": page, "pageSize": SELLER_HISTORY_PAGE_SIZE, "rentalRecord": record }),
    ))
}

fn seller_items(
    conn: &Connection,
    scope: &SellerInventoryScope<'_>,
    limit: i64,
    offset: i64,
) -> Result<Vec<SellerItem>, AppError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT r.id, coalesce(r.host_label,r.alias), r.state, coalesce(c.cycle_price_minor,q.cycle_price_minor), r.tenant_email, r.created_at,
                CASE WHEN l.seller_id=r.seller_id THEN l.installation_id END,(SELECT t.id FROM client_market_terminations t WHERE t.installation_id=r.id),
                l.title, l.paused_at IS NOT NULL,
                CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_effective_at END,
                CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_mode END,
                r.state IN ('starting','active') AND r.cutoff_at IS NULL AND r.released_at IS NULL AND r.buyer_id!=r.seller_id,
                coalesce(r.activated_at,r.created_at),
                (SELECT t.reason FROM client_market_terminations t WHERE t.installation_id=r.id),
                CASE WHEN r.released_at IS NULL AND r.activated_at IS NOT NULL
                     THEN coalesce(max(unixepoch(p.period_start),r.activated_at),r.activated_at) END,
                c.id, l.seller_id=r.seller_id AND l.unlist_pending=1, 0, r.buyer_id,
                {LEASE_TERM_COLUMNS}, {SUSPENSION_SINCE},
                (SELECT t.change_waiver_json FROM client_market_terminations t WHERE t.installation_id=r.id)
           FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
           JOIN online_client_listings l ON l.installation_id=r.installation_id
           {LEASE_TERM_JOINS}
          WHERE {SELLER_RENTAL_SCOPE}
          UNION ALL
         SELECT l.installation_id, coalesce(t.subdomain,l.installation_id), coalesce(inventory.availability,'unavailable'),
                l.cycle_price_minor, NULL, l.updated_at, l.installation_id, NULL,
                l.title, l.paused_at IS NOT NULL, NULL, NULL, 0, NULL, NULL, NULL, NULL, l.unlist_pending=1,
                EXISTS(SELECT 1 FROM online_client_operations o WHERE o.installation_id=l.installation_id AND o.sequence=l.sequence
                  AND (l.state='locking' OR (l.unlist_pending=1 AND json_extract(o.request_json,'$.action.operation')='unlist'))),
                NULL, {NO_LEASE_TERM}, NULL
           FROM online_client_listings l LEFT JOIN online_client_supply inventory ON inventory.installation_id=l.installation_id
           LEFT JOIN installation_client_tunnels t ON t.installation_id=l.installation_id
          WHERE l.seller_id=?1 AND (?2 IS NULL OR l.installation_id=?2) AND (?3 IS NULL OR ?3='current')
            AND ((l.state!='unlisted' AND inventory.installation_id IS NOT NULL AND t.subdomain IS NOT NULL)
                 OR (?3='current' AND l.unlist_pending=1)) AND NOT EXISTS (
                SELECT 1 FROM online_client_leases r WHERE r.installation_id=l.installation_id AND r.released_at IS NULL)
          ORDER BY 6 DESC, 1 LIMIT ?5 OFFSET ?6"
    )).market()?;
    let items = stmt
        .query_map(
            params![
                scope.seller_id,
                scope.installation_id,
                scope.view,
                scope.search,
                limit,
                offset
            ],
            |row| {
                Ok(SellerItem {
                    idle: None,
                    prices: None,
                    id: row.get(0)?,
                    share_use: None,
                    listing_id: row.get(6)?,
                    label: row.get(1)?,
                    state: row.get(2)?,
                    cycle_price_minor: row.get(3)?,
                    tenant_email: row.get(4)?,
                    termination_id: row.get(7)?,
                    title: row.get(8)?,
                    paused: row.get(9)?,
                    host_sync_pending: row.get(17)?,
                    sync_retry_available: row.get(18)?,
                    reclaim_effective_at: row.get(10)?,
                    reclaim_mode: row.get(11)?,
                    reclaimable: row.get(12)?,
                    started_at: row.get(13)?,
                    end_reason: row.get(14)?,
                    interrupted: false,
                    change: None,
                    change_waiver: row
                        .get::<_, Option<String>>(26)?
                        .and_then(|v| serde_json::from_str(&v).ok()),
                    term: LeaseTerm::read(row, 20)?,
                    billing_from: row.get(15)?,
                    contract_id: row.get(16)?,
                    available_seconds: None,
                    unavailable_seconds: None,
                    settled_through: None,
                    income_units: None,
                    tenant_user_id: row.get(19)?,
                    violations_30d: None,
                    reclaim_compensation: None,
                    reclaim_paid_units: None,
                })
            },
        )
        .market()?
        .collect::<crate::db::Result<Vec<SellerItem>>>()
        .market()?;
    let mut items = items;
    for item in items.iter_mut() {
        if item.state == "share_in_use" {
            item.share_use = client_share_use(conn, &item.id)?;
        }
        if item.state == "active" {
            if item.cycle_price_minor == 0 && item.reclaimable {
                item.idle = idle::view_tx(conn, &item.id, stamp());
                if item.idle.as_ref().is_some_and(|v| v.used_since_notice) {
                    item.reclaim_effective_at = None;
                    item.reclaim_mode = None;
                }
            }
            item.prices = price_changes::view_tx(conn, &item.id)?;
            if item
                .prices
                .as_ref()
                .is_some_and(|v| v.next_price_minor.is_none())
            {
                item.term.next_charge_at = None;
            }
            item.change = changes::status_tx(conn, &item.id, stamp())?;
            item.interrupted =
                outage::status_tx(conn, &item.id, stamp())?.is_some_and(|s| s.started_at.is_some());
        }
        if let Some(from) = item.billing_from {
            if let Some(billed) = crate::client_market_audit::billed_time_tx(conn, &item.id, from)?
            {
                item.available_seconds = Some(billed.available_seconds);
                item.unavailable_seconds = Some(billed.unavailable_seconds);
                item.settled_through = billed.settled_through;
            }
        }
        if let Some(contract) = item.contract_id.as_deref() {
            let income: i64 = conn
                .query_row(
                    "SELECT coalesce((SELECT SUM(l.net_amount_units-l.reversed_units)
                         FROM market_delivery_slices d JOIN market_provider_earning_lots l ON l.delivery_slice_id=d.id
                        WHERE d.contract_kind='client_host' AND d.contract_id=?1),0)
                      + coalesce((SELECT SUM(c.amount_units-c.reversed_units)
                         FROM client_market_terminations t JOIN client_termination_compensations c ON c.id=t.id
                        WHERE t.contract_id=?1),0)",
                    params![contract],
                    |r| r.get(0),
                )
                .market()?;
            item.income_units = Some(income.to_string());
        }
    }
    let violations = crate::request_moderation::store::violations_30d_or_empty(
        conn,
        items
            .iter()
            .filter_map(|item| item.tenant_user_id.as_deref()),
        "client-seller-rentals",
    );
    let contracts = |running: bool| -> Vec<&str> {
        items
            .iter()
            .filter(|item| item.reclaimable == running)
            .filter_map(|item| item.contract_id.as_deref())
            .collect()
    };
    let mut estimates = crate::client_market_termination::estimates_tx(conn, &contracts(true))?;
    let mut paid = crate::client_market_termination::reclaims_paid_tx(conn, &contracts(false))?;
    for item in items.iter_mut() {
        if let Some(id) = item.contract_id.as_ref() {
            item.reclaim_compensation = estimates.remove(id);
            item.reclaim_paid_units = paid.remove(id).map(|units| units.to_string());
        }
        item.violations_30d = item
            .tenant_user_id
            .as_ref()
            .and_then(|id| violations.get(id))
            .copied();
    }
    Ok(items)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeaseListQuery {
    #[serde(default)]
    current: bool,
    focus: Option<String>,
    lease_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Onboarding {
    event: String,
}

fn record_onboarding(c: &Connection, buyer: &str, id: &str, event: &str) -> Result<(), AppError> {
    use crate::store::client_web_sessions::WORKSPACE_ACCESS;
    if !matches!(event, "ready" | "provider" | "load_failed" | "connected") {
        return Err(conflict("unknown workspace milestone"));
    }
    let accepted = c.execute(
        &format!(
            "INSERT INTO client_rental_onboarding(lease_id,event,occurred_at)
            SELECT r.id,?3,unixepoch() FROM online_client_leases r
            JOIN online_client_listings l USING(installation_id)
            JOIN public_hosts p ON p.label=r.alias AND p.subject_id=r.id
            WHERE r.id=?1 AND r.buyer_id=?2 AND {WORKSPACE_ACCESS}
              AND (?3!='connected' OR EXISTS(SELECT 1 FROM online_client_share_bindings WHERE lease_id=r.id))
            ON CONFLICT(lease_id,event) DO UPDATE SET occurred_at=occurred_at"
        ),
        params![id, buyer, event],
    )
    .market()?;
    if accepted == 1 && event != "load_failed" {
        idle::touch_tx(c, id, buyer, stamp())?;
    }
    Ok(())
}

async fn onboarding(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<Onboarding>,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    record_onboarding(&tx, &a.user_id, &id, &input.event)?;
    tx.commit().market()?;
    Ok(Json(json!({})))
}

async fn mine(
    State(s): State<ServerState>,
    Query(query): Query<LeaseListQuery>,
    h: HeaderMap,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let leases = buyer_leases(&c, &s.config, &a.user_id, &query)?;
    Ok(Json(json!({ "leases": leases })))
}

pub(crate) const INTERNAL_EVENT_KINDS: &str = "'probe_skipped','entry_down','idle_share_seen'";

fn buyer_leases(
    c: &Connection,
    config: &crate::config::Config,
    buyer_id: &str,
    query: &LeaseListQuery,
) -> Result<Vec<Value>, AppError> {
    use crate::store::client_web_sessions::WORKSPACE_ACCESS;
    let mut stmt=c.prepare(&format!("SELECT r.id,r.installation_id,coalesce(r.host_label,r.alias),r.state,r.activated_at,r.cutoff_at,r.released_at,
        COALESCE((SELECT json_group_array(json_object('kind',kind,'at',recorded_at,'count',occurrences)) FROM (SELECT kind,recorded_at,occurrences FROM online_client_events WHERE lease_id=r.id AND kind NOT IN ({INTERNAL_EVENT_KINDS}) ORDER BY id DESC LIMIT 50)),'[]'),
        (SELECT id FROM client_market_terminations t WHERE t.installation_id=r.id),coalesce(c.cycle_price_minor,q.cycle_price_minor),coalesce(c.renewal_policy='automatic',q.auto_renew),l.country_code,
        h.status,r.created_at,
        l.title,
        CASE WHEN r.state='active' AND r.cutoff_at IS NULL THEN l.egress_ip END,
        CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_effective_at END,
        CASE WHEN r.reclaim_cancelled_at IS NULL AND r.state IN ('starting','active') AND r.cutoff_at IS NULL THEN r.reclaim_mode END,
        c.id,c.after_trial,c.status,c.paid_started_at IS NOT NULL,
        (SELECT s.subdomain FROM online_client_share_bindings b JOIN shares s ON s.share_id=b.share_id
          WHERE b.lease_id=r.id AND s.subdomain IS NOT NULL ORDER BY s.created_at LIMIT 1),
        r.buyer_id=r.seller_id,l.owner_email,
        CASE WHEN r.reclaim_cancelled_at IS NULL AND r.reclaim_effective_at IS NOT NULL AND r.reclaim_note!='' THEN r.reclaim_note END,
        CASE WHEN r.reclaim_cancelled_at IS NULL AND r.reclaim_effective_at IS NOT NULL THEN r.reclaim_reason END,
        (SELECT t.reason FROM client_market_terminations t WHERE t.installation_id=r.id)='provider_reclaim',
        coalesce(i.last_seen_ip!=l.egress_ip,0),
        {LEASE_TERM_COLUMNS}, {SUSPENSION_SINCE},
        EXISTS(SELECT 1 FROM public_hosts p WHERE p.label=r.alias AND p.subject_id=r.id AND {WORKSPACE_ACCESS}),
        (SELECT json_group_array(share_id) FROM (
          SELECT b.share_id FROM online_client_share_bindings b JOIN shares s ON s.share_id=b.share_id
          WHERE b.lease_id=r.id AND r.state='active' AND r.cutoff_at IS NULL ORDER BY s.created_at,b.share_id)),
        CASE WHEN r.state IN ('starting','active') AND r.cutoff_at IS NULL AND r.released_at IS NULL THEN l.check_json END,
        {ending_at},
        CASE WHEN r.state='active' AND r.cutoff_at IS NULL AND r.released_at IS NULL THEN
          CASE WHEN called.lease_id IS NOT NULL THEN 1 ELSE EXISTS(
            SELECT 1 FROM online_client_share_bindings b CROSS JOIN share_request_logs log
            WHERE b.lease_id=r.id AND log.share_id=b.share_id AND log.user_email=r.tenant_email COLLATE NOCASE
              AND log.created_at>r.activated_at AND log.is_health_check=0 AND log.status_code BETWEEN 200 AND 299
            LIMIT 1
          ) END
        END,
        called.lease_id IS NOT NULL,
        EXISTS(SELECT 1 FROM online_client_share_bindings WHERE lease_id=r.id),
        EXISTS(SELECT 1 FROM client_rental_onboarding WHERE lease_id=r.id AND event='connected'),
        EXISTS(SELECT 1 FROM client_rental_onboarding WHERE lease_id=r.id AND event='provider'),
        CASE WHEN r.buyer_id!=r.seller_id AND (
          (r.state IN ('starting','active') AND r.cutoff_at IS NULL AND r.released_at IS NULL)
          OR coalesce(r.cutoff_at,r.released_at)>=?5) THEN r.seller_id END,
        (SELECT t.reason FROM client_market_terminations t WHERE t.installation_id=r.id AND t.reason IN ('idle','unused')),r.idle_days,
        r.state='active' AND r.cutoff_at IS NULL AND r.released_at IS NULL AND l.probe_error IS 'console_unreachable',
        (SELECT json_group_array(b.share_id) FROM online_client_share_bindings b
          JOIN token_market_listings t ON t.share_id=b.share_id AND t.installation=r.installation_id
          WHERE b.lease_id=r.id AND r.state='active' AND r.cutoff_at IS NULL
            AND t.seller=r.buyer_id AND t.applied_ms IS NOT NULL AND t.retired_ms IS NULL
            AND (t.expires_ms IS NULL OR t.expires_ms>unixepoch()*1000))
        FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
        JOIN online_client_listings l ON l.installation_id=r.installation_id LEFT JOIN installations i ON i.id=r.installation_id
        LEFT JOIN client_rental_onboarding called ON called.lease_id=r.id AND called.event='called'
        {LEASE_TERM_JOINS} {price_join}
        LEFT JOIN market_wallet_holds h ON h.id=c.activation_hold_id WHERE r.buyer_id=?1
        AND (NOT ?2 OR r.released_at IS NULL OR r.id=?3)
        AND (?4 IS NULL OR r.id=?4)
        ORDER BY r.released_at IS NULL DESC,r.created_at DESC LIMIT CASE WHEN ?2 THEN -1 ELSE 200 END", ending_at=expiry::ending_at(), price_join=price_changes::PRICE_JOIN)).market()?;
    let now = stamp();
    let mut first_calls = Vec::new();
    let mut sellers = Vec::new();
    let mut rows = stmt
        .query_map(params![buyer_id, query.current, query.focus, query.lease_id, now - CONTACT_WINDOW.num_seconds()], |r| {
            sellers.push(r.get::<_, Option<String>>(44)?);
            let alias: String = r.get(2)?;
            let share: Option<String> = r.get(22)?;
            let mut lease = json!({
                "leaseId": r.get::<_, String>(0)?, "installationId": r.get::<_, String>(1)?, "alias": alias,
                "state": r.get::<_, String>(3)?, "activatedAt": r.get::<_, Option<i64>>(4)?,
                "cutoffAt": r.get::<_, Option<i64>>(5)?, "releasedAt": r.get::<_, Option<i64>>(6)?,
                "terminationId": r.get::<_, Option<String>>(8)?, "clientUrl": config.tunnel_url(&alias),
                "events": serde_json::from_str::<Value>(&r.get::<_, String>(7)?).unwrap_or_default(),
                "cyclePriceMinor": r.get::<_, i64>(9)?, "autoRenew": r.get::<_, bool>(10)?,
                "country": r.get::<_, Option<String>>(11)?,
                "holdStatus": r.get::<_, Option<String>>(12)?, "createdAt": r.get::<_, i64>(13)?,
                "title": r.get::<_, Option<String>>(14)?,
                // The tenant judges the IP quality; only while the rental runs.
                "egressIp": r.get::<_, Option<String>>(15)?,
                "reclaimEffectiveAt": r.get::<_, Option<i64>>(16)?, "reclaimMode": r.get::<_, Option<String>>(17)?,
                // The reason stays visible after the reclaim executes.
                "reclaimReason": r.get::<_, Option<String>>(26)?,
                "contractId": r.get::<_, Option<String>>(18)?, "afterTrial": r.get::<_, Option<String>>(19)?,
                "contractStatus": r.get::<_, Option<String>>(20)?,
                "paidStarted": r.get::<_, Option<bool>>(21)?.unwrap_or(false),
                "shareUrl": share.map(|label| config.tunnel_url(&label)),
                "selfRental": r.get::<_, bool>(23)?, "sellerEmail": r.get::<_, String>(24)?,
                // Shown before and after a reclaim; the tenant must see why.
                "reclaimNote": r.get::<_, Option<String>>(25)?,
                "reclaimed": r.get::<_, Option<bool>>(27)?.unwrap_or(false),
                "egressDiffers": r.get::<_, bool>(28)?,
                "canOpen": r.get::<_,bool>(35)?,
                "shareIds": serde_json::from_str::<Vec<String>>(&r.get::<_,String>(36)?).unwrap_or_default(),
                "tokenShareIds": serde_json::from_str::<Vec<String>>(&r.get::<_,String>(48)?).unwrap_or_default(),
                "aiReach": ai_reach::public(&ai_reach::stored(r.get(37)?), stamp()),
                "endingAt": r.get::<_,Option<i64>>(38)?,
                "activationDeadline": r.get::<_, i64>(13)? + 600,
            });
            if r.get::<_,bool>(47)? {
                lease["consoleUnreachable"] = json!(true);
            }
            if let Some(reason)=r.get::<_,Option<String>>(45)? {
                lease["endReason"]=json!(reason);
                lease["idleDays"]=json!(r.get::<_,Option<i64>>(46)?);
            }
            if let Some(called) = r.get::<_,Option<bool>>(39)? {
                if called && !r.get::<_,bool>(40)? {
                    first_calls.push(r.get::<_,String>(0)?);
                }
                let account = called || r.get::<_,bool>(41)?;
                lease["setup"] = json!({
                    "account": account,
                    "connected": called || r.get::<_,bool>(42)?,
                    "called": called,
                    "pending": !account && r.get::<_,bool>(43)?,
                });
            }
            if let (Some(fields), Ok(Value::Object(term))) = (
                lease.as_object_mut(),
                serde_json::to_value(LeaseTerm::read(r, 29)?),
            ) {
                fields.extend(term);
            }
            Ok(lease)
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?;
    if !first_calls.is_empty() {
        c.execute(
            "INSERT OR IGNORE INTO client_rental_onboarding(lease_id,event,occurred_at)
             SELECT id,'called',unixepoch() FROM online_client_leases
             WHERE id IN (SELECT value FROM json_each(?1)) AND buyer_id=?2
               AND state='active' AND cutoff_at IS NULL AND released_at IS NULL",
            params![json!(first_calls).to_string(), buyer_id],
        )
        .market()?;
    }
    // The tenant sees the estimate once a reclaim is on its way.
    let mut estimates = {
        let reclaiming: Vec<&str> = rows
            .iter()
            .filter(|row| row["reclaimEffectiveAt"].is_i64())
            .filter_map(|row| row["contractId"].as_str())
            .collect();
        crate::client_market_termination::estimates_tx(c, &reclaiming)?
    };
    for row in rows.iter_mut() {
        if let Some(estimate) = row["contractId"]
            .as_str()
            .and_then(|id| estimates.remove(id))
        {
            row["reclaimCompensation"] = json!(estimate);
        }
    }
    let profiles = provider_contacts(c, sellers.iter().flatten().map(String::as_str))?;
    for (row, seller) in rows.iter_mut().zip(sellers) {
        if let Some(id) = seller {
            row["sellerContacts"] = json!(profiles.get(&id).map(Vec::as_slice).unwrap_or_default());
        }
        if row["state"] == "active"
            && let Some(id) = row["leaseId"].as_str()
        {
            let lease = id.to_owned();
            let status = outage::status_tx(c, id, now)?;
            row["change"] = json!(changes::status_tx(c, id, now)?);
            row["maintenance"] = json!(maintenance::view(
                c,
                row["installationId"].as_str().unwrap(),
                now * 1000,
                Some(buyer_id),
                status.as_ref().and_then(|s| s.started_at).map(|t| t * 1000)
            )?);
            row["outage"] = json!(status);
            price_changes::attach_tx(c, &lease, row)?;
            if row["cyclePriceMinor"] == 0 {
                idle::attach_tx(c, &lease, now, row);
            }
        }
    }
    Ok(rows)
}

pub(crate) fn rental_label(host: &str) -> bool {
    let label = host.split('.').next().unwrap_or("");
    label
        .strip_prefix("rent-")
        .is_some_and(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}
pub(crate) async fn alias(
    s: &ServerState,
    label: &str,
) -> Result<Option<(String, String, String, String)>, AppError> {
    let c = s.store.conn.lock().await;
    use crate::store::client_web_sessions::WORKSPACE_ACCESS;
    c.query_row(&format!("SELECT r.id,r.installation_id,t.subdomain,CASE WHEN r.state='starting' THEN 'starting' WHEN {WORKSPACE_ACCESS} THEN 'active' ELSE 'ended' END
        FROM online_client_leases r JOIN online_client_listings l USING(installation_id) LEFT JOIN installation_client_tunnels t ON t.installation_id=r.installation_id
        JOIN public_hosts p ON p.label=r.alias AND p.subject_id=r.id WHERE r.alias=?1 AND r.host_label IS NULL"),params![label],|r|Ok((r.get(0)?,r.get(1)?,r.get::<_,Option<String>>(2)?.unwrap_or_default(),r.get(3)?))).optional().market()
}

#[cfg(test)]
mod inventory_tests {
    use super::*;

    fn share_daily_row(
        conn: &Connection,
        tag: &str,
        installation: &str,
        buyer: &str,
        status: &str,
    ) {
        let offer = format!("offer-{tag}");
        let share = format!("share-{tag}");
        conn.execute(
            "INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
             total_daily_usd,min_daily_usd,rate_milli,trial_enabled,status,created_ms,updated_ms)
             VALUES(?1,?2,?3,'seller','seller@example.test','codex','subscription',100,10,50,1,'active',1,1)",
            params![offer, share, installation],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
             provider_user_id,entitlement_id,status,period_first_day,created_ms,updated_ms)
             VALUES(?1,'paid',?2,?3,?4,?5,?5||'@example.test','seller',?1,?6,21000,1,1)",
            params![format!("daily-{tag}"), offer, share, installation, buyer, status],
        )
        .unwrap();
    }

    fn second_daily_buyer(conn: &Connection, tag: &str, installation: &str, buyer: &str) {
        conn.execute(
            "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
             provider_user_id,entitlement_id,status,period_first_day,created_ms,updated_ms)
             VALUES(?1,'paid',?2,?3,?4,?5,?5||'@example.test','seller',?1,'active',21000,1,1)",
            params![
                format!("daily-second-{tag}"),
                format!("offer-{tag}"),
                format!("share-{tag}"),
                installation,
                buyer
            ],
        )
        .unwrap();
    }

    fn seat_row(conn: &Connection, tag: &str, installation: &str) {
        let listing = format!("seat-listing-{tag}");
        let seat = format!("seat-{tag}");
        conn.execute(
            "INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
             VALUES(?1,?2,?3,'seller','seller@example.test','active','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![listing, format!("seat-share-{tag}"), installation],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO share_market_seats(id,listing_id,position,status,token_period_json,created_at,updated_at)
             VALUES(?1,?2,1,'occupied','[]','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![seat, listing],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,entitlement_id,
             owner_user_id,owner_email,renter_user_id,renter_email,status,token_period_json,offer_revision,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?1,'seller','seller@example.test',?6,?6||'@example.test','occupied','[]',1,
                    '2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![
                format!("seat-sub-{tag}"),
                seat,
                listing,
                format!("seat-share-{tag}"),
                installation,
                format!("seat-buyer-{tag}")
            ],
        )
        .unwrap();
    }

    fn supply_state(conn: &Connection, installation: &str) -> (String, bool) {
        conn.query_row(
            "SELECT availability,supply_status='idle' FROM online_client_supply WHERE installation_id=?1",
            params![installation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    }

    #[test]
    fn public_listing_label_hides_the_subdomain_of_alias_leased_clients() {
        assert_eq!(
            public_label("8F3A21C0-1111-4222-8333-444455556666"),
            "client-8f3a21c0"
        );
    }

    #[test]
    fn only_clients_reporting_the_capability_lease_their_own_subdomain() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        conn.execute(
            "INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,enabled,created_at,updated_at,last_seen_at)
             VALUES('physical','seller@example.test','figode',1,'2026-12-01T00:00:00Z','2026-12-01T00:00:00Z','2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
        // An older Client cannot serve a grant naming its own subdomain.
        assert_eq!(lease_host_label(&conn, "physical").unwrap(), None);
        conn.execute(
            "UPDATE online_client_listings SET check_json=json_set(check_json,'$.physicalHostLease',json('true'))
              WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        assert_eq!(
            lease_host_label(&conn, "physical").unwrap().as_deref(),
            Some("figode")
        );
        // A listed Client's route is locked; only an unlisted one can turn its tunnel off.
        conn.execute(
            "UPDATE online_client_listings SET state='unlisted' WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE installation_client_tunnels SET enabled=0 WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        assert_eq!(lease_host_label(&conn, "physical").unwrap(), None);
    }

    #[test]
    fn public_addresses_only_expose_networks() {
        let visible = |ip: &str, reveal| crate::store::visible_host_ip(Some(ip.to_owned()), reveal);
        for (address, network) in [
            ("203.0.113.42", "203.0.113.xx"),
            ("::ffff:203.0.113.42", "203.0.113.xx"),
            ("2001:db8::1", "2001:db8::/64"),
            ("2001:db8:0:0:0:0:0:1", "2001:db8::/64"),
            ("2001::ab:cd:ef", "2001::/64"),
        ] {
            assert_eq!(visible(address, false).as_deref(), Some(network));
            assert_eq!(visible(address, true).as_deref(), Some(address));
        }
        assert!(visible("invalid address", false).is_none());
    }

    #[test]
    fn supply_distinguishes_recent_tunnel_and_maintenance_evidence_from_stale_probes() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        for (error, age, healthy, expected) in [
            (None, 0, true, "available"),
            (Some("tunnel_offline"), 0, false, "offline"),
            (Some("upgrading"), 0, false, "upgrading"),
            (Some("switching"), 0, false, "switching"),
            (Some("control_unavailable"), 0, false, "unavailable"),
            (Some("tunnel_offline"), 601, false, "unavailable"),
            (Some("upgrading"), 601, false, "unavailable"),
            (Some("switching"), 601, false, "unavailable"),
            (None, 601, true, "unavailable"),
        ] {
            conn.execute(
                "UPDATE online_client_listings SET probe_error=?1, observed_at=unixepoch()-?2, healthy=?3 WHERE installation_id='physical'",
                params![error, age, healthy],
            ).unwrap();
            let (availability, idle): (String, bool) = conn.query_row(
                "SELECT availability, supply_status='idle' FROM online_client_supply WHERE installation_id='physical'", [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).unwrap();
            assert_eq!(availability, expected);
            assert_eq!(idle, expected == "available");
        }
    }

    #[test]
    fn supply_places_share_use_directly_before_available() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        share_daily_row(&conn, "view", "physical", "buyer-view", "active");
        assert_eq!(
            supply_state(&conn, "physical"),
            ("share_in_use".into(), false)
        );

        crate::test_support::online_lease(
            &conn,
            "lease-view",
            "physical",
            "seller",
            "client-renter",
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(supply_state(&conn, "physical").0, "occupied");
        conn.execute(
            "UPDATE online_client_leases SET state='released',released_at=unixepoch()",
            [],
        )
        .unwrap();
        assert_eq!(supply_state(&conn, "physical").0, "share_in_use");

        conn.execute(
            "UPDATE online_client_listings SET paused_at=1 WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        assert_eq!(supply_state(&conn, "physical").0, "paused");
        conn.execute(
            "UPDATE online_client_listings SET paused_at=NULL WHERE installation_id='physical'",
            [],
        )
        .unwrap();

        for (probe_error, expected) in [
            ("tunnel_offline", "offline"),
            ("upgrading", "upgrading"),
            ("switching", "switching"),
        ] {
            conn.execute(
                "UPDATE online_client_listings SET probe_error=?1 WHERE installation_id='physical'",
                params![probe_error],
            )
            .unwrap();
            assert_eq!(supply_state(&conn, "physical").0, expected);
        }
        conn.execute(
            "UPDATE online_client_listings SET probe_error=NULL WHERE installation_id='physical'",
            [],
        )
        .unwrap();

        conn.execute(
            "UPDATE installations SET market_lease_v1=0 WHERE id='physical'",
            [],
        )
        .unwrap();
        assert_eq!(supply_state(&conn, "physical").0, "upgrade_required");
        conn.execute(
            "UPDATE installations SET market_lease_v1=1 WHERE id='physical'",
            [],
        )
        .unwrap();

        conn.execute(
            "UPDATE online_client_listings SET healthy=0,observed_at=unixepoch()-601 WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        assert_eq!(supply_state(&conn, "physical").0, "unavailable");
        conn.execute(
            "UPDATE online_client_listings SET healthy=1,observed_at=unixepoch() WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        assert_eq!(supply_state(&conn, "physical").0, "share_in_use");

        conn.execute("UPDATE share_daily_subscriptions SET status='ended'", [])
            .unwrap();
        assert_eq!(supply_state(&conn, "physical"), ("available".into(), true));
    }

    #[test]
    fn readiness_uses_daily_buyers_and_keeps_the_old_seat_rules() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        let ready = || readiness(&conn, "physical", "seller@example.test").unwrap();
        assert!(ready().share_clear);

        share_daily_row(&conn, "readiness", "physical", "buyer-readiness", "active");
        assert!(!ready().share_clear);
        conn.execute("UPDATE share_daily_subscriptions SET status='ended'", [])
            .unwrap();
        assert!(ready().share_clear);

        // Seats can only go on sale while the Client itself is not listed.
        conn.execute("UPDATE online_client_listings SET state='unlisted'", [])
            .unwrap();
        seat_row(&conn, "active", "physical");
        assert!(!ready().share_clear);
        conn.execute(
            "UPDATE share_market_subscriptions SET released_at='2026-01-02T00:00:00Z'",
            [],
        )
        .unwrap();
        assert!(
            !ready().share_clear,
            "an active seat listing still blocks publication"
        );
        conn.execute("UPDATE share_market_listings SET status='closed'", [])
            .unwrap();
        assert!(ready().share_clear);

        seat_row(&conn, "rented", "physical");
        conn.execute(
            "UPDATE share_market_listings SET status='closed' WHERE id='seat-listing-rented'",
            [],
        )
        .unwrap();
        assert!(
            !ready().share_clear,
            "an unreleased seat rental still blocks publication"
        );
        conn.execute(
            "UPDATE share_market_subscriptions SET released_at='2026-01-02T00:00:00Z' WHERE id='seat-sub-rented'",
            [],
        )
        .unwrap();
        assert!(ready().share_clear);
    }

    #[test]
    fn offline_unlisting_preserves_share_buyers_until_their_subscription_ends() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        share_daily_row(&conn, "active", "physical", "buyer", "active");
        let tx = conn.transaction().unwrap();
        lifecycle::request_unlist(&tx, "physical", stamp()).unwrap();
        let retained = || {
            tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM client_runtime_gc_protection WHERE installation_id='physical')",
            [], |r| r.get::<_, bool>(0),
        ).unwrap()
        };
        assert!(retained());
        tx.execute("UPDATE share_daily_subscriptions SET status='ended'", [])
            .unwrap();
        assert!(!retained());
    }

    #[test]
    fn share_use_stays_owner_only_and_never_carries_buyer_emails() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        conn.execute(
            "INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,enabled,created_at,updated_at)
             VALUES('physical','seller@example.test','physical-label',1,'2026-01-01','2026-01-01')",
            [],
        )
        .unwrap();
        share_daily_row(&conn, "inventory", "physical", "buyer-one", "active");
        second_daily_buyer(&conn, "inventory", "physical", "buyer-two");
        let rows = seller_items(
            &conn,
            &SellerInventoryScope {
                seller_id: "seller",
                ..Default::default()
            },
            -1,
            0,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, "share_in_use");
        let use_json = rows[0].share_use.clone().unwrap();
        assert_eq!(use_json["buyers"], 2);
        assert_eq!(use_json["shares"][0]["buyers"], 2);
        assert_eq!(use_json["shares"][0]["endsMs"], 1_816_992_000_000_i64);
        assert_eq!(use_json["shares"][0]["renewable"], true);
        assert!(!use_json.to_string().contains("buyer-one@example.test"));
        assert!(!use_json.to_string().contains("buyer-two@example.test"));
        conn.execute("UPDATE share_daily_subscriptions SET next_daily_usd=0", [])
            .unwrap();
        let cancelled = crate::share_daily::views::client_share_use(&conn, "physical").unwrap();
        assert_eq!(cancelled.unwrap()["shares"][0]["renewable"], false);

        assert!(readiness(&conn, "physical", "other@example.test").is_err());
        assert!(
            seller_items(
                &conn,
                &SellerInventoryScope {
                    seller_id: "other",
                    ..Default::default()
                },
                -1,
                0,
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn rental_pause_fences_client_quotes_and_commit_but_not_replays() {
        for paid in [false, true] {
            let c = crate::test_support::database().unwrap();
            if paid {
                paid_client_fixture(&c, "physical", "seller");
            } else {
                crate::test_support::online_listing(
                    &c,
                    "physical",
                    "seller",
                    "seller@example.test",
                );
            }
            let buyer = crate::market_finance_auth::test_session(&c, "buyer");
            crate::market_wallet::credit_verified_topup_tx(
                &c,
                "buyer",
                "topup",
                1000,
                "proof",
                &Utc::now().to_rfc3339(),
            )
            .unwrap();
            let tx = c.transaction().unwrap();
            let quote = || {
                create_quote(
                    &tx,
                    "physical",
                    &buyer,
                    &Quote {
                        revision: 1,
                        auto_renew: false,
                    },
                )
            };
            let q = quote().unwrap();
            let commit = || commit_quote(&tx, q["id"].as_str().unwrap(), &buyer, false);
            let pause = |on: bool| {
                tx.execute(
                    "UPDATE market_finance_control SET new_orders_paused=?1",
                    params![on],
                )
                .unwrap()
            };
            let balance = || {
                crate::market_wallet::wallet_snapshot_tx(&tx, "buyer")
                    .unwrap()
                    .available_units
            };
            let before = balance();
            pause(true);
            for error in [quote().unwrap_err(), commit().unwrap_err()] {
                assert!(matches!(
                    error,
                    AppError::Coded {
                        status: StatusCode::CONFLICT,
                        code: "MARKET_RENTALS_PAUSED",
                        ..
                    }
                ));
            }
            assert_eq!(balance(), before);
            pause(false);
            let receipt = commit().unwrap();
            let after = balance();
            pause(true);
            assert_eq!(commit().unwrap(), receipt);
            assert_eq!(balance(), after);
        }
    }

    #[test]
    fn a_quote_taken_before_a_share_sale_cannot_commit_afterwards() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        let buyer = crate::market_finance_auth::test_session(&conn, "buyer-race");
        let quote_id = {
            let tx = conn.transaction().unwrap();
            let quote = create_quote(
                &tx,
                "physical",
                &buyer,
                &Quote {
                    revision: 1,
                    auto_renew: false,
                },
            )
            .unwrap();
            tx.commit().unwrap();
            quote["id"].as_str().unwrap().to_owned()
        };
        share_daily_row(&conn, "race", "physical", "share-buyer", "active");
        let tx = conn.transaction().unwrap();
        let error = commit_quote(&tx, &quote_id, &buyer, false).unwrap_err();
        assert!(
            matches!(error, AppError::Conflict(ref message) if message.contains("availability or offer changed")),
            "{error:?}"
        );
    }

    #[test]
    fn legacy_hours_count_distinct_successful_buckets_per_visible_listing() {
        let conn = crate::test_support::database().unwrap();
        for id in ["public", "private"] {
            crate::test_support::online_listing(&conn, id, "seller", "seller@example.test");
        }
        conn.execute(
            "UPDATE online_client_listings SET state='unlocking' WHERE installation_id='private'",
            [],
        )
        .unwrap();
        let current_hour = stamp() / 3600;
        for (installation, lease, hour_offset, count) in [
            ("public", "", -2, 10),
            ("public", "", -3, 9),
            ("public", "earlier-lease", -3, 9),
            ("public", "", -26, 12),
            ("public", "", 2, 12),
            ("private", "", -2, 10),
        ] {
            for offset in 0..count {
                let bucket = (current_hour + hour_offset) * 12 + offset;
                conn.execute(
                    "INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id)
                     VALUES(?1,?2,?3,?4,1,'seller')",
                    params![installation, lease, bucket, bucket * 300],
                ).unwrap();
            }
        }
        assert_eq!(
            legacy_available_hours(&conn, None).unwrap(),
            HashMap::from([("public".into(), 1)])
        );
        assert_eq!(
            legacy_available_hours(&conn, Some("seller")).unwrap(),
            HashMap::from([("public".into(), 1), ("private".into(), 1)])
        );
    }

    #[test]
    fn seller_history_keeps_the_frozen_price_and_tenant_after_relisting() {
        let conn = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&conn, "physical", "seller", "seller@example.test");
        conn.execute("INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,enabled,created_at,updated_at)
            VALUES('physical','seller@example.test','physical-label',1,'2026-01-01','2026-01-01')",[]).unwrap();
        crate::test_support::online_lease(
            &conn,
            "lease",
            "physical",
            "seller",
            "buyer",
            "2026-01-01T00:00:00Z",
        );
        conn.execute("UPDATE online_client_quotes SET cycle_price_minor=350", [])
            .unwrap();
        let inventory = |seller_id| {
            seller_items(
                &conn,
                &SellerInventoryScope {
                    seller_id,
                    ..Default::default()
                },
                -1,
                0,
            )
            .unwrap()
        };
        let rows = inventory("seller");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].listing_id.as_deref(), Some("physical"));
        assert_eq!(rows[0].tenant_email.as_deref(), Some("buyer@example.test"));
        conn.execute(
            "UPDATE online_client_leases SET state='released',released_at=unixepoch()",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE online_client_listings SET seller_id='next',cycle_price_minor=800",
            [],
        )
        .unwrap();
        let old = inventory("seller");
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].state, "released");
        assert_eq!(old[0].cycle_price_minor, 350);
        assert!(old[0].listing_id.is_none());
        let new = inventory("next");
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].id, "physical");
        assert_eq!(new[0].cycle_price_minor, 800);
        assert!(new[0].tenant_email.is_none());
        assert!(inventory("buyer").is_empty());
        let current = SellerInventoryScope {
            seller_id: "seller",
            view: Some("current"),
            ..Default::default()
        };
        assert!(seller_items(&conn, &current, -1, 0).unwrap().is_empty());
        let history = SellerInventoryScope {
            seller_id: "seller",
            view: Some("history"),
            search: "buyer@",
            ..Default::default()
        };
        assert_eq!(seller_items(&conn, &history, 5, 0).unwrap()[0].id, "lease");
        assert!(seller_items(&conn, &history, 5, 5).unwrap().is_empty());
    }

    const TERM_START: &str = "2026-01-01T00:00:00Z";
    const PERIOD_END: &str = "2026-02-01T00:00:00Z";

    /// One rental per kind, each on its own listing. Returns (lease, expected term).
    fn lease_term_fixtures(conn: &Connection) -> Vec<(&'static str, LeaseTerm)> {
        let at = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        let period_end = at(&format!("SELECT unixepoch('{PERIOD_END}')"));
        let cutoff = at(&format!("SELECT unixepoch('{TERM_START}')+3600"));
        crate::market_wallet::credit_verified_topup_tx(
            conn, "buyer", "fund", 1000, "receipt", TERM_START,
        )
        .unwrap();
        // (lease, price, free_days, contract status, renewal, trial seconds, paid period)
        let kinds: [(&str, i64, Option<i64>, Option<&str>, &str, i64, bool); 9] = [
            ("open", 0, None, None, "manual", 0, false),
            ("fixed", 0, Some(7), None, "manual", 0, false),
            (
                "trial",
                500,
                None,
                Some("trialing"),
                "automatic",
                3600,
                false,
            ),
            (
                "pending",
                500,
                None,
                Some("pending_activation"),
                "automatic",
                0,
                false,
            ),
            ("auto", 500, None, Some("active"), "automatic", 0, true),
            ("manual", 500, None, Some("active"), "manual", 0, true),
            ("ending", 500, None, Some("ending"), "automatic", 0, true),
            ("reclaim", 500, None, Some("active"), "automatic", 0, true),
            (
                "suspended",
                500,
                None,
                Some("suspended"),
                "automatic",
                0,
                true,
            ),
        ];
        for (lease, price, free_days, status, renewal, trial, paid) in kinds {
            crate::test_support::online_listing(conn, lease, "seller", "seller@example.test");
            crate::test_support::online_lease(conn, lease, lease, "seller", "buyer", TERM_START);
            conn.execute(
                "UPDATE online_client_quotes SET cycle_price_minor=?2,free_days=?3 WHERE id=?1",
                params![lease, price, free_days],
            )
            .unwrap();
            let Some(status) = status else { continue };
            conn.execute("INSERT INTO market_platform_contracts
                (id,product_kind,product_ref,trial_scope_ref,quote_id,request_fingerprint,buyer_user_id,provider_user_id,
                 offer_revision,billing_model,cycle_price_minor,renewal_policy,status,created_at,updated_at,
                 paid_started_at,trial_seconds_remaining,current_period_sequence)
                VALUES (?1,'client_host',?1,?1,?1,?1,'buyer','seller',1,'calendar_month',?2,?3,?4,?5,?5,?6,?7,?8)",
                params![lease, price, renewal, status, TERM_START, if paid { Some(TERM_START) } else { None },
                    trial, i64::from(paid)]).unwrap();
            if paid {
                let debit = crate::market_wallet::debit_available_tx(
                    conn,
                    "buyer",
                    100,
                    "unfulfilled",
                    lease,
                    "platform_period",
                    lease,
                    "debit",
                    TERM_START,
                )
                .unwrap();
                conn.execute("INSERT INTO market_platform_periods
                    (id,contract_id,sequence,period_start,period_end,settled_through_at,amount_units,debit_journal_id,
                     debited_at,status,created_at,updated_at)
                    VALUES (?1,?1,1,?2,?3,?2,100,?4,?2,'open',?2,?2)",
                    params![lease, TERM_START, PERIOD_END, debit.id]).unwrap();
            }
        }
        conn.execute(
            "UPDATE online_client_leases SET state='ending',cutoff_at=?1 WHERE id='ending'",
            params![cutoff],
        )
        .unwrap();
        conn.execute(
            "UPDATE online_client_leases SET reclaim_requested_at=?1,reclaim_effective_at=?2,
             reclaim_mode='notice',reclaim_reason='need_machine' WHERE id='reclaim'",
            params![cutoff, period_end],
        )
        .unwrap();
        conn.execute(
            "UPDATE market_platform_contracts SET suspended_at=?1 WHERE id='suspended'",
            params![PERIOD_END],
        )
        .unwrap();
        let grant = |lease: &str| -> i64 {
            conn.query_row(
                "SELECT grant_until FROM online_client_leases WHERE id=?1",
                params![lease],
                |r| r.get(0),
            )
            .unwrap()
        };
        let paid = |next_charge_at| LeaseTerm {
            paid_through: Some(period_end),
            next_charge_at,
            ..Default::default()
        };
        vec![
            ("open", LeaseTerm::default()),
            (
                "fixed",
                LeaseTerm {
                    term_ends_at: Some(grant("fixed")),
                    ..Default::default()
                },
            ),
            (
                "trial",
                LeaseTerm {
                    trial_seconds_remaining: Some(3600),
                    ..Default::default()
                },
            ),
            ("pending", LeaseTerm::default()),
            ("auto", paid(Some(period_end))),
            ("manual", paid(None)),
            (
                "ending",
                LeaseTerm {
                    ended_at: Some(cutoff),
                    ..paid(None)
                },
            ),
            ("reclaim", paid(None)),
            (
                "suspended",
                LeaseTerm {
                    suspension_ends_at: Some(period_end + 86400),
                    ..paid(None)
                },
            ),
        ]
    }

    #[test]
    fn seller_rentals_show_business_dates_never_the_access_window() {
        let conn = crate::test_support::database().unwrap();
        let expected = lease_term_fixtures(&conn);
        let rows = seller_items(
            &conn,
            &SellerInventoryScope {
                seller_id: "seller",
                ..Default::default()
            },
            -1,
            0,
        )
        .unwrap();
        assert_eq!(rows.len(), expected.len());
        for (lease, term) in expected {
            let row = rows.iter().find(|row| row.id == lease).unwrap();
            assert_eq!(row.term, term, "{lease}");
        }
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert!(json.get("expiresAt").is_none());
        assert!(json.get("nextChargeAt").is_some());
    }

    #[test]
    fn rental_history_omits_internal_samples_before_limiting_events() {
        let c = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&c, "host", "seller", "seller@example.test");
        crate::test_support::online_lease(
            &c,
            "lease",
            "host",
            "seller",
            "buyer",
            "2026-01-01T00:00:00Z",
        );
        c.execute("INSERT INTO online_client_events(lease_id,event_key,kind,recorded_at)
                   VALUES('lease','visible','assistance',10),('lease','probe_skipped:1','probe_skipped',300),
                         ('lease','entry_down:2','entry_down',600)", []).unwrap();
        let config = crate::store::tests::test_config("client-internal-events");
        let query = LeaseListQuery {
            current: false,
            focus: None,
            lease_id: None,
        };
        let rows = buyer_leases(&c, &config, "buyer", &query).unwrap();
        assert_eq!(
            rows[0]["events"],
            json!([{"kind":"assistance","at":10,"count":1}])
        );
    }

    #[test]
    fn tenant_rentals_charge_next_only_while_an_active_rental_renews() {
        let conn = crate::test_support::database().unwrap();
        let expected = lease_term_fixtures(&conn);
        let config = crate::store::tests::test_config("client-lease-terms");
        let query = LeaseListQuery {
            current: false,
            focus: None,
            lease_id: None,
        };
        let rows = buyer_leases(&conn, &config, "buyer", &query).unwrap();
        assert_eq!(rows.len(), expected.len());
        for (lease, term) in expected {
            let row = rows.iter().find(|row| row["leaseId"] == lease).unwrap();
            assert_eq!(row["canOpen"], false, "no public host in fixture");
            assert_eq!(row["shareIds"], json!([]));
            assert_eq!(row["paidThrough"], json!(term.paid_through), "{lease}");
            assert_eq!(row["nextChargeAt"], json!(term.next_charge_at), "{lease}");
            assert_eq!(row["termEndsAt"], json!(term.term_ends_at), "{lease}");
            assert_eq!(
                row["suspensionEndsAt"],
                json!(term.suspension_ends_at),
                "{lease}"
            );
            assert_eq!(row["endedAt"], json!(term.ended_at), "{lease}");
            assert_eq!(
                row["trialSecondsRemaining"],
                json!(term.trial_seconds_remaining),
                "{lease}"
            );
            for retired in ["expiresAt", "periodEnd", "openEnded"] {
                assert!(row.get(retired).is_none(), "{lease} {retired}");
            }
        }
    }

    #[test]
    fn only_the_buyer_can_read_contacts_until_two_weeks_after_cutoff() {
        let c = crate::test_support::database().unwrap();
        lease_term_fixtures(&c);
        crate::market_finance_auth::test_session(&c, "seller");
        crate::test_support::online_listing(&c, "own", "buyer", "buyer@example.test");
        crate::test_support::online_lease(&c, "self", "own", "buyer", "buyer", TERM_START);
        let config = crate::store::tests::test_config("client-contact-window");
        let read = |user: &str, id: Option<&str>| {
            let query = LeaseListQuery {
                current: id.is_some(),
                focus: id.map(str::to_owned),
                lease_id: id.map(str::to_owned),
            };
            buyer_leases(&c, &config, user, &query).unwrap()
        };
        assert_eq!(read("buyer", Some("auto"))[0]["sellerContacts"], json!([]));
        crate::market_provider_contacts::seed_contacts(&c, "seller");
        let set_cutoff = |days: i64| {
            c.execute(
                "UPDATE online_client_leases SET state='released',cutoff_at=unixepoch()-?1*86400,
                 released_at=unixepoch() WHERE id='ending'",
                params![days],
            )
            .unwrap();
        };
        set_cutoff(13);
        let leases = read("buyer", None);
        for id in ["auto", "trial", "pending", "manual", "ending"] {
            let row = leases.iter().find(|v| v["leaseId"] == id).unwrap();
            assert_eq!(row["sellerContacts"][0]["handle"], "private_fixture");
        }
        assert!(
            read("buyer", Some("self"))[0]
                .get("sellerContacts")
                .is_none()
        );
        for user in ["seller", "other"] {
            assert!(read(user, Some("auto")).is_empty());
        }
        set_cutoff(15);
        assert!(
            read("buyer", Some("ending"))[0]
                .get("sellerContacts")
                .is_none()
        );
        let inventory = seller_items(
            &c,
            &SellerInventoryScope {
                seller_id: "seller",
                ..Default::default()
            },
            -1,
            0,
        )
        .unwrap();
        assert!(!inventory.is_empty());
        assert!(!json!(inventory).to_string().contains("private_fixture"));
        c.execute(
            "UPDATE market_provider_contacts SET contacts_json='[{}]'",
            [],
        )
        .unwrap();
        assert_eq!(read("buyer", Some("trial"))[0]["sellerContacts"], json!([]));
    }

    #[tokio::test]
    async fn client_catalog_never_includes_seller_contacts() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        let state = proxy_test_state(&proxy_test_config("client-contacts"), Default::default());
        {
            let c = state.store.conn.lock().await;
            paid_client_fixture(&c, "machine", "seller");
            crate::market_provider_contacts::seed_contacts(&c, "seller");
        }
        let public = public_listings_value(&state).await.unwrap();
        assert_eq!(public["listings"][0]["installationId"], "machine");
        assert!(public["listings"][0].get("sellerContacts").is_none());
        assert!(!public.to_string().contains("private_fixture"));
        assert_eq!(public["rentalsPaused"], false);
        state
            .store
            .conn
            .lock()
            .await
            .execute("UPDATE market_finance_control SET new_orders_paused=1", [])
            .unwrap();
        let paused = public_listings_value(&state).await.unwrap();
        assert_eq!(paused["rentalsPaused"], true);
        assert_eq!(paused["listings"][0]["installationId"], "machine");
    }

    #[test]
    fn ended_at_is_when_service_stopped_not_when_the_lease_was_released() {
        let conn = crate::test_support::database().unwrap();
        let expected = lease_term_fixtures(&conn);
        let cutoff = expected
            .iter()
            .find(|(lease, _)| *lease == "ending")
            .and_then(|(_, term)| term.ended_at)
            .unwrap();
        conn.execute(
            "UPDATE online_client_leases SET state='released',released_at=?1 WHERE id='ending'",
            params![cutoff + 7200],
        )
        .unwrap();
        let seller = seller_items(
            &conn,
            &SellerInventoryScope {
                seller_id: "seller",
                ..Default::default()
            },
            -1,
            0,
        )
        .unwrap();
        let row = seller.iter().find(|row| row.id == "ending").unwrap();
        assert_eq!(row.term.ended_at, Some(cutoff));
        let config = crate::store::tests::test_config("client-lease-ended-at");
        let query = LeaseListQuery {
            current: false,
            focus: None,
            lease_id: None,
        };
        let tenant = buyer_leases(&conn, &config, "buyer", &query).unwrap();
        let row = tenant
            .iter()
            .find(|row| row["leaseId"] == "ending")
            .unwrap();
        assert_eq!(row["endedAt"], json!(cutoff));
    }

    pub(super) fn paid_client_fixture(conn: &Connection, installation: &str, seller: &str) {
        let seller_session = crate::market_finance_auth::test_session(conn, seller);
        crate::test_support::online_listing(conn, installation, seller, &seller_session.email);
        conn.execute(
            "INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,created_at,updated_at)
             VALUES(?1,?2,?3,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![installation, seller_session.email, format!("seller-{installation}")],
        )
        .unwrap();
        conn.execute(
            "UPDATE online_client_listings
             SET cycle_price_minor=900, free_days=NULL, trial_hours=0
             WHERE installation_id=?1",
            params![installation],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO market_provider_profiles(id,canonical_email,user_id,display_name,claim_state,status,created_at,updated_at)
             VALUES(?1,?2,?3,'Provider','claimed','active','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![format!("profile-{seller}"), seller_session.email, seller],
        )
        .unwrap();
    }

    fn offer_for(installation: &str, seller: &str) -> ListingOffer {
        ListingOffer {
            id: installation.into(),
            seller: seller.into(),
            availability: "available".into(),
            price: 900,
            free_days: None,
            owner_rental: false,
        }
    }

    fn catalog_action(
        conn: &Connection,
        buyer: &crate::models::AuthSession,
        offer: &ListingOffer,
    ) -> (BuyerAction, Option<&'static str>) {
        buyer_eligibility(
            conn,
            Some(&ListingViewer {
                user_id: buyer.user_id.clone(),
                email: buyer.email.clone(),
            }),
            offer,
            &mut HashMap::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    fn quote_result(
        conn: &Connection,
        installation: &str,
        buyer: &crate::models::AuthSession,
    ) -> Result<Value, AppError> {
        let tx = conn.transaction().unwrap();
        create_quote(
            &tx,
            installation,
            buyer,
            &Quote {
                revision: 1,
                auto_renew: false,
            },
        )
    }

    fn insert_legacy_client_request(
        conn: &Connection,
        installation: &str,
        seller: &str,
        buyer: &str,
    ) {
        conn.execute(
            "INSERT INTO market_access_requests (
                id, supplier_user_id, supplier_email, buyer_user_id, buyer_email,
                product_kind, pricing_kind, target_kind, target_id, target_label,
                pricing_model, cycle_price_minor, billing_interval, currency,
                status, revision, requested_at
             ) VALUES (?1, ?2, ?2||'@example.test', ?3, ?3||'@example.test',
                       'client_host', 'paid', 'client_host', ?4, ?4,
                       'prepaid_calendar_month', 900, 'calendar_month', 'USD',
                       'requested', 1, '2026-01-01T00:00:00Z')",
            params![
                format!("legacy-{seller}-{buyer}"),
                seller,
                buyer,
                installation
            ],
        )
        .unwrap();
    }

    #[test]
    fn client_paid_access_states_agree_between_catalog_and_quote() {
        let conn = crate::test_support::database().unwrap();

        // Default-open: even a stale legacy application cannot block the buyer.
        paid_client_fixture(&conn, "host-open", "seller-open");
        let buyer = crate::market_finance_auth::test_session(&conn, "buyer-open");
        insert_legacy_client_request(&conn, "host-open", "seller-open", &buyer.user_id);
        let offer = offer_for("host-open", "seller-open");
        let (action, reason) = catalog_action(&conn, &buyer, &offer);
        assert!(matches!(action, BuyerAction::Rent));
        assert_eq!(reason, None);
        assert!(quote_result(&conn, "host-open", &buyer).is_ok());

        // Explicit approval-first: apply first; while pending the catalog says so,
        // but neither state can produce a paid quote.
        paid_client_fixture(&conn, "host-approval", "seller-approval");
        let approval_time = "2026-01-01T00:00:00Z";
        conn.execute(
            "INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,revision,created_at,updated_at)
             VALUES('seller-approval','seller-approval@example.test','client_host','paid','whitelist',1,?1,?1)",
            params![approval_time],
        )
        .unwrap();
        let approval_buyer = crate::market_finance_auth::test_session(&conn, "buyer-approval");
        let approval_offer = offer_for("host-approval", "seller-approval");
        let (action, reason) = catalog_action(&conn, &approval_buyer, &approval_offer);
        assert!(matches!(action, BuyerAction::RequestAccess));
        assert_eq!(reason, None);
        assert!(quote_result(&conn, "host-approval", &approval_buyer).is_err());
        insert_legacy_client_request(
            &conn,
            "host-approval",
            "seller-approval",
            &approval_buyer.user_id,
        );
        let (action, reason) = catalog_action(&conn, &approval_buyer, &approval_offer);
        assert!(matches!(action, BuyerAction::RequestAccess));
        assert_eq!(reason, Some("approval_pending"));
        assert!(quote_result(&conn, "host-approval", &approval_buyer).is_err());

        // Explicit deny and revocation: both are hard denial in catalog and quote.
        for (installation, seller, buyer_name, revoke) in [
            ("host-denied", "seller-denied", "buyer-denied", false),
            ("host-revoked", "seller-revoked", "buyer-revoked", true),
        ] {
            paid_client_fixture(&conn, installation, seller);
            conn.execute(
                "INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,revision,created_at,updated_at)
                 VALUES(?1,?1||'@example.test','client_host','paid','whitelist',1,?2,?2)",
                params![seller, approval_time],
            )
            .unwrap();
            let buyer = crate::market_finance_auth::test_session(&conn, buyer_name);
            crate::market_access::set_product_access_decision_tx(
                &conn,
                seller,
                &format!("{seller}@example.test"),
                &buyer.user_id,
                &buyer.email,
                crate::market_access::PRODUCT_CLIENT_HOST,
                crate::market_access::PRICING_PAID,
                if revoke {
                    crate::market_access::DECISION_ALLOW
                } else {
                    crate::market_access::DECISION_DENY
                },
                seller,
                approval_time,
            )
            .unwrap();
            if revoke {
                conn.execute(
                    "UPDATE market_counterparties SET status='revoked',revoked_at=?1
                     WHERE supplier_user_id=?2 AND buyer_user_id=?3",
                    params![approval_time, seller, buyer.user_id],
                )
                .unwrap();
            }
            let offer = offer_for(installation, seller);
            let (action, reason) = catalog_action(&conn, &buyer, &offer);
            assert!(matches!(action, BuyerAction::RequestAccess));
            assert_eq!(reason, Some("access_denied"));
            assert!(quote_result(&conn, installation, &buyer).is_err());
        }
    }
}
