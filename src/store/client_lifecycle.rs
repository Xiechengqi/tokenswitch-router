//! Explicit removal is different from idle GC: retire the installation key and
//! release the current label. A cleanup receipt outlives both the route and ID.
use super::*;
use crate::ServerState;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, header},
    routing::{get, post},
};
use serde_json::{Value, json};

type Reply = Result<Json<Value>, AppError>;
fn db(e: crate::db::Error) -> AppError {
    AppError::Internal(format!("Client lifecycle storage: {e}"))
}
fn conflict(s: &str) -> AppError {
    AppError::Conflict(s.into())
}
fn denied() -> AppError {
    AppError::Forbidden("Client owner required".into())
}
fn missing() -> AppError {
    AppError::NotFound("Client or operation not found".into())
}

pub(super) fn owned_targets(
    c: &Connection,
    viewer: Option<&str>,
) -> Result<HashSet<String>, AppError> {
    let Some(email) = viewer else {
        return Ok(HashSet::new());
    };
    let mut q = c
        .prepare(
            "SELECT installation_id FROM client_identities i WHERE i.lifecycle='active'
           AND owner_email=?1 COLLATE NOCASE AND owner_verified_at IS NOT NULL
           AND client_activated_at IS NOT NULL AND NOT EXISTS(
               SELECT 1 FROM client_owner_claims WHERE installation_id=i.installation_id)",
        )
        .map_err(db)?;
    q.query_map(params![email], |r| r.get(0))
        .and_then(|rows| rows.collect())
        .map_err(db)
}

pub(super) fn busy_targets(c: &Connection) -> Result<HashSet<String>, AppError> {
    let mut q = c
        .prepare("SELECT installation_id FROM client_cleanup_busy")
        .map_err(db)?;
    q.query_map([], |r| r.get(0))
        .and_then(|rows| rows.collect())
        .map_err(db)
}

pub(crate) fn router() -> Router<ServerState> {
    Router::new()
        .route(
            "/v1/installations/:installation_id/lifecycle/preview",
            post(preview),
        )
        .route(
            "/v1/installations/:installation_id/uninstall",
            post(uninstall),
        )
        .route("/v1/installations/:installation_id/delist", post(delist))
        .route("/v1/client-lifecycle/reserved", get(reserved))
        .route("/v1/client-lifecycle/local", post(local))
        .route("/v1/client-lifecycle/operations/:op", get(status))
        .route("/v1/client-lifecycle/operations/:op/receipt", post(receipt))
        .layer(axum::middleware::from_fn(
            crate::client_market_audit::private_response,
        ))
}

pub(crate) async fn router_actor(
    s: &ServerState,
    h: &HeaderMap,
    id: Option<&str>,
) -> Result<String, AppError> {
    if h.get_all(header::ORIGIN).iter().count() > 1
        || h.get_all(header::AUTHORIZATION).iter().count() > 1
        || h.get("sec-fetch-site").is_some_and(|v| v == "cross-site")
        || h.get(header::ORIGIN)
            .is_some_and(|v| v.as_bytes() != s.config.web_origin().as_bytes())
    {
        return Err(denied());
    }
    let actor = crate::api::resolve_router_session(s, h)
        .await?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))?;
    if actor.session_id == "dev-auth-bypass-session"
        || actor.auth_source_kind == "client_installation"
            && Some(actor.auth_source_id.as_str()) != id
    {
        return Err(denied());
    }
    Ok(actor.email)
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Shutdown,
    Uninstall,
    Delist,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Input {
    action: Action,
    online: Option<bool>,
    cleanup_local: Option<bool>,
    #[serde(default)]
    confirmation: String,
    #[serde(default)]
    revision: i64,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    operation_id: String,
    #[serde(default)]
    release: bool,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    label: String,
    revision: i64,
    share_count: i64,
    user_count: i64,
    online: bool,
    forced: bool,
    listed: bool,
    #[serde(skip)]
    key: String,
}
fn target(
    c: &Connection,
    id: &str,
    email: &str,
    admin: bool,
    action: Action,
    online: bool,
) -> Result<Target, AppError> {
    let (key, owner, label, revision) = c.query_row(
        "SELECT i.public_key,
                CASE WHEN i.owner_verified_at IS NOT NULL AND i.client_activated_at IS NOT NULL
                     AND NOT EXISTS(SELECT 1 FROM client_owner_claims WHERE installation_id=i.installation_id)
                     THEN i.owner_email END,
                coalesce(p.label,t.subdomain,i.installation_id),coalesce(p.revision,0)
         FROM client_identities i
         LEFT JOIN public_hosts p ON p.kind='client' AND p.subject_id=i.installation_id AND p.lifecycle!='tombstoned'
         LEFT JOIN installation_client_tunnels t ON t.installation_id=i.installation_id
         WHERE i.installation_id=?1 AND i.lifecycle='active'",
        params![id],
        |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?, r.get(2)?, r.get(3)?)),
    ).optional().map_err(db)?.ok_or_else(missing)?;
    let forced = !owner
        .as_deref()
        .is_some_and(|o| o.eq_ignore_ascii_case(email));
    if forced && (!admin || action != Action::Delist) {
        return Err(denied());
    }
    if !online && action != Action::Delist {
        return Err(conflict("Client is offline"));
    }
    let (share_count, user_count, listed) = c.query_row(
        "SELECT (SELECT count(*) FROM shares WHERE installation_id=?1),
                (SELECT count(DISTINCT g.key) FROM shares s,json_each(coalesce(s.user_grants_json,'{}')) g
                 WHERE s.installation_id=?1),
                EXISTS(SELECT 1 FROM share_market_listings WHERE installation_id=?1 AND status='active')
                OR EXISTS(SELECT 1 FROM online_client_listings WHERE installation_id=?1 AND state!='unlisted')",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).map_err(db)?;
    Ok(Target {
        key,
        label,
        revision,
        online,
        forced,
        listed,
        share_count,
        user_count,
    })
}
fn obligations(c: &Connection, id: &str) -> Result<(), AppError> {
    let protected: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM online_client_leases WHERE installation_id=?1 AND released_at IS NULL)
             OR EXISTS(SELECT 1 FROM client_market_terminations WHERE host_id=?1
                       AND (cleanup_confirmed_at IS NULL OR status='finance_pending'))
             OR EXISTS(SELECT 1 FROM share_market_terminations t
                       JOIN share_market_subscriptions s ON s.id=t.subscription_id
                       WHERE s.installation_id=?1 AND t.status!='completed')",
        params![id],
        |r| r.get(0),
    ).map_err(db)?;
    if protected || client_subdomain_change::active_share_tenants(c, id)? > 0 {
        return Err(AppError::coded_conflict(
            "client_rental_active",
            "End Client and Share rentals and complete settlement first",
            Value::Null,
        ));
    }
    let busy: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM client_subdomain_takeovers
                       WHERE (target_installation_id=?1 OR source_installation_id=?1)
                         AND status NOT IN ('completed','failed'))
             OR EXISTS(SELECT 1 FROM installation_upgrade_tasks WHERE installation_id=?1
                       AND status='running' AND julianday(updated_at)>julianday('now','-15 minutes'))
             OR EXISTS(SELECT 1 FROM share_subdomain_intents
                       WHERE installation_id=?1 AND julianday(expires_at)>julianday('now'))",
        params![id],
        |r| r.get(0),
    ).map_err(db)?;
    if busy {
        return Err(conflict("Client change or upgrade in progress"));
    }
    Ok(())
}
fn check_idle(c: &Connection, id: &str, online: bool) -> Result<(), AppError> {
    obligations(c, id)?;
    let open = client_subdomain_change::live_process_operation(c, id, online, Utc::now())?;
    if open.is_some_and(|op| online || op != "shutdown") {
        return Err(conflict("Client operation in progress"));
    }
    Ok(())
}
pub(super) fn check_shutdown(c: &Connection, id: &str, email: &str) -> Result<(), AppError> {
    ready(c, id, email, false, Action::Shutdown, true).map(|_| ())
}
fn unlist(c: &Connection, id: &str) -> Result<(), AppError> {
    let now = Utc::now();
    crate::online_client_market::lifecycle::request_unlist(c, id, now.timestamp())?;
    let mut stmt = c.prepare(
        "SELECT DISTINCT share_id FROM share_market_listings WHERE installation_id=?1 AND status='active'",
    ).map_err(db)?;
    let shares = collect_rows(
        stmt.query_map(params![id], |r| r.get::<_, String>(0))
            .map_err(db)?,
    )?;
    for share in shares {
        crate::share_market::retire_deleted_share_market_tx(
            c,
            &share,
            "client_retired",
            &now.to_rfc3339(),
        )?;
    }
    crate::share_daily::retire_installation_tx(c, id, "client_retired", now.timestamp_millis())?;
    Ok(())
}

