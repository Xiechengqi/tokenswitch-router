use super::*;
use crate::store::login_devices::Operation;

pub(super) fn router() -> Router<ServerState> {
    Router::new()
        .route("/v1/auth/devices", get(list))
        .route("/v1/auth/devices/:id/sign-out", post(sign_out))
        .route("/v1/auth/devices/sign-out-others", post(sign_out_others))
        .layer(middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}

pub(super) async fn signed_in(
    state: &ServerState,
    headers: &HeaderMap,
    addr: SocketAddr,
    login: VerifyEmailCodeResponse,
) -> Result<Response, AppError> {
    // The optional account proof may still reject and revoke this new session.
    let access_hash = crate::store::hash_token(&login.access_token);
    let response = browser_accounts::signed_in(state, headers, login).await?;
    record(state, headers, addr, &access_hash).await;
    Ok(response)
}

pub(super) async fn record(
    state: &ServerState,
    headers: &HeaderMap,
    addr: SocketAddr,
    access_hash: &str,
) {
    let country = extract_client_metadata(headers, addr).country_code;
    let ua = headers
        .get(header::USER_AGENT)
        .map_or(&[][..], HeaderValue::as_bytes);
    state
        .store
        .record_login_device(access_hash, ua, country.as_deref())
        .await;
}

async fn apply(
    state: ServerState,
    headers: HeaderMap,
    op: Operation<'_>,
) -> Result<Json<serde_json::Value>, AppError> {
    let session = if matches!(op, Operation::List) {
        resolve_router_session(&state, &headers)
            .await?
            .ok_or_else(|| AppError::Unauthorized("Browser login required".into()))?
    } else {
        crate::market_finance_auth::write_session(&state, &headers).await?
    };
    let devices = state.store.login_devices(&session, op).await?;
    Ok(Json(serde_json::json!({"devices": devices})))
}

async fn list(State(state): State<ServerState>, headers: HeaderMap) -> impl IntoResponse {
    apply(state, headers, Operation::List).await
}

async fn sign_out(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> impl IntoResponse {
    apply(state, headers, Operation::SignOut(&id)).await
}

async fn sign_out_others(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    apply(state, headers, Operation::SignOutOthers).await
}
