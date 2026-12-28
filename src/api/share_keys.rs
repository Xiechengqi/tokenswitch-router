use super::*;
use crate::{market_finance_auth::write_session, store::share_keys as keys};
use serde_json::{Value, json};

pub(super) async fn list(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let session = write_session(&state, &headers).await?;
    Ok(Json(
        state.store.with_share_keys(&session, keys::list).await?,
    ))
}

pub(super) async fn create(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(rules): Json<keys::Rules>,
) -> Result<Response, AppError> {
    let session = write_session(&state, &headers).await?;
    let key = state
        .store
        .with_share_keys(&session, |c, user, now| {
            keys::create(c, user, rules, now, None)
        })
        .await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"apiToken":key})),
    )
        .into_response())
}

pub(super) async fn edit(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(rules): Json<keys::Rules>,
) -> Result<StatusCode, AppError> {
    let session = write_session(&state, &headers).await?;
    state
        .store
        .with_share_keys(&session, |c, user, now| {
            keys::edit(c, user, &id, rules, now)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn disable(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, AppError> {
    let session = write_session(&state, &headers).await?;
    state
        .store
        .with_share_keys(&session, |c, user, now| keys::disable(c, user, &id, now))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn convert(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, AppError> {
    let session = write_session(&state, &headers).await?;
    state
        .store
        .with_share_keys(&session, |c, user, _| keys::convert(c, user, &id))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn management(
    State(state): State<ServerState>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Response, AppError> {
    let session = write_session(&state, &headers).await?;
    let reset = uri.path().ends_with("/reset");
    let value = state
        .store
        .with_share_keys(&session, |c, user, now| {
            keys::management(c, user, now, reset)
        })
        .await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(value)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{
        ProxyRegistry,
        tests::{proxy_test_config, proxy_test_state},
    };
    #[tokio::test]
    async fn share_settings_require_management_and_keys_require_a_login() {
        let config = proxy_test_config("share-key-auth");
        let state = proxy_test_state(&config, std::sync::Arc::new(ProxyRegistry::default()));
        let user = state
            .store
            .ensure_user_by_email("key@example.org")
            .await
            .unwrap();
        let key = keys::create(
            &*state.store.conn.lock().await,
            &user.id,
            keys::Rules {
                name: "Editor".into(),
                share_ids: vec![],
                daily_limit_picos: None,
                expires_ms: None,
            },
            Utc::now(),
            None,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        for permission in ["share:read", "share:write"] {
            // Debug builds sign unknown callers in, so ask the store itself.
            assert!(
                state
                    .store
                    .resolve_user_api_token(&key, permission)
                    .await
                    .is_err()
            );
        }
        for raw in [
            key,
            state
                .store
                .reset_default_api_token(&user.email)
                .await
                .unwrap()
                .api_token,
        ] {
            headers.insert(
                header::AUTHORIZATION,
                format!("Bearer {raw}").parse().unwrap(),
            );
            assert!(write_session(&state, &headers).await.is_err());
            assert!(
                crate::secret_protection::list(State(state.clone()), headers.clone())
                    .await
                    .is_err()
            );
        }
    }
}