struct Removed {
    shares: Vec<String>,
    labels: Vec<String>,
}

/// Retire only rows belonging to this installation. Historical accounting stays intact.
fn retire(c: &Connection, id: &str, op: &str, t: &Target) -> Result<Removed, AppError> {
    obligations(c, id)?;
    let now = Utc::now();
    let mut stmt = c.prepare(
        "SELECT share_id FROM shares WHERE installation_id=?1
         UNION SELECT subject_id FROM public_hosts p WHERE kind='share' AND installation_id=?1
           AND NOT EXISTS(SELECT 1 FROM shares WHERE share_id=p.subject_id AND installation_id<>?1)",
    ).map_err(db)?;
    let shares = collect_rows(
        stmt.query_map(params![id], |r| r.get::<_, String>(0))
            .map_err(db)?,
    )?;
    let mut stmt = c
        .prepare(
            "SELECT label FROM public_hosts
         WHERE (kind='client' AND subject_id=?1) OR (kind='share' AND installation_id=?1)",
        )
        .map_err(db)?;
    let labels = collect_rows(
        stmt.query_map(params![id], |r| r.get::<_, String>(0))
            .map_err(db)?,
    )?;
    c.execute(
        "INSERT INTO installation_fences(public_key,installation_id,takeover_id,reason,created_at)
         VALUES(?1,?2,?3,'client_delisted',?4)",
        params![t.key, id, op, now.to_rfc3339()],
    )
    .map_err(db)?;
    quiesce_fenced_installation_notifications_tx(c, id, now)?;
    if t.forced {
        crate::user_notifications::client_event_tx(
            c,
            id,
            "client_delisted_by_router_owner",
            now.timestamp_millis(),
            now,
        )?;
    }
    c.execute(
        "UPDATE user_sessions SET revoked_at=coalesce(revoked_at,?2), rotated_at=NULL
         WHERE auth_source_kind='client_installation' AND auth_source_id=?1",
        params![id, now.to_rfc3339()],
    )
    .map_err(db)?;
    c.execute(
        "DELETE FROM tunnel_route_heads WHERE route_id IN (
             SELECT route_id FROM leases WHERE installation_id=?1
             UNION SELECT route_id FROM public_hosts WHERE installation_id=?1
         )",
        params![id],
    )
    .map_err(db)?;
    c.execute(
        "INSERT OR IGNORE INTO client_lifecycle_files(installation_id,storage_key)
        SELECT installation_id,result_storage_key FROM image_generation_request_logs
        WHERE installation_id=?1 AND result_storage_key IS NOT NULL AND result_storage_key!=''",
        params![id],
    )
    .map_err(db)?;
    c.execute(
        "INSERT OR IGNORE INTO client_lifecycle_files(installation_id,storage_key) VALUES(?1,'')",
        params![id],
    )
    .map_err(db)?;
    for share in &shares {
        for table in [
            "share_health_checks",
            "share_model_health_checks",
            "share_presence_state",
            "share_request_error_snapshots",
        ] {
            c.execute(
                &format!("DELETE FROM {table} WHERE share_id=?1"),
                params![share],
            )
            .map_err(db)?;
        }
    }
    purge_installation_data_tx(c, id)?;
    client_chat::delete_archived_rooms_tx(c, now, Some(id))?;
    c.execute(
        "DELETE FROM client_chat_system_outbox WHERE installation_id=?1
           AND NOT EXISTS(SELECT 1 FROM chat_rooms WHERE installation_id=?1)",
        params![id],
    )
    .map_err(db)?;
    for table in [
        "installation_health_checks",
        "client_notification_events",
        "share_subdomain_intents",
        "share_free_access_intents",
        "online_client_operations",
        "online_client_probes",
        "client_owner_claims",
        "client_identity_aliases",
        "client_identities",
    ] {
        c.execute(
            &format!("DELETE FROM {table} WHERE installation_id=?1"),
            params![id],
        )
        .map_err(db)?;
    }
    c.execute(
        "UPDATE online_client_listings SET unlist_pending=0,check_json=NULL,egress_ip=NULL,challenge=NULL
         WHERE installation_id=?1 AND state='unlisted'",
        params![id],
    ).map_err(db)?;
    c.execute(
        "UPDATE public_hosts SET lifecycle='tombstoned',revision=revision+1,updated_at=?2
         WHERE ((kind='client' AND subject_id=?1) OR (kind='share' AND installation_id=?1))
           AND lifecycle!='tombstoned'",
        params![id, now.to_rfc3339()],
    )
    .map_err(db)?;
    for label in &labels {
        crate::public_hosts::release_tombstoned_label(c, label, "client_delisted")
            .map_err(map_public_host_error)?;
    }
    c.execute(
        "UPDATE client_lifecycle_operations SET removal='completed',applied_at=unixepoch(),
             updated_at=unixepoch() WHERE id=?1",
        params![op],
    )
    .map_err(db)?;
    Ok(Removed { shares, labels })
}

