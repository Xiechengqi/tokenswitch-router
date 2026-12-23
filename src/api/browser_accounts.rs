use super::*;
use crate::store::browser_accounts::{Accounts, Change, Operation, Proof};

const PROOF: &str = "x-router-account-proof";

fn cookie_name(local: bool) -> &'static str {
    if local {
        "tokenswitch_router_accounts"
    } else {
        "__Host-tokenswitch_router_accounts"
    }
}

pub(super) fn account_cookie<'a>(headers: &'a HeaderMap, state: &ServerState) -> Option<&'a str> {
    extract_host_cookie(headers, cookie_name(state.config.use_localhost))
        .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_alphanumeric()))
}

async fn apply(
    state: &ServerState,
    headers: &HeaderMap,
    operation: Operation<'_>,
) -> Result<Change, AppError> {
    crate::market_finance_auth::check_browser_origin(headers, &state.config.web_origin())?;
    if !matches!(operation, Operation::List) && !headers.contains_key(header::ORIGIN) {
        return Err(AppError::Forbidden("Router origin required".into()));
    }
    let raw = headers
        .get(PROOF)
        .filter(|v| v.len() <= 1024 && headers.get_all(PROOF).iter().count() == 1)
        .ok_or_else(|| AppError::Unauthorized("Browser proof required".into()))?;
    let proof: Proof = serde_json::from_slice(raw.as_bytes())
        .map_err(|_| AppError::BadRequest("Invalid browser proof".into()))?;
    state
        .store
        .browser_accounts(
            &state.config,
            account_cookie(headers, state),
            proof,
            operation,
        )
        .await
}

pub(super) fn set_cookie(response: &mut Response, state: &ServerState, value: Option<&str>) {
    let local = state.config.use_localhost;
    let age = if value.is_some() {
        state.config.auth_refresh_ttl_secs.max(0)
    } else {
        0
    };
    let secure = if local { "" } else { "; Secure" };
    let cookie = format!(
        "{}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age={age}{secure}",
        cookie_name(local),
        value.unwrap_or_default()
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn listing(list: Accounts) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(list)).into_response()
}

// Opt in on interactive browser sign-in only. Legacy clients, API tokens,
// password changes and refreshes cannot add an account to a browser.
pub(super) async fn signed_in(
    state: &ServerState,
    headers: &HeaderMap,
    login: VerifyEmailCodeResponse,
) -> Result<Response, AppError> {
    if !headers.contains_key(PROOF) {
        return with_session_cookie(state, Json(login), None).await;
    }
    let saved = match apply(
        state,
        headers,
        Operation::Login(&login, extract_bearer_token(headers)),
    )
    .await
    {
        Ok(saved) => saved,
        Err(error) => {
            state
                .store
                .revoke_session_by_access_token(&login.access_token)
                .await?;
            return Err(error);
        }
    };
    with_session_cookie(
        state,
        Json(login),
        saved
            .cookie
            .as_deref()
            .or_else(|| account_cookie(headers, state)),
    )
    .await
}

pub(super) async fn list(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if account_cookie(&headers, &state).is_none() {
        return Ok(listing(Accounts::default()));
    }
    Ok(listing(
        apply(&state, &headers, Operation::List).await?.list,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    id: String,
}

pub(super) async fn switch(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(target): Json<Target>,
) -> Result<Response, AppError> {
    let saved = apply(&state, &headers, Operation::Switch(&target.id)).await?;
    let login = saved
        .login
        .ok_or_else(|| AppError::Internal("Missing account session".into()))?;
    with_session_cookie(&state, Json(login), account_cookie(&headers, &state)).await
}

async fn forget(
    state: &ServerState,
    headers: &HeaderMap,
    operation: Operation<'_>,
) -> Result<Response, AppError> {
    let saved = apply(state, headers, operation).await?;
    let empty = saved.list.accounts.is_empty();
    let mut response = if saved.clear_session {
        with_clear_session_cookie(state, Json(saved.list))
    } else {
        listing(saved.list)
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    if empty {
        set_cookie(&mut response, state, None);
    }
    Ok(response)
}

pub(super) async fn remove(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    forget(&state, &headers, Operation::Remove(&id)).await
}

pub(super) async fn logout_all(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    forget(&state, &headers, Operation::LogoutAll).await
}
