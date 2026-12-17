//! Same-origin Client Web actions. Never forward a user's key or proof to a Client.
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
    code: Option<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Action {
    Key,
    Models,
    Refresh,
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
        || input.code.is_some() && input.action == Action::Models
    {
        return Err(AppError::BadRequest(
            "Invalid Share connection request".into(),
        ));
    }
    Ok(())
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
                    .resolve_user_api_token(raw, "share:invoke")
                    .await?
                    .ok_or_else(denied)?;
                if !actor.email.eq_ignore_ascii_case(&owner) {
                    return Err(denied());
                }
                supplied_key = Some(raw.to_owned());
            }
        }
    } else if let Some(code) = input.code {
        state
            .store
            .verify_connection_code(&state.config, &owner, &code, installation)
            .await
            .map_err(|err| match err {
                AppError::Unauthorized(_) => {
                    AppError::BadRequest("Invalid verification code".into())
                }
                other => other,
            })?;
    } else if input.action != Action::Models {
        return Ok(Json(json!({"requiresVerification":true})));
    }
    let actor = if principal.is_some() || input.action != Action::Models {
        Some(owner.as_str())
    } else {
        None
    };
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
            let key = match supplied_key {
                Some(key) => Some(key),
                None => state.store.get_default_api_token(&owner).await?.api_token,
            };
            Ok(Json(json!({"apiToken":key})))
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
        Action::Test => crate::api::client_share_test(
            state.clone(),
            owner,
            input.share_id,
            input.app,
            supplied_key,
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