async fn after_removal(s: &ServerState, id: &str, removed: Removed) {
    s.proxy.retire_installation(id).await;
    for label in &removed.labels {
        s.proxy.remove_route_intent_if_connection(label, "").await;
        s.proxy.clear_health_probe_failure(label).await;
    }
    s.store
        .client_web_sessions
        .lock()
        .await
        .revoke_installation(id);
    s.store.catalogs.retire_installation(id).await;
    s.recent_traffic.remove_shares(&removed.shares).await;
    for share in &removed.shares {
        s.proxy.image_previews.configure(share, "", false);
    }
    s.dashboard_cache.invalidate();
    let root = s.config.data_dir.clone();
    let _ = tokio::task::spawn_blocking(move || {
        crate::debug_capture::remove_shares(&root, &removed.shares)
    })
    .await;
    if let Err(e) = cleanup_files(s, id).await {
        tracing::warn!(%e,"Client file cleanup will retry");
    }
}

// The database commit cannot be rolled back by a failed unlink. Keep a small
// durable work list for startup and transient I/O failures. No caller paths.
async fn cleanup_files(s: &ServerState, id: &str) -> Result<(), AppError> {
    let keys = {
        let c = s.store.conn.lock().await;
        let mut q = c
            .prepare("SELECT storage_key FROM client_lifecycle_files WHERE installation_id=?1")
            .map_err(db)?;
        collect_rows(
            q.query_map(params![id], |r| r.get::<_, String>(0))
                .map_err(db)?,
        )?
    };
    let logs = s.server_logs.clone();
    let config = s.config.clone();
    let target = id.to_owned();
    tokio::task::spawn_blocking(move || {
        for key in keys {
            if key.is_empty() {
                logs.remove_installation(&target)?;
                continue;
            }
            let Some(file) = image_result_path(&config, &key) else {
                continue;
            };
            if let Err(e) = std::fs::remove_file(file)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(AppError::Internal(format!("remove Client image: {e}")));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;
    let c = s.store.conn.lock().await;
    c.execute(
        "DELETE FROM client_lifecycle_files WHERE installation_id=?1",
        params![id],
    )
    .map_err(db)?;
    Ok(())
}

fn current_status(c: &Connection, op: &str) -> Result<Value, AppError> {
    c.query_row(
        "SELECT action,CASE WHEN removal='pending' AND superseded_at IS NOT NULL
                            THEN 'retained' ELSE removal END,
                CASE WHEN cleanup IN ('requested','accepted') AND updated_at<=unixepoch()-300
                     THEN 'unknown' ELSE cleanup END
         FROM client_lifecycle_operations WHERE id=?1",
        params![op],
        |r| {
            Ok(json!({
                "operationId": op,
                "action": r.get::<_, String>(0)?,
                "removal": r.get::<_, String>(1)?,
                "cleanup": r.get::<_, String>(2)?,
            }))
        },
    )
    .optional()
    .map_err(db)?
    .ok_or_else(missing)
}
async fn status(State(s): State<ServerState>, Path(op): Path<String>, h: HeaderMap) -> Reply {
    let (id, owner) = {
        let c = s.store.conn.lock().await;
        c.query_row(
            "SELECT installation_id,actor_email FROM client_lifecycle_operations WHERE id=?1",
            params![op],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(db)?
        .ok_or_else(missing)?
    };
    let actor = router_actor(&s, &h, Some(&id)).await?;
    if !actor.eq_ignore_ascii_case(&owner) {
        return Err(missing());
    }
    let c = s.store.conn.lock().await;
    Ok(Json(current_status(&c, &op)?))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    receipt: String,
    ok: bool,
}

// Once erasure is confirmed the corresponding unlist can no longer be delivered.
// A delayed receipt must not touch the command of a later listing.
fn settle_unlist(c: &Connection, op: &str) -> Result<(), AppError> {
    let outstanding = c
        .query_row(
            "SELECT l.installation_id,l.sequence FROM client_lifecycle_operations o
         JOIN online_client_listings l ON l.installation_id=o.installation_id
          AND l.sequence=o.unlist_sequence
         WHERE o.id=?1 AND o.removal='retained' AND o.cleanup='completed'
           AND l.state='unlisted' AND l.unlist_pending=1",
            params![op],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(db)?;
    let Some((id, sequence)) = outstanding else {
        return Ok(());
    };
    c.execute(
        "DELETE FROM online_client_operations WHERE installation_id=?1 AND sequence=?2
           AND json_extract(request_json,'$.action.operation')='unlist'",
        params![id, sequence],
    )
    .map_err(db)?;
    c.execute(
        "UPDATE online_client_listings SET unlist_pending=0 WHERE installation_id=?1 AND sequence=?2
           AND NOT EXISTS(SELECT 1 FROM online_client_operations WHERE installation_id=?1)",
        params![id, sequence],
    ).map_err(db)?;
    Ok(())
}

fn record_receipt(c: &Connection, op: &str, v: &Receipt) -> Result<Option<String>, AppError> {
    if v.receipt.len() != 64 {
        return Err(missing());
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    let changed = tx
        .execute(
            "UPDATE client_lifecycle_operations
         SET cleanup=?3, accepted_at=coalesce(accepted_at,unixepoch()),
             receipt_hash=CASE WHEN ?3='completed' THEN NULL ELSE receipt_hash END,
             updated_at=unixepoch()
         WHERE id=?1 AND receipt_hash=?2 AND created_at>unixepoch()-86400",
            params![
                op,
                hash_token(&v.receipt),
                if v.ok { "completed" } else { "failed" }
            ],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(missing());
    }
    settle_unlist(&tx, op)?;
    let pending = tx
        .query_row(
            "SELECT installation_id FROM client_lifecycle_operations
         WHERE id=?1 AND applied_at IS NULL AND superseded_at IS NULL",
            params![op],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    tx.commit().map_err(db)?;
    Ok(pending)
}

async fn receipt(
    State(s): State<ServerState>,
    Path(op): Path<String>,
    Json(v): Json<Receipt>,
) -> Reply {
    let pending = {
        let c = s.store.conn.lock().await;
        record_receipt(&c, &op, &v)?
    };
    if let Some(id) = pending {
        // The original dispatcher may still own the action lock. Acknowledge
        // the receipt immediately, and reconcile even if that RPC timed out.
        tokio::spawn(async move {
            reconcile(&s, &id, &op).await;
        });
    }
    Ok(Json(json!({"ok":true})))
}
/// Client Web can still poll once its tunnel and all sessions have disappeared.
pub(crate) async fn poll(s: &ServerState, label: &str, op: &str, proof: &str) -> Reply {
    let c = s.store.conn.lock().await;
    let permitted: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM client_lifecycle_operations
                       WHERE id=?1 AND label=?2 AND poll_hash=?3 AND created_at>unixepoch()-900)",
            params![op, label, hash_token(proof)],
            |r| r.get(0),
        )
        .map_err(db)?;
    if !permitted {
        return Err(missing());
    }
    Ok(Json(current_status(&c, op)?))
}
async fn reserved(State(s): State<ServerState>, h: HeaderMap) -> Reply {
    let email = router_actor(&s, &h, None).await?;
    let admin = s
        .config
        .official_provider_email()
        .is_some_and(|v| v.eq_ignore_ascii_case(&email));
    let c = s.store.conn.lock().await;
    let mut stmt = c.prepare(
        "SELECT i.installation_id,p.label,p.revision FROM client_identities i
         JOIN public_hosts p ON p.subject_id=i.installation_id AND p.kind='client' AND p.lifecycle='disabled'
         WHERE i.lifecycle='active' AND NOT EXISTS(SELECT 1 FROM installations WHERE id=i.installation_id)
           AND (?1 OR (i.owner_email=?2 COLLATE NOCASE AND i.owner_verified_at IS NOT NULL
                       AND i.client_activated_at IS NOT NULL AND NOT EXISTS(
                        SELECT 1 FROM client_owner_claims WHERE installation_id=i.installation_id)))
         ORDER BY p.label",
    ).map_err(db)?;
    let rows = collect_rows(
        stmt.query_map(params![admin, email], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "label": r.get::<_, String>(1)?,
                "revision": r.get::<_, i64>(2)?,
            }))
        })
        .map_err(db)?,
    )?;
    Ok(Json(json!({"items":rows})))
}

// A local browser cannot use the remote Client hostname's session. Accept only
// the current installation's signed request, scoped to its own verified owner.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalRequest {
    protocol_epoch: String,
    installation_id: String,
    timestamp_ms: i64,
    nonce: String,
    signature: String,
    command: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalCommand {
    path: String,
    input: Input,
}
async fn local(State(s): State<ServerState>, Json(v): Json<LocalRequest>) -> Reply {
    if v.protocol_epoch != PROTOCOL_EPOCH || v.command.len() > 4096 {
        return Err(denied());
    }
    let request: LocalCommand = serde_json::from_str(&v.command).map_err(|_| denied())?;
    let email = {
        let c = s.store.conn.lock().await;
        let installation = get_installation(&c, &v.installation_id)?.ok_or_else(missing)?;
        verify_signed_share_request(
            &c,
            &installation.public_key,
            &v.installation_id,
            "client_lifecycle_v1",
            &json!({"command":v.command}),
            v.timestamp_ms,
            &v.nonce,
            &v.signature,
        )?;
        verified_installation_owner_email(&installation)?
    };
    execute(
        &s,
        &v.installation_id,
        &email,
        &request.path,
        request.input,
        false,
    )
    .await
}

async fn preview(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<Input>,
) -> Reply {
    let actor = router_actor(&s, &h, Some(&id)).await?;
    execute(&s, &id, &actor, "preview", input, true).await
}
async fn delist(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<Input>,
) -> Reply {
    let actor = router_actor(&s, &h, Some(&id)).await?;
    execute(&s, &id, &actor, "delist", input, true).await
}
async fn uninstall(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(input): Json<Input>,
) -> Reply {
    let actor = router_actor(&s, &h, Some(&id)).await?;
    execute(&s, &id, &actor, "uninstall", input, true).await
}

async fn control(
    s: &ServerState,
    id: &str,
    email: &str,
    op: &str,
    proof: &str,
    preview: bool,
) -> Result<(), AppError> {
    let reply: Value = crate::online_client_market::process_control(
        s,
        id,
        "/_ctl/process/uninstall",
        json!({
            "requestId": op, "installationId": id, "actorEmail": email,
            "receipt": proof, "preview": preview,
        }),
        30,
    )
    .await?;
    if reply["accepted"] != true || reply["requestId"] != op || reply["preview"] != preview {
        return Err(conflict("Client cleanup was not confirmed"));
    }
    Ok(())
}
fn ready(
    c: &Connection,
    id: &str,
    email: &str,
    admin: bool,
    action: Action,
    online: bool,
) -> Result<Target, AppError> {
    let t = target(c, id, email, admin, action, online)?;
    check_idle(c, id, online)?;
    if action == Action::Shutdown && t.listed {
        return Err(AppError::coded_conflict(
            "client_listed",
            "Stop selling this Client and its Shares before shutdown",
            Value::Null,
        ));
    }
    Ok(t)
}

pub(crate) async fn execute(
    s: &ServerState,
    id: &str,
    email: &str,
    path: &str,
    v: Input,
    router: bool,
) -> Reply {
    let action = match v.action {
        Action::Shutdown => "shutdown",
        Action::Delist => "delist",
        Action::Uninstall => "uninstall",
    };
    if (path != "preview" && path != action)
        || (!router && v.action == Action::Delist)
        || (v.release && v.action != Action::Uninstall)
    {
        return Err(denied());
    }
    if path == "shutdown" {
        {
            let c = s.store.conn.lock().await;
            let t = ready(&c, id, email, false, Action::Shutdown, true)?;
            if v.confirmation != t.label || v.revision != t.revision {
                return Err(conflict("Client identity changed"));
            }
        }
        let reply = crate::api::shutdown_for_owner(s, id.into(), email.into(), None).await?;
        return Ok(Json(json!(reply.0)));
    }
    let _guard = s.client_market_actions.lock(id).await;
    let admin = router
        && s.config
            .official_provider_email()
            .is_some_and(|o| o.eq_ignore_ascii_case(email));
    let online = s
        .proxy
        .active_client_route_for_installation(id)
        .await
        .is_some();
    let op = if path == "preview" {
        Uuid::new_v4().to_string()
    } else {
        Uuid::parse_str(&v.operation_id)
            .map_err(|_| AppError::BadRequest("operationId required".into()))?
            .to_string()
    };
    let removal = v.action == Action::Delist || v.release;
    let t = {
        let c = s.store.conn.lock().await;
        if path != "preview" {
            let prior: bool = c
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM client_lifecycle_operations
                 WHERE id=?1 AND installation_id=?2 AND actor_email=?3 COLLATE NOCASE
                   AND action=?4 AND label=?5 AND revision=?6 AND (removal!='retained')=?7)",
                    params![op, id, email, action, v.confirmation, v.revision, removal],
                    |r| r.get(0),
                )
                .map_err(db)?;
            if prior {
                return Ok(Json(current_status(&c, &op)?));
            }
        }
        ready(&c, id, email, admin, v.action, online)?
    };
    let clean = online && !t.forced && v.action != Action::Shutdown;
    let proof = Alphanumeric.sample_string(&mut rand::thread_rng(), 64);
    if path == "preview" {
        if clean {
            control(s, id, email, &op, &proof, true).await?;
        }
        let mut response = json!(t);
        response["operationId"] = json!(op);
        response["cleanupLocal"] = json!(clean);
        return Ok(Json(response));
    }
    if v.confirmation != t.label
        || v.revision != t.revision
        || v.online != Some(online)
        || v.cleanup_local != Some(clean)
    {
        return Err(conflict(
            "Client identity or status changed. Review the operation again",
        ));
    }
    if (t.forced && v.reason.trim().is_empty()) || v.reason.chars().count() > 200 {
        return Err(AppError::BadRequest(
            "Give a reason of up to 200 characters".into(),
        ));
    }
    let poll = Alphanumeric.sample_string(&mut rand::thread_rng(), 48);
    let removed = {
        let c = s.store.conn.lock().await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db)?;
        let check = ready(&tx, id, email, admin, v.action, online)?;
        if check.key != t.key
            || check.label != t.label
            || check.revision != t.revision
            || check.forced != t.forced
        {
            return Err(conflict("Client identity changed"));
        }
        let cleanup = if clean {
            "requested"
        } else if t.forced {
            "not_requested"
        } else {
            "offline"
        };
        let inserted = tx
            .execute(
                "INSERT INTO client_lifecycle_operations(
                 id,installation_id,action,actor_email,forced,reason,label,revision,key_hash,
                 removal,cleanup,receipt_hash,poll_hash,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,unixepoch(),unixepoch())
             ON CONFLICT(id) DO NOTHING",
                params![
                    op,
                    id,
                    action,
                    email,
                    t.forced,
                    v.reason.trim(),
                    t.label,
                    t.revision,
                    hash_token(&t.key),
                    if removal { "pending" } else { "retained" },
                    cleanup,
                    clean.then(|| hash_token(&proof)),
                    hash_token(&poll),
                ],
            )
            .map_err(db)?;
        if inserted != 1 {
            return Err(conflict("Client operation ID already used"));
        }
        let removed = if !clean {
            unlist(&tx, id)?;
            Some(retire(&tx, id, &op, &t)?)
        } else {
            None
        };
        tx.commit().map_err(db)?;
        removed
    };
    // Finish independently of a tab closing or the tunnel going away.
    let worker = s.clone();
    let id = id.to_owned();
    let email = email.to_owned();
    let operation = op.clone();
    tokio::spawn(async move {
        let _action = _guard;
        if let Some(removed) = removed {
            after_removal(&worker, &id, removed).await;
            return Ok(());
        }
        let result = control(&worker, &id, &email, &operation, &proof, false).await;
        let accepted = {
            let c = worker.store.conn.lock().await;
            record_dispatch(&c, &operation, &result)?
        };
        if accepted {
            finalize(&worker, &operation).await
        } else if matches!(&result, Err(AppError::ServiceUnavailable(_))) {
            // A timeout can mean that only the reply was lost. Return the
            // operation and its poll credential with an explicit unknown state.
            Ok(())
        } else {
            result
        }
    })
    .await
    .map_err(|_| conflict("Check the Client operation status"))??;
    let c = s.store.conn.lock().await;
    let mut out = current_status(&c, &op)?;
    out["poll"] = json!(poll);
    Ok(Json(out))
}

