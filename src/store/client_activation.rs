//! Installation signatures reserve a tunnel. Only a fresh sign-in on the
//! Router origin (email code or password) can turn a reservation into an
//! account association. Users see this as their first Client sign-in.
use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, header},
    routing::post,
};
use serde_json::{Value, json};

pub(super) fn db(e: crate::db::Error) -> AppError {
    AppError::Internal(format!("Client activation storage: {e}"))
}
fn denied() -> AppError {
    AppError::Forbidden("Client activation unavailable or owner email does not match".into())
}

pub(super) fn requested(c: &Connection, id: &str) -> Result<Option<String>, AppError> {
    let claim = c
        .query_row(
            "SELECT state,email FROM client_owner_claims WHERE installation_id=?1",
            params![id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(db)?;
    match claim {
        Some((s, _)) if s == "rejected" => Err(denied()),
        Some((s, e)) if s == "pending" => Ok(Some(e)),
        _ => Ok(None),
    }
}
/// Use the same live address and ownership checks as `decide`. Unlike the
/// seller guide, the board includes offline and older, still actionable claims.
pub(super) fn pending_for_dashboard(
    c: &Connection,
    session: Option<&AuthSession>,
    active_subdomains: &HashSet<String>,
) -> Result<Vec<crate::models::DashboardPendingClient>, AppError> {
    let Some(actor) = session.filter(|s| s.auth_source_kind == AUTH_SOURCE_AUTH_DEVICE) else {
        return Ok(Vec::new());
    };
    let mut stmt = c.prepare(
        "SELECT i.id,t.subdomain,unixepoch(c.created_at)*1000
           FROM client_owner_claims c
           JOIN installations i ON i.id=c.installation_id
           JOIN installation_client_tunnels t ON t.installation_id=i.id
           JOIN public_hosts p ON p.kind='client' AND p.subject_id=i.id
              AND p.lifecycle='active' AND p.label=t.subdomain
          WHERE c.state='pending' AND c.email=?1 COLLATE NOCASE
            AND i.lifecycle='active' AND i.owner_verified_at IS NULL AND i.client_activated_at IS NULL
            AND t.enabled=1 AND c.email=t.owner_email
            AND NOT EXISTS (SELECT 1 FROM online_client_leases l
                             WHERE l.installation_id=i.id AND l.released_at IS NULL)
          ORDER BY c.created_at DESC,t.subdomain",
    )?;
    let rows = stmt.query_map(params![actor.email.trim()], |row| {
        let subdomain: String = row.get(1)?;
        Ok(crate::models::DashboardPendingClient {
            installation_id: row.get(0)?,
            online: active_subdomains.contains(&subdomain),
            subdomain,
            created_at: row.get(2)?,
        })
    })?;
    collect_rows(rows)
}

pub(super) fn activate(
    tx: &Connection,
    installation: &Installation,
    owner_email: &str,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    tx.execute(
        "UPDATE installations
             SET client_activated_at = COALESCE(client_activated_at, ?2)
             WHERE id = ?1",
        params![installation.id, now.to_rfc3339()],
    )
    .map_err(|error| AppError::Internal(format!("activate completed Client failed: {error}")))?;
    tx.execute(
        "UPDATE installation_notification_state
             SET monitoring_enabled = CASE WHEN last_heartbeat_at IS NOT NULL THEN 1 ELSE 0 END,
                 updated_at = ?2
             WHERE installation_id = ?1",
        params![installation.id, now.to_rfc3339()],
    )
    .map_err(|error| {
        AppError::Internal(format!(
            "enable activated Client monitoring failed: {error}"
        ))
    })?;
    client_chat::ensure_room_for_verified_owner_tx(tx, &installation.id, &owner_email, now)?;

    crate::user_notifications::client_event_tx(tx, &installation.id, "client_registered", 0, now)?;

    Ok(())
}

pub(super) fn decide(
    c: &Connection,
    id: &str,
    label: &str,
    email: &str,
    reject: bool,
) -> Result<bool, AppError> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    AppStore::require_unleased_installation(&tx, id)?;
    let (claimed, status): (String, String) = tx
        .query_row(
 "SELECT t.owner_email,coalesce(c.state,'active') FROM installations i
 JOIN installation_client_tunnels t ON t.installation_id=i.id
 JOIN public_hosts p ON p.subject_id=i.id AND p.kind='client' AND p.lifecycle='active' AND p.label=t.subdomain
 LEFT JOIN client_owner_claims c ON c.installation_id=i.id
 WHERE i.lifecycle='active' AND i.id=?1 AND t.enabled=1 AND t.subdomain=?2
 AND ((c.state='pending' AND c.email=t.owner_email AND i.owner_verified_at IS NULL)
 OR (i.owner_verified_at IS NOT NULL AND i.owner_email=t.owner_email AND (c.state IS NULL OR c.state='legacy')))",
            params![id, label],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db)?
        .ok_or_else(denied)?;
    if !claimed.eq_ignore_ascii_case(email) {
        return Err(denied());
    }
    let first = status == "pending";
    if reject {
        if !first {
            return Err(denied());
        }
        tx.execute(
            "UPDATE client_owner_claims SET state='rejected' WHERE installation_id=?1",
            params![id],
        )
        .map_err(db)?;
        tx.execute(
            "UPDATE installation_client_tunnels SET enabled=0 WHERE installation_id=?1",
            params![id],
        )
        .map_err(db)?;
    } else {
        if first {
            let now = Utc::now();
            tx.execute(
                "UPDATE installations SET owner_email=?2,owner_verified_at=?3 WHERE id=?1",
                params![id, email, now.to_rfc3339()],
            )
            .map_err(db)?;
            let item = get_installation(&tx, id)?.ok_or_else(denied)?;
            activate(&tx, &item, email, now)?;
        }
        tx.execute(
            "DELETE FROM client_owner_claims WHERE installation_id=?1",
            params![id],
        )
        .map_err(db)?;
    }
    tx.commit().map_err(db)?;
    Ok(first)
}

/// A claim needs a sign-in the person just completed on this Router, by
/// email code or password. A long-lived session alone never claims a Client.
pub(super) fn recent(c: &Connection, sid: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_sessions WHERE id=?1
         AND revoked_at IS NULL AND julianday(access_expires_at)>julianday('now')
         AND julianday(refresh_expires_at)>julianday('now')
         AND auth_method IN ('email','password')
         AND julianday(authenticated_at) BETWEEN julianday('now','-10 minutes')
         AND julianday('now','+5 seconds'))",
        params![sid],
        |r| r.get(0),
    )
    .map_err(db)
}

