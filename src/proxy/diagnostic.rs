//! Single-node, fail-closed delegated inference. No parent key material is retained.
use super::{ServerState, infer_share_request_app};
use crate::{api::extract_router_api_token, store::hash_token};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub(super) const PREFIX: &str = "tsdiag_";
// One use, one Share and one path for the dashboard's loopback request.
pub(crate) async fn probe(
    state: &ServerState,
    email: &str,
    share: &str,
    path: &str,
) -> Result<String, crate::error::AppError> {
    state
        .proxy
        .diagnostics
        .mint(Lease {
            parent: hash_token(email),
            probe_email: Some(email.into()),
            share: share.into(),
            model: String::new(),
            path: path.into(),
            until: Instant::now() + Duration::from_secs(30),
            left: 1,
        })
        .await
        .ok_or_else(|| crate::error::AppError::TooManyRequests("Too many connection tests".into()))
}

#[derive(Default)]
pub(super) struct Registry(Mutex<HashMap<String, Lease>>);
impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Registry(..)")
    }
}
#[derive(Clone)]
pub(super) struct Lease {
    pub(super) parent: String,
    pub(super) probe_email: Option<String>,
    share: String,
    model: String,
    path: String,
    until: Instant,
    left: u8,
}
impl Lease {
    pub(super) fn matches(&self, body: &[u8]) -> bool {
        #[derive(Deserialize)]
        struct Payload {
            model: String,
        }
        self.until > Instant::now()
            && serde_json::from_slice::<Payload>(body).is_ok_and(|p| p.model == self.model)
    }
}
impl Registry {
    async fn mint(&self, lease: Lease) -> Option<String> {
        let mut entries = self.0.lock().await;
        entries.retain(|_, v| v.until > Instant::now() && v.left > 0);
        if entries.len() >= 256
            || entries
                .values()
                .filter(|v| v.parent == lease.parent)
                .count()
                >= 8
        {
            return None;
        }
        let token = format!("{PREFIX}{}", hex::encode(rand::random::<[u8; 32]>()));
        entries.insert(hash_token(&token), lease);
        Some(token)
    }
    pub(super) async fn take(&self, token: &str, share: &str, path: &str) -> Option<Lease> {
        let mut entries = self.0.lock().await;
        let v = entries.get_mut(&hash_token(token))?;
        if v.until <= Instant::now() || v.share != share || v.path != path {
            return None;
        }
        v.left = v.left.checked_sub(1)?;
        Some(v.clone())
    }
    async fn revoke(&self, token: &str, share: &str) {
        let mut entries = self.0.lock().await;
        let key = hash_token(token);
        if entries.get(&key).is_some_and(|v| v.share == share) {
            entries.remove(&key);
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    model: String,
    protocol: String,
    requests: u8,
}
pub(crate) async fn issue(
    State(state): State<ServerState>,
    Path(share): Path<String>,
    headers: HeaderMap,
    Json(scope): Json<Scope>,
) -> Result<Response, StatusCode> {
    let allowed =
        std::env::var("TOKENSWITCH_DIAGNOSTIC_USER_IDS").map_err(|_| StatusCode::NOT_FOUND)?;
    issue_for(&state, share, &headers, scope, &allowed).await
}

pub(super) async fn issue_for(
    state: &ServerState,
    share: String,
    headers: &HeaderMap,
    scope: Scope,
    allowed: &str,
) -> Result<Response, StatusCode> {
    let parent = extract_router_api_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let actor = state
        .store
        .resolve_user_api_token(parent, "share:invoke")
        .await
        .ok()
        .flatten()
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if !actor.allows(&share) || actor.client_binding.is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    if !allowed.split(',').any(|v| v.trim() == actor.user_id) {
        return Err(StatusCode::FORBIDDEN);
    }
    let path = match scope.protocol.as_str() {
        "chat" => "/v1/chat/completions",
        "responses" => "/v1/responses",
        "messages" => "/v1/messages",
        _ => return Err(StatusCode::UNPROCESSABLE_ENTITY),
    };
    if scope.model.trim().is_empty()
        || scope.model.len() > 256
        || !(1..=8).contains(&scope.requests)
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    if !matches!(
        state
            .store
            .share_invocation_access(
                &actor.email,
                &share,
                infer_share_request_app(path).as_deref()
            )
            .await,
        Ok((true, _))
    ) {
        return Err(StatusCode::FORBIDDEN);
    }
    let token = state
        .proxy
        .diagnostics
        .mint(Lease {
            parent: hash_token(parent.trim()),
            probe_email: None,
            share,
            model: scope.model,
            path: path.into(),
            until: Instant::now() + Duration::from_secs(120),
            left: scope.requests,
        })
        .await
        .ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    Ok((
        [("cache-control", "private, no-store")],
        Json(serde_json::json!({"token":token,"expires_in":120})),
    )
        .into_response())
}
pub(crate) async fn revoke(
    State(state): State<ServerState>,
    Path(share): Path<String>,
    headers: HeaderMap,
) -> StatusCode {
    if let Some(token) = extract_router_api_token(&headers).filter(|v| v.starts_with(PREFIX)) {
        state.proxy.diagnostics.revoke(token, &share).await;
    }
    StatusCode::NO_CONTENT
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn diagnostic_scope_expiry_quota_and_revocation() {
        let grants = Registry::default();
        let mut lease = Lease {
            parent: "hash".into(),
            probe_email: None,
            share: "one".into(),
            path: "/v1/messages".into(),
            model: "x".into(),
            until: Instant::now() + Duration::from_secs(30),
            left: 1,
        };
        assert!(lease.matches(br#"{"model":"x","messages":[]}"#));
        assert!(!lease.matches(br#"{"model":"y"}"#));
        assert!(!lease.matches(br#"{"model":"y","model":"x"}"#));
        let token = grants.mint(lease.clone()).await.unwrap();
        assert!(grants.take(&token, "two", &lease.path).await.is_none());
        assert!(grants.take(&token, "one", "/v1/responses").await.is_none());
        let (a, b) = tokio::join!(
            grants.take(&token, "one", &lease.path),
            grants.take(&token, "one", &lease.path)
        );
        assert_ne!(a.is_some(), b.is_some());
        let t = grants.mint(lease.clone()).await.unwrap();
        grants.revoke(&t, "one").await;
        assert!(grants.take(&t, "one", &lease.path).await.is_none());
        lease.until = Instant::now();
        let t = grants.mint(lease.clone()).await.unwrap();
        assert!(grants.take(&t, "one", &lease.path).await.is_none());
    }
}