fn record_dispatch(
    c: &Connection,
    op: &str,
    result: &Result<(), AppError>,
) -> Result<bool, AppError> {
    let mark = match result {
        Ok(()) => "accepted",
        Err(AppError::ServiceUnavailable(_)) => "unknown",
        Err(_) => "failed",
    };
    // A receipt can beat the HTTP response, even when the response is lost.
    // Preserve both a confirmed failure and a confirmed successful cleanup.
    c.execute(
        "UPDATE client_lifecycle_operations SET cleanup=?2, updated_at=unixepoch(),
             accepted_at=CASE WHEN ?2='accepted' THEN unixepoch() ELSE NULL END
         WHERE id=?1 AND cleanup='requested' AND accepted_at IS NULL",
        params![op, mark],
    )
    .map_err(db)?;
    c.query_row(
        "SELECT accepted_at IS NOT NULL FROM client_lifecycle_operations WHERE id=?1",
        params![op],
        |r| r.get(0),
    )
    .map_err(db)
}

fn apply_accepted(c: &Connection, op: &str) -> Result<Option<(String, Option<Removed>)>, AppError> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    let row = tx
        .query_row(
            "SELECT installation_id,actor_email,label,revision,key_hash,removal
         FROM client_lifecycle_operations
         WHERE id=?1 AND accepted_at IS NOT NULL AND applied_at IS NULL AND superseded_at IS NULL",
            params![op],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )
        .optional()
        .map_err(db)?;
    let Some((id, email, label, revision, key_hash, removal)) = row else {
        return Ok(None);
    };
    let t = match target(&tx, &id, &email, false, Action::Uninstall, true) {
        Ok(t) if t.label == label && t.revision == revision && hash_token(&t.key) == key_hash => t,
        Ok(_) | Err(AppError::Forbidden(_) | AppError::NotFound(_)) => {
            // After an unconfirmed RPC has timed out the owner can change the
            // binding. Keep the local receipt, never act on the new occupant
            // and never leave it blocked by the recovery queue.
            tx.execute(
                "UPDATE client_lifecycle_operations SET superseded_at=unixepoch() WHERE id=?1",
                params![op],
            )
            .map_err(db)?;
            tx.commit().map_err(db)?;
            return Err(conflict("Client identity changed during cleanup"));
        }
        Err(e) => return Err(e),
    };
    obligations(&tx, &id)?;
    unlist(&tx, &id)?;
    let shares = if removal == "pending" {
        Some(retire(&tx, &id, op, &t)?)
    } else {
        tx.execute(
            "UPDATE client_lifecycle_operations SET applied_at=unixepoch(),
                 unlist_sequence=(SELECT sequence FROM online_client_listings
                                  WHERE installation_id=?2 AND state='unlisted' AND unlist_pending=1)
             WHERE id=?1",
            params![op, id],
        ).map_err(db)?;
        settle_unlist(&tx, op)?;
        None
    };
    tx.commit().map_err(db)?;
    Ok(Some((id, shares)))
}