impl AppStore {
    pub(crate) async fn activation_gate(&self, id: &str, root: bool) -> Result<bool, AppError> {
        let c = self.conn.lock().await;
        match c
            .query_row(
                "SELECT CASE WHEN state='legacy' AND datetime(created_at,'+30 days')<=datetime('now') THEN 'pending' ELSE state END FROM client_owner_claims WHERE installation_id=?1",
                params![id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db)?
            .as_deref()
        {
            Some("rejected") => Err(denied()),
            Some("pending") => Ok(true),
            Some("legacy") => Ok(root),
            _ => Ok(false),
        }
    }
    pub(crate) async fn allow_password_write(
        &self,
        headers: &HeaderMap,
        id: &str,
        owner: &str,
    ) -> Result<(), AppError> {
        if let Some(key) = headers
            .get(client_web_sessions::WINDOW_HEADER)
            .and_then(|s| s.to_str().ok())
        {
            self.window_session_id(key, id).await.ok_or_else(denied)?;
        } else {
            let token = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .ok_or_else(denied)?;
            let session = self
                .resolve_session_by_access_token(token)
                .await?
                .ok_or_else(denied)?;
            if !session.email.eq_ignore_ascii_case(owner)
                || (session.auth_source_kind == AUTH_SOURCE_CLIENT_INSTALLATION
                    && session.auth_source_id != id)
            {
                return Err(denied());
            }
        }
        self.require_activated_owner(id, owner).await
    }

    pub(crate) async fn require_activated_owner(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<(), AppError> {
        let c = self.conn.lock().await;
        let activated: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM installations WHERE id=?1 AND owner_email=?2 COLLATE NOCASE
             AND owner_verified_at IS NOT NULL AND client_activated_at IS NOT NULL
             AND NOT EXISTS(SELECT 1 FROM client_owner_claims WHERE installation_id=?1))",
            params![id,owner],
            |r| r.get(0),
        ).map_err(db)?;
        if !activated {
            return Err(AppError::Forbidden(
                "Activated Client owner required".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decision {
    installation_id: String,
    subdomain: String,
    reject: bool,
}

async fn confirm(
    State(state): State<crate::ServerState>,
    headers: HeaderMap,
    Json(input): Json<Decision>,
) -> Result<Json<Value>, AppError> {
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        != Some(state.config.web_origin().as_str())
    {
        return Err(denied());
    }
    let actor = crate::api::resolve_router_session(&state, &headers)
        .await?
        .ok_or_else(denied)?;
    if actor.auth_source_kind != AUTH_SOURCE_AUTH_DEVICE {
        return Err(denied());
    }
    let c = state.store.conn.lock().await;
    if !recent(&c, &actor.session_id)? {
        return Err(denied());
    }
    let first = decide(
        &c,
        &input.installation_id,
        &input.subdomain,
        &actor.email,
        input.reject,
    )?;
    Ok(Json(
        json!({"first":first,"origin":state.config.tunnel_url(&input.subdomain)}),
    ))
}
pub(crate) fn router() -> Router<crate::ServerState> {
    Router::new().route("/v1/auth/client-activation", post(confirm))
}
