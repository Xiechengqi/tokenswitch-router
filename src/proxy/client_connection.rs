//! Same-origin Client Web actions. Never forward a user's key to a Client.
use super::*;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    share_id: String,
    subdomain: String,
    app: String,
    action: Action,
    zen_probe_id: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Action {
    Key,
    Models,
    Refresh,
    ZenTestProbes,
    Test,
}

fn denied() -> AppError {
    AppError::Forbidden("Client owner access to an active Share is required".into())
}

fn validate(input: &Input) -> Result<(), AppError> {
    if !matches!(input.app.as_str(), "claude" | "codex" | "gemini")
        || input.share_id.is_empty()
        || input.share_id.len() > 256
        || input.subdomain.is_empty()
        || (input.zen_probe_id.is_some() && input.action != Action::Test)
    {
        return Err(AppError::BadRequest(
            "Invalid Share connection request".into(),
        ));
    }
    Ok(())
}

// A password session is issued and revoked by the Client. Ask the current
// installation directly, with no delegated email and no browser-supplied URL.
// Only newer Clients can attest that this is an interactive owner session
// authorized to stop or erase the installation.
pub(super) async fn password_owner(
    state: &ServerState,
    route: &RouteEntry,
    headers: &HeaderMap,
    owner: &str,
) -> Result<bool, AppError> {
    use crate::ingress_context as ingress;
    let unauthenticated = || AppError::Unauthorized("Client login required".into());
    let raw = bearer_token(headers)
        .filter(|s| s.len() == 96 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(unauthenticated)?;
    let id = route.installation_id().ok_or_else(denied)?;
    state.store.require_activated_owner(id, owner).await?;
    let secret = state
        .store
        .installation_control_secret(id)
        .await?
        .ok_or_else(denied)?;
    let path = "/web-api/context";
    let signed = ingress::sign(
        ingress::IngressContext {
            responses_session: None,
            tunnel_zstd_bytes: None,
            token_market: None,
            signature_version: ingress::SIGNATURE_VERSION,
            protocol_epoch: crate::namespace::PROTOCOL_EPOCH.into(),
            router_id: state.config.router_id(),
            route_id: format!("client:{id}"),
            installation_id: id.into(),
            target_lane_id: id.into(),
            public_host: format!("{}.{}", route.subdomain, state.config.router_id()),
            share_id: None,
            request_id: Uuid::new_v4().to_string(),
            user_email: None,
            user_role: None,
            user_country: None,
            is_health_check: false,
            method: "GET".into(),
            path_and_query: path.into(),
            body_sha256: ingress::body_sha256_hex(&[]),
            issued_at_ms: state.store.client_clock.issued_at_ms(id),
        },
        &secret,
    )
    .map_err(|_| denied())?;
    let unavailable = || AppError::ServiceUnavailable("Client session check unavailable".into());
    if !state.proxy.current_web_target(route).await {
        return Err(unavailable());
    }
    let mut response = crate::client_web_probe::http()?
        .get(format!("http://{}{path}", route.backend))
        .header(header::CONNECTION, "close")
        .header(ingress::INGRESS_CONTEXT_HEADER, signed.encoded_context)
        .header(ingress::INGRESS_SIGNATURE_HEADER, signed.signature)
        .bearer_auth(raw)
        .send()
        .await
        .map_err(|_| unavailable())?;
    state.store.client_clock.observe_response(id, &response);
    if response.status() == StatusCode::UNAUTHORIZED {
        return Err(unauthenticated());
    }
    if response.status() != StatusCode::OK {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    let ctx: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if ctx["status"] != "authenticated" || ctx["auth"]["authenticated"] != true {
        return Err(unauthenticated());
    }
    if ctx["mode"] != "local-admin"
        || ctx["localOwner"] != true
        || !ctx["workspaceRole"].is_null()
        || !ctx["leaseId"].is_null()
        || ctx["router"]["clientSubdomain"] != route.subdomain
        || !ctx["auth"]["ownerEmail"]
            .as_str()
            .is_some_and(|e| e.eq_ignore_ascii_case(owner))
        || !state.proxy.current_web_target(route).await
    {
        return Err(denied());
    }
    Ok(ctx["canManageProcess"] == true)
}

// The Client can attest to its own sessions, not to ownership of the user's
// entire Router account. Never release the account key on that authority.
pub(super) fn binding(installation: &str, id: &str, host: &str) -> String {
    format!("{installation}/{id}/{host}")
}

pub(super) async fn active_owner(
    state: &ServerState,
    installation: &str,
    email: &str,
    share: &str,
    host: &str,
) -> bool {
    use crate::db::params;
    if !matches!(state.store.installation_lease(installation).await, Ok(None)) {
        return false;
    }
    state.store.conn.lock().await.query_row("SELECT EXISTS(SELECT 1 FROM shares s
        JOIN installations i ON i.id=s.installation_id AND i.owner_email=s.owner_email COLLATE NOCASE
        WHERE s.share_id=?1 AND s.installation_id=?2 AND s.subdomain=?3 AND s.share_status='active'
        AND i.lifecycle='active' AND i.owner_verified_at IS NOT NULL AND i.owner_email=?4 COLLATE NOCASE)",
        params![share,installation,host,email],|r|r.get(0)).unwrap_or(false)
}

pub(super) const SHARE_KEY_PREFIX: &str = "ccsk_";
fn share_mac(key: &str, installation: &str, id: &str, host: &str) -> hmac::Hmac<sha2::Sha256> {
    use hmac::Mac;
    let mut mac = hmac::Hmac::new_from_slice(key.as_bytes()).expect("HMAC accepts any key size");
    mac.update(b"tokenswitch/client-share-key/v1");
    for field in [installation, id, host] {
        mac.update(&(field.len() as u64).to_be_bytes());
        mac.update(field.as_bytes());
    }
    mac
}

pub(super) fn share_key(key: &str, installation: &str, id: &str, host: &str) -> String {
    use hmac::Mac;
    let tag = share_mac(key, installation, id, host)
        .finalize()
        .into_bytes();
    format!(
        "{SHARE_KEY_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tag)
    )
}

pub(super) fn bound_hash(hash: &str, installation: &str, id: &str, host: &str) -> String {
    crate::store::hash_token(&format!("{hash}\0{installation}\0{id}\0{host}"))
}

// Once the parent plaintext is gone, verify existing derived keys by their
// hashes. They still inherit edits, usage and revocation from the same row.
pub(crate) fn preserve_legacy(
    c: &crate::db::Connection,
    user: &str,
    key: &str,
) -> Result<(), AppError> {
    use crate::db::params;
    let mut shares=c.prepare("SELECT t.token_plaintext,s.installation_id,s.share_id,s.subdomain
        FROM user_api_tokens t JOIN users u ON u.id=t.user_id JOIN shares s ON s.owner_email=u.email_normalized COLLATE NOCASE
        WHERE t.id=?1 AND t.user_id=?2 AND t.name='default' AND t.revoked_at IS NULL
        AND t.token_plaintext IS NOT NULL AND s.subdomain IS NOT NULL")?;
    for row in shares.query_map(params![key, user], |r| {
        let raw: String = r.get(0)?;
        let installation: String = r.get(1)?;
        let share: String = r.get(2)?;
        let host: String = r.get(3)?;
        let alias = share_key(&raw, &installation, &share, &host);
        let hash = bound_hash(
            &crate::store::hash_token(&alias),
            &installation,
            &share,
            &host,
        );
        Ok((hash, share))
    })? {
        let (hash, share) = row?;
        c.execute(
            "INSERT INTO share_key_aliases(bound_hash,key_id,share_id) VALUES(?1,?2,?3)",
            params![hash, key, share],
        )?;
    }
    Ok(())
}

pub(super) async fn invocation_principal(
    state: &ServerState,
    installation: Option<&str>,
    subdomain: &str,
    id: &str,
    encoded: &str,
    scoped: &str,
) -> Result<KeyLookup<UserApiTokenPrincipal>, AppError> {
    use crate::db::{OptionalExtension, params};
    use hmac::Mac;
    let Some(installation) = installation else {
        return Ok(Err(KeyError::Invalid));
    };
    if encoded.len() != 43 {
        return Ok(Err(KeyError::Invalid));
    }
    let Ok(tag) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded) else {
        return Ok(Err(KeyError::Invalid));
    };
    // Read only an existing active key. An invalid token must never provision one.
    let parent: Option<(String, Option<String>)> = {
        let conn = state.store.conn.lock().await;
        conn.query_row("SELECT t.token_hash,t.token_plaintext FROM shares s
            JOIN installations i ON i.id=s.installation_id AND i.owner_email=s.owner_email COLLATE NOCASE
            JOIN users u ON u.email_normalized=s.owner_email COLLATE NOCASE AND u.status='active'
            LEFT JOIN share_key_aliases a ON a.bound_hash=?4 AND a.share_id=s.share_id
            JOIN user_api_tokens t ON t.user_id=u.id AND t.revoked_at IS NULL
              AND (t.id=a.key_id OR (a.key_id IS NULL AND t.name='default' AND t.token_plaintext IS NOT NULL))
            WHERE s.share_id=?1 AND s.installation_id=?2 AND s.subdomain=?3 AND s.share_status='active'
            AND i.lifecycle='active' AND i.owner_verified_at IS NOT NULL",
            params![id,installation,subdomain,scoped], |r|Ok((r.get(0)?,r.get(1)?))).optional()
            .map_err(|_|AppError::Internal("Share key lookup failed".into()))?
    };
    let Some((hash, raw)) = parent else {
        return Ok(Err(KeyError::Inactive));
    };
    if let Some(raw) = raw
        && share_mac(&raw, installation, id, subdomain)
            .verify_slice(&tag)
            .is_err()
    {
        return Ok(Err(KeyError::Invalid));
    }
    if state
        .store
        .installation_lease(installation)
        .await?
        .is_some()
    {
        return Ok(Err(KeyError::Inactive));
    }
    let mut actor = state
        .store
        .lookup_user_api_token_hash(&hash, "share:invoke")
        .await?;
    if let Ok(principal) = &mut actor {
        principal.scopes.retain(|s| s == "share:invoke");
    }
    Ok(actor)
}

pub(super) async fn handle(
    state: &ServerState,
    route: &RouteEntry,
    parts: &axum::http::request::Parts,
    body: Body,
    principal: Option<(String, bool)>,
    rented: bool,
) -> Result<Json<Value>, AppError> {
    let installation = route.installation_id().ok_or_else(denied)?;
    if rented
        || parts.method != axum::http::Method::POST
        || parts
            .headers
            .get(header::ORIGIN)
            .and_then(|h| h.to_str().ok())
            != Some(state.config.tunnel_url(&route.subdomain).as_str())
        || parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            != Some("application/json")
        || crate::online_client_market::management_protected(state, installation).await?
    {
        return Err(denied());
    }
    let bytes = tokio::time::timeout(Duration::from_secs(5), axum::body::to_bytes(body, 2048))
        .await
        .map_err(|_| denied())?
        .map_err(|_| denied())?;
    let input: Input = serde_json::from_slice(&bytes)
        .map_err(|_| AppError::BadRequest("Invalid connection request".into()))?;
    validate(&input)?;
    let owner = state
        .store
        .resolve_client_tunnel_owner_email(&route.subdomain, Some(installation))
        .await?
        .ok_or_else(denied)?;
    let id = &input.share_id;
    let token = client_web_bearer_token(&parts.headers);
    // A password bearer passes through the tunnel without a Router principal.
    // Never elevate it, or an administrator acting on another user's behalf.
    if principal
        .as_ref()
        .is_some_and(|(email, _)| !email.eq_ignore_ascii_case(&owner))
    {
        return Err(denied());
    }
    let mut supplied_key = None;
    if principal.is_some() {
        if !parts
            .headers
            .contains_key(crate::store::client_web_sessions::WINDOW_HEADER)
        {
            let raw = token.ok_or_else(denied)?;
            if let Some(session) = state.store.resolve_session_by_access_token(raw).await? {
                if !session.email.eq_ignore_ascii_case(&owner)
                    || (session.auth_source_kind == "client_installation"
                        && session.auth_source_id != installation)
                {
                    return Err(denied());
                }
            } else {
                let actor = state
                    .store
                    .resolve_user_api_token(raw, "share:read")
                    .await?
                    .ok_or_else(denied)?;
                if !actor.email.eq_ignore_ascii_case(&owner) {
                    return Err(denied());
                }
                supplied_key = Some(raw.to_owned());
            }
        }
    } else {
        password_owner(state, route, &parts.headers, &owner).await?;
    }
    let actor = Some(owner.as_str());
    if !state
        .store
        .client_share_matches(installation, id, &input.subdomain, &route.subdomain, &owner)
        .await?
        || !state
            .store
            .user_can_invoke_share(&owner, id, Some(&input.app))
            .await?
        || state
            .store
            .installation_lease(installation)
            .await?
            .is_some()
    {
        return Err(denied());
    }
    match input.action {
        Action::Key => {
            if let Some(raw) = supplied_key {
                return Ok(Json(json!({"apiToken":raw,"shareScoped":false})));
            }
            let existing = match state.store.get_default_api_token(&owner).await {
                Ok(record) => record.api_token,
                Err(AppError::NotFound(_)) => None,
                Err(error) => return Err(error),
            };
            let key = match existing {
                Some(raw) => share_key(&raw, installation, id, &input.subdomain),
                None => {
                    // A Client session can only obtain a Key bound to this installation and Share.
                    let user = state.store.ensure_user_by_email(&owner).await?;
                    let conn = state.store.conn.lock().await;
                    let tx =
                        conn.transaction_with_behavior(crate::db::TransactionBehavior::Immediate)?;
                    let raw = crate::store::share_keys::create(
                        &tx,
                        &user.id,
                        crate::store::share_keys::Rules {
                            name: format!("Client · {}", input.app),
                            share_ids: vec![id.clone()],
                            daily_limit_picos: None,
                            expires_ms: None,
                        },
                        chrono::Utc::now(),
                        Some(&binding(installation, id, &input.subdomain)),
                    )?;
                    tx.commit()?;
                    raw
                }
            };
            Ok(Json(json!({"apiToken":key,"shareScoped":true})))
        }
        Action::Models | Action::Refresh => {
            let active = state.proxy.active_subdomains().await;
            let online = state
                .store
                .catalog_online(id, &active.into_iter().collect())
                .await?;
            Ok(Json(
                state
                    .store
                    .browser_catalog(
                        &state.config,
                        id,
                        actor,
                        input.action == Action::Refresh,
                        online,
                    )
                    .await?,
            ))
        }
        Action::ZenTestProbes => {
            let probes = state
                .store
                .zen_test_probes(&state.config, id, &owner, &input.app)
                .await?;
            Ok(Json(serde_json::json!(probes)))
        }
        Action::Test => crate::api::client_share_test(
            state.clone(),
            owner,
            input.share_id,
            input.app,
            supplied_key,
            input.zen_probe_id,
        )
        .await
        .map(Json),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_scoped_connection_actions() {
        let mut value = json!({"action":"key","app":"codex","shareId":"s","subdomain":"a--b"});
        let parse = |value: Value| {
            serde_json::from_value::<Input>(value).is_ok_and(|v| validate(&v).is_ok())
        };
        assert!(parse(value.clone()));
        value["email"] = json!("other@example.org");
        assert!(!parse(value.clone()));
        value.as_object_mut().unwrap().remove("email");
        value["app"] = json!("unknown");
        assert!(!parse(value));
    }
}
