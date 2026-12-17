//! Handle lifecycle on the trusted Router. Never proxy operation receipts, even
//! if another installation has already claimed the same public label.
use super::*;
use crate::store::client_lifecycle;
use axum::Json;
use sha2::Digest;

pub(super) async fn handle(
    state: &ServerState,
    route: &RouteEntry,
    parts: &axum::http::request::Parts,
    body: Body,
    principal: Option<(String, bool)>,
    rented: bool,
) -> Result<Json<Value>, AppError> {
    let deny = || AppError::Forbidden("Client owner required".into());
    let id = route.installation_id().ok_or_else(deny)?;
    let path = parts
        .uri
        .path()
        .strip_prefix("/web-api/lifecycle/")
        .ok_or_else(deny)?;
    if rented
        || !matches!(path, "preview" | "shutdown" | "uninstall")
        || parts.method != axum::http::Method::POST
        || parts.headers.get_all(header::ORIGIN).iter().count() != 1
        || parts.headers.get_all(header::AUTHORIZATION).iter().count() > 1
        || parts.headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || parts
            .headers
            .get_all(crate::store::client_web_sessions::WINDOW_HEADER)
            .iter()
            .count()
            > 1
        || parts
            .headers
            .get("sec-fetch-site")
            .is_some_and(|v| v == "cross-site")
        || parts
            .headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            != Some(&state.config.tunnel_url(route.subdomain()))
        || parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            != Some("application/json")
    {
        return Err(deny());
    }
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        axum::body::to_bytes(body, 4096),
    )
    .await
    .map_err(|_| deny())?
    .map_err(|_| deny())?;
    let v = serde_json::from_slice(&bytes)
        .map_err(|_| AppError::BadRequest("Invalid Client operation".into()))?;
    let owner = {
        let c = state.store.conn.lock().await;
        c.query_row(
            "SELECT i.owner_email FROM installations i
             JOIN installation_client_tunnels t ON t.installation_id=i.id AND t.enabled=1
             JOIN public_hosts p ON p.kind='client' AND p.subject_id=i.id AND p.label=t.subdomain
             WHERE i.id=?1 AND t.subdomain=?2 AND p.lifecycle='active' AND i.lifecycle='active'
               AND i.owner_verified_at IS NOT NULL AND i.client_activated_at IS NOT NULL",
            crate::db::params![id, route.subdomain()],
            |r| r.get::<_, String>(0),
        )
        .map_err(|_| deny())?
    };
    if let Some((email, _)) = principal {
        if !email.eq_ignore_ascii_case(&owner) {
            return Err(deny());
        }
        state
            .store
            .allow_password_write(&parts.headers, id, &owner)
            .await?;
    } else if !client_connection::password_owner(state, route, &parts.headers, &owner).await? {
        return Err(deny());
    }
    if !state.proxy.current_web_target(route).await {
        return Err(deny());
    }
    client_lifecycle::execute(state, id, &owner, path, v, false).await
}

// A recycled hostname is the same browser origin. An old tab must not send a
// password/session to the next occupant, including via the refresh endpoints.
pub(super) async fn binding(
    s: &ServerState,
    route: &RouteEntry,
    parts: &axum::http::request::Parts,
) -> Result<Option<Response>, AppError> {
    let path = parts.uri.path();
    let bootstrap = path == "/web-api/router/client-binding";
    if !bootstrap && !path.starts_with("/web-api/") && path != "/" {
        return Ok(None);
    }
    let Some(id) = route.installation_id() else {
        return Ok(None);
    };
    let c = s.store.conn.lock().await;
    let (rev, reused, retired) = c.query_row(
        "SELECT coalesce((SELECT revision FROM public_hosts WHERE label=?1 AND subject_id=?2 AND kind='client'),0),
                EXISTS(SELECT 1 FROM public_host_label_history
                       WHERE label=?1 AND kind='client' AND released_reason='client_delisted'),
                EXISTS(SELECT 1 FROM installation_fences WHERE installation_id=?2 AND reason='client_delisted')",
        crate::db::params![route.subdomain(), id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?, r.get::<_, bool>(2)?)),
    ).map_err(|_| AppError::ServiceUnavailable("Client binding unavailable".into()))?;
    if retired {
        return Err(AppError::NotFound("Client removed".into()));
    }
    let epoch = hex::encode(sha2::Sha256::digest(format!("client-web/v1/{id}/{rev}")));
    if bootstrap {
        return Ok(Some(
            (
                [(header::CACHE_CONTROL, "private, no-store")],
                Json(serde_json::json!({"binding":epoch,"reused":reused})),
            )
                .into_response(),
        ));
    }
    let supplied = parts.headers.get("x-client-binding");
    let sensitive = client_web_bearer_token(&parts.headers).is_some()
        || path.starts_with("/web-api/auth/") && parts.method != axum::http::Method::GET;
    if parts.headers.get_all("x-client-binding").iter().count() > 1
        || supplied.is_some_and(|v| v.as_bytes() != epoch.as_bytes())
        || (reused && sensitive && supplied.is_none())
    {
        return Err(AppError::coded_conflict(
            "client_binding_changed",
            "Client changed. Reload the console and sign in again.",
            Value::Null,
        ));
    }
    Ok(None)
}

/// On first navigation after reassignment, clear origin storage before the new
/// Client's scripts execute. Never clear shared parent-domain cookies.
pub(crate) async fn reset_origin(
    s: &ServerState,
    host: &str,
    headers: &HeaderMap,
    response: &mut Response,
) {
    if !response.status().is_success()
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/html"))
    {
        return;
    }
    let Some(label) = subdomain_for_host(host, &s.config.tunnel_domain) else {
        return;
    };
    let c = s.store.conn.lock().await;
    let row = c.query_row(
        "SELECT p.subject_id,p.revision FROM public_hosts p
         WHERE p.kind='client' AND p.label=?1 AND p.lifecycle='active'
           AND EXISTS(SELECT 1 FROM public_host_label_history
                      WHERE label=p.label AND kind='client' AND released_reason='client_delisted')",
        crate::db::params![label],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    );
    let Ok((id, rev)) = row else { return };
    let epoch = hex::encode(sha2::Sha256::digest(format!("client-web/v1/{id}/{rev}")));
    let name = if s.config.use_localhost {
        "ts_client_epoch"
    } else {
        "__Host-ts_client_epoch"
    };
    let pair = format!("{name}={epoch}");
    if headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .any(|v| v.trim() == pair)
    {
        return;
    }
    let secure = if s.config.use_localhost {
        ""
    } else {
        "; Secure"
    };
    if let Ok(cookie) = HeaderValue::from_str(&format!(
        "{pair}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000{secure}"
    )) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
        response.headers_mut().insert(
            "clear-site-data",
            HeaderValue::from_static("\"storage\", \"cache\""),
        );
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
}