async fn finalize(s: &ServerState, op: &str) -> Result<(), AppError> {
    let applied = {
        let c = s.store.conn.lock().await;
        apply_accepted(&c, op)?
    };
    if let Some((id, Some(shares))) = applied {
        after_removal(s, &id, shares).await;
    }
    s.dashboard_cache.invalidate();
    Ok(())
}

async fn reconcile(s: &ServerState, id: &str, op: &str) {
    let _guard = s.client_market_actions.lock(id).await;
    if let Err(e) = finalize(s, op).await {
        tracing::warn!(%e, operation=%op, "Client lifecycle reconciliation failed");
    }
}

pub(crate) fn spawn_recovery(s: ServerState) {
    let health = s.metrics.run_health.clone();
    health.spawn_loop("Client lifecycle recovery", async move {
        let mut tick = tokio::time::interval(StdDuration::from_secs(30));
        loop {
            tick.tick().await;
            let files = {
                let c = s.store.conn.lock().await;
                pending_files(&c)
            };
            if let Ok(files) = files {
                for id in files {
                    if let Err(e) = cleanup_files(&s, &id).await {
                        tracing::warn!(%e,"Client file cleanup pending");
                    }
                }
            }
            let jobs = {
                let c = s.store.conn.lock().await;
                recovery_jobs(&c)
            };
            match jobs {
                Ok(jobs) => {
                    for (id, op) in jobs {
                        reconcile(&s, &id, &op).await;
                    }
                }
                Err(e) => tracing::warn!(%e,"Client lifecycle queue unavailable"),
            }
        }
    });
}
fn pending_files(c: &Connection) -> Result<Vec<String>, AppError> {
    let mut q = c
        .prepare("SELECT DISTINCT installation_id FROM client_lifecycle_files LIMIT 64")
        .map_err(db)?;
    collect_rows(q.query_map([], |r| r.get(0)).map_err(db)?)
}
fn recovery_jobs(c: &Connection) -> Result<Vec<(String, String)>, AppError> {
    let mut q = c
        .prepare(
            "SELECT installation_id,id FROM client_lifecycle_operations
         WHERE applied_at IS NULL AND accepted_at IS NOT NULL AND superseded_at IS NULL
         ORDER BY created_at LIMIT 64",
        )
        .map_err(db)?;
    collect_rows(
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Connection {
        let c = crate::test_support::database().unwrap();
        let now = Utc::now().to_rfc3339();
        c.execute(
            "INSERT INTO installations(id,public_key,platform,app_version,owner_email,owner_verified_at,
                client_activated_at,created_at,last_seen_at,control_secret_b64)
             VALUES ('old','old-key','linux','1','owner@example.com',?1,?1,?1,?1,'secret')",
            params![now],
        ).unwrap();
        c.execute(
            "INSERT INTO installation_client_tunnels(installation_id,owner_email,subdomain,enabled,created_at,updated_at)
             VALUES('old','owner@example.com','figode',1,?1,?1)",
            params![now],
        ).unwrap();
        crate::public_hosts::claim(
            &c,
            crate::public_hosts::NewPublicHost {
                label: "figode",
                route_id: "client:old",
                kind: PublicHostKind::Client,
                subject_id: "old",
                installation_id: Some("old"),
                target_lane_id: "old",
            },
        )
        .unwrap();
        c
    }
    fn requested(c: &Connection, id: &str, removal: &str) -> Receipt {
        let t = target(c, id, "owner@example.com", false, Action::Uninstall, true).unwrap();
        let receipt = "p".repeat(64);
        c.execute(
            "INSERT INTO client_lifecycle_operations(
                id,installation_id,action,actor_email,forced,label,revision,key_hash,
                removal,cleanup,receipt_hash,created_at,updated_at)
             VALUES('op',?1,'uninstall','owner@example.com',0,?2,?3,?4,?5,'requested',?6,unixepoch(),unixepoch())",
            params![id, t.label, t.revision, hash_token(&t.key), removal, hash_token(&receipt)],
        ).unwrap();
        Receipt { receipt, ok: true }
    }
    #[test]
    fn receipt_before_ack_cannot_be_downgraded_or_prevent_removal() {
        for success in [false, true] {
            let c = fixture();
            let mut v = requested(&c, "old", "pending");
            v.ok = success;
            assert_eq!(
                record_receipt(&c, "op", &v).unwrap().as_deref(),
                Some("old")
            );
            assert!(record_dispatch(&c, "op", &Ok(())).unwrap());
            assert_eq!(recovery_jobs(&c).unwrap().len(), 1);
            assert!(matches!(
                apply_accepted(&c, "op").unwrap(),
                Some((_, Some(_)))
            ));
            assert!(apply_accepted(&c, "op").unwrap().is_none());
            let status = current_status(&c, "op").unwrap();
            assert_eq!(status["removal"], "completed");
            assert_eq!(
                status["cleanup"],
                if success { "completed" } else { "failed" }
            );
            if !success {
                v.ok = true;
                assert!(record_receipt(&c, "op", &v).unwrap().is_none());
            }
            assert!(record_receipt(&c, "op", &v).is_err());
            assert_eq!(current_status(&c, "op").unwrap()["cleanup"], "completed");
            assert!(recovery_jobs(&c).unwrap().is_empty());
        }
    }
    #[test]
    fn lost_ack_requires_a_matching_receipt_before_releasing_the_host() {
        let c = fixture();
        let v = requested(&c, "old", "pending");
        let timeout = Err(AppError::ServiceUnavailable("timed out".into()));
        assert!(!record_dispatch(&c, "op", &timeout).unwrap());
        assert_eq!(current_status(&c, "op").unwrap()["cleanup"], "unknown");
        let wrong = Receipt {
            receipt: "x".repeat(64),
            ok: true,
        };
        assert!(record_receipt(&c, "op", &wrong).is_err());
        assert!(recovery_jobs(&c).unwrap().is_empty());
        assert!(apply_accepted(&c, "op").unwrap().is_none());
        assert!(remembered(&c).is_some());
        record_receipt(&c, "op", &v).unwrap();
        assert!(record_dispatch(&c, "op", &timeout).unwrap());
        assert!(matches!(
            apply_accepted(&c, "op").unwrap(),
            Some((_, Some(_)))
        ));
        assert!(remembered(&c).is_none());
    }
    #[test]
    fn standalone_uninstall_retires_only_the_confirmed_unlist_operation() {
        for early in [true, false] {
            let c = crate::test_support::database().unwrap();
            crate::test_support::online_listing(&c, "host", "seller", "owner@example.com");
            let v = requested(&c, "host", "retained");
            if early {
                record_receipt(&c, "op", &v).unwrap();
            }
            assert!(record_dispatch(&c, "op", &Ok(())).unwrap());
            assert!(matches!(apply_accepted(&c, "op").unwrap(), Some((_, None))));
            let pending = || {
                c.query_row(
                    "SELECT unlist_pending OR EXISTS(
                    SELECT 1 FROM online_client_operations WHERE installation_id='host')
                 FROM online_client_listings WHERE installation_id='host' AND state='unlisted'",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
            };
            if !early {
                assert!(pending());
                record_receipt(&c, "op", &v).unwrap();
            }
            assert!(!pending());
            assert!(
                client_identities::remembered_identity(&c, "host")
                    .unwrap()
                    .is_some()
            );
            assert_eq!(current_status(&c, "op").unwrap()["removal"], "retained");
        }
    }

    #[test]
    fn cleanup_blocks_new_listings_and_identity_changes() {
        let c = fixture();
        requested(&c, "old", "pending");
        for sql in [
            "UPDATE installations SET owner_email='other@example.com' WHERE id='old'",
            "UPDATE installations SET owner_verified_at=NULL WHERE id='old'",
            "INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,
                sequence,cycle_price_minor,updated_at) VALUES('old','seller','owner@example.com','locking',1,1,0,0)",
            "INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
                VALUES('listing','share','old','seller','owner@example.com','active','now','now')",
        ] {
            let error = c.execute(sql, []).unwrap_err();
            assert!(error.to_string().contains("Client is stopping"), "{error}");
        }
        c.execute(
            "UPDATE installations SET owner_email=owner_email WHERE id='old'",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE client_lifecycle_operations SET revision=revision+1",
            [],
        )
        .unwrap();
        record_dispatch(&c, "op", &Ok(())).unwrap();
        assert!(apply_accepted(&c, "op").is_err());
        assert!(remembered(&c).is_some());
        assert!(recovery_jobs(&c).unwrap().is_empty());
        assert!(busy_targets(&c).unwrap().is_empty());
        assert_eq!(current_status(&c, "op").unwrap()["removal"], "retained");
    }
    #[test]
    fn lifecycle_permission_and_forced_delist_are_distinct() {
        let c = fixture();
        assert!(
            owned_targets(&c, Some("owner@example.com"))
                .unwrap()
                .contains("old")
        );
        assert!(owned_targets(&c, None).unwrap().is_empty());
        assert!(
            owned_targets(&c, Some("visitor@example.com"))
                .unwrap()
                .is_empty()
        );
        for action in [Action::Shutdown, Action::Uninstall] {
            assert!(matches!(
                ready(&c, "old", "root@example.com", true, action, true),
                Err(AppError::Forbidden(_))
            ));
            assert!(ready(&c, "old", "owner@example.com", false, action, true).is_ok());
            assert!(ready(&c, "old", "owner@example.com", false, action, false).is_err());
        }
        assert!(ready(&c, "old", "viewer@example.com", false, Action::Delist, true).is_err());
        assert!(
            ready(&c, "old", "root@example.com", true, Action::Delist, false)
                .unwrap()
                .forced
        );
        c.execute(
            "INSERT INTO client_owner_claims VALUES('old','owner@example.com','pending','now')",
            [],
        )
        .unwrap();
        assert!(check_shutdown(&c, "old", "owner@example.com").is_err());
        assert!(
            owned_targets(&c, Some("owner@example.com"))
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn forced_delist_after_gc_reaches_the_verified_owner_and_cleans_only_this_client() {
        let c = fixture();
        let tx = c.transaction().unwrap();
        for id in ["old", "unrelated"] {
            tx.execute(
                "INSERT INTO chat_rooms(id,installation_id,client_label_snapshot,owner_email_snapshot,
                    status,created_at,updated_at,delete_after)
                 VALUES(?1,?1,?1,'owner@example.com','archived','now','now','2000-01-01')",
                params![id],
            ).unwrap();
        }
        purge_installation_data_tx(&tx, "old").unwrap();
        let t = ready(
            &tx,
            "old",
            "operator@example.com",
            true,
            Action::Delist,
            false,
        )
        .unwrap();
        retire(&tx, "old", "op", &t).unwrap();
        tx.commit().unwrap();
        let recipient = c
            .query_row(
                "SELECT recipient_email, json_extract(payload_json,'$.clientLabel')
             FROM user_notification_events WHERE event_kind='client_delisted_by_router_owner'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .unwrap();
        assert_eq!(recipient, ("owner@example.com".into(), "figode".into()));
        assert_eq!(
            c.query_row(
                "SELECT group_concat(installation_id) FROM chat_rooms",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "unrelated",
        );
    }
    #[test]
    fn lifecycle_delist_releases_even_after_gc_and_never_reuses_the_old_key() {
        for gc in [false, true] {
            let c = fixture();
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            if gc {
                purge_installation_data_tx(&tx, "old").unwrap();
            }
            let t = ready(
                &tx,
                "old",
                "owner@example.com",
                false,
                Action::Delist,
                false,
            )
            .unwrap();
            unlist(&tx, "old").unwrap();
            retire(&tx, "old", "operation-1", &t).unwrap();
            tx.commit().unwrap();
            assert!(remembered(&c).is_none());
            assert!(
                c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM installation_fences WHERE public_key='old-key')",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
            );
            let new = crate::public_hosts::claim(
                &c,
                crate::public_hosts::NewPublicHost {
                    label: "figode",
                    route_id: "client:new",
                    kind: PublicHostKind::Client,
                    subject_id: "new",
                    installation_id: Some("new"),
                    target_lane_id: "new",
                },
            )
            .unwrap();
            assert!(new.revision > t.revision);
            assert!(target(&c, "old", "owner@example.com", true, Action::Delist, false).is_err());
        }
    }
    #[test]
    fn lifecycle_rejects_rentals_and_blocks_checkout_during_cleanup() {
        let c = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&c, "host", "seller", "owner@example.com");
        assert!(check_shutdown(&c, "host", "owner@example.com").is_err());
        let plan = ready(
            &c,
            "host",
            "owner@example.com",
            false,
            Action::Uninstall,
            true,
        )
        .unwrap();
        assert!(plan.listed);
        requested(&c, "host", "retained");
        assert!(ready(&c, "host", "owner@example.com", false, Action::Delist, true).is_err());
        let error = c.execute(
            "INSERT INTO online_client_leases(id,installation_id,quote_id,buyer_id,tenant_email,seller_id,
                 alias,state,sequence,grant_until,created_at,activated_at)
             VALUES('lease','host','quote','buyer','tenant@example.com','seller','lease1','active',2,9999999999,0,0)",
            [],
        ).unwrap_err();
        assert!(error.to_string().contains("Client is stopping"), "{error}");
        c.execute(
            "UPDATE client_lifecycle_operations SET cleanup='failed'",
            [],
        )
        .unwrap();
        crate::test_support::online_lease(
            &c,
            "lease1",
            "host",
            "seller",
            "buyer",
            &Utc::now().to_rfc3339(),
        );
        for action in [Action::Shutdown, Action::Uninstall, Action::Delist] {
            assert_eq!(
                ready(&c, "host", "owner@example.com", false, action, true)
                    .unwrap_err()
                    .code(),
                Some("client_rental_active")
            );
        }
        assert_eq!(
            ready(
                &c,
                "host",
                "operator@example.com",
                true,
                Action::Delist,
                false
            )
            .unwrap_err()
            .code(),
            Some("client_rental_active")
        );
    }
    #[test]
    fn lifecycle_listed_unrented_host_is_released_and_authority_notified() {
        let c = crate::test_support::database().unwrap();
        crate::test_support::online_listing(&c, "host", "seller", "owner@example.com");
        let tx = c.transaction().unwrap();
        let t = ready(
            &tx,
            "host",
            "operator@example.com",
            true,
            Action::Delist,
            true,
        )
        .unwrap();
        unlist(&tx, "host").unwrap();
        retire(&tx, "host", "op", &t).unwrap();
        assert!(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM user_notification_events
             WHERE event_kind='client_delisted_by_router_owner' AND recipient_email='owner@example.com')",
            [], |r| r.get::<_, bool>(0),
        ).unwrap());
        assert!(!tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM online_client_protection WHERE installation_id='host')",
            [], |r| r.get::<_, bool>(0),
        ).unwrap());
        tx.commit().unwrap();
    }
    fn remembered(c: &Connection) -> Option<client_identities::RememberedIdentity> {
        client_identities::remembered_identity(c, "old-key").unwrap()
    }
}
