//! Control-plane RPC client: server → installation.
//!
//! The dashboard is allowed to *request* share-settings changes, but the
//! tokenswitch-client installation remains the single source of truth for its own config.
//! Rather than wait for the client to poll the pending-edit queue and re-sync
//! (slow, and lossy if the client applies a patch only partially), the server
//! calls the client's local `/_ctl/apply_share_settings` API synchronously over
//! the existing reverse SSH forward and lets the client apply + report back the
//! authoritative result. The server never mutates the returned descriptor; it
//! only validates it (see `store::apply_share_edit_directly`).
//!
//! Auth is a per-installation symmetric secret (issued at registration),
//! HMAC-SHA256 over a canonical string. This is independent of the client's
//! Ed25519 keypair and does not require the server to hold any private key.

use base64::Engine;
use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::models::{ShareDescriptor, ShareSettingsPatch};

type HmacSha256 = Hmac<Sha256>;

const APPLY_SHARE_SETTINGS_PATH: &str = "/_ctl/apply_share_settings";
const REFRESH_SHARE_USAGE_PATH: &str = "/_ctl/refresh_share_usage";
const PREVIEW_ACCOUNT_RESET_PATH: &str = "/_ctl/preview_account_reset";
const VERIFY_SHARE_ACCOUNT_RECOVERY_PATH: &str = "/_ctl/verify_share_account_recovery";
const PREPARE_CLIENT_SUBDOMAIN_ADOPTION_PATH: &str = "/_ctl/client-subdomain-adoption/prepare";
const COMMIT_CLIENT_SUBDOMAIN_ADOPTION_PATH: &str = "/_ctl/client-subdomain-adoption/commit";
const ABORT_CLIENT_SUBDOMAIN_ADOPTION_PATH: &str = "/_ctl/client-subdomain-adoption/abort";
const CLIENT_LOG_TAIL_PATH: &str = "/_ctl/logs/tail";
const CTL_TIMEOUT: Duration = Duration::from_secs(3);
const CLIENT_LOG_RESPONSE_MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ApplyShareSettingsBody<'a> {
    share_id: &'a str,
    patch: &'a ShareSettingsPatch,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyShareSettingsReply {
    #[serde(default)]
    ok: bool,
    share: Option<ShareDescriptor>,
    #[serde(default)]
    settings_receipt: Option<crate::models::ShareSettingsReceipt>,
    #[serde(flatten)]
    quota_result: QuotaConversionResult,
}
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaConversionResult {
    #[serde(default)]
    pub quota_conversions: Vec<serde_json::Value>,
    #[serde(default)]
    pub value_quota_statuses: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ControlErrorReply {
    error: Option<String>,
    code: Option<String>,
    retryable: Option<bool>,
    details: Option<ControlErrorDetails>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ControlErrorDetails {
    current_config_revision: Option<u64>,
    current_share: Option<ShareDescriptor>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RefreshShareUsageBody<'a> {
    share_id: &'a str,
    app: Option<&'a str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyShareAccountRecoveryBody<'a> {
    share_id: &'a str,
    app: &'a str,
    expected_provider_id: &'a str,
    timeout_ms: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyShareAccountRecoveryReply {
    #[serde(default)]
    pub ok: bool,
    pub outcome: String,
    pub provider_id: String,
    pub previous_until: Option<i64>,
    pub current_until: Option<i64>,
    pub upstream_status: Option<u16>,
    pub message: String,
    pub tested_at: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PrepareClientSubdomainAdoptionBody<'a> {
    takeover_id: &'a str,
    from_subdomain: &'a str,
    to_subdomain: &'a str,
    activate_at_ms: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClientSubdomainAdoptionIdBody<'a> {
    takeover_id: &'a str,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientSubdomainAdoptionReply {
    #[serde(default)]
    pub ok: bool,
    pub takeover_id: String,
    pub status: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AbortClientSubdomainAdoptionReply {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    aborted: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshShareUsageItem {
    pub app: String,
    pub provider_id: Option<String>,
    pub provider_name: Option<String>,
    pub auth_provider: Option<String>,
    #[serde(default)]
    pub refreshed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshShareUsageReply {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub refreshed: Vec<RefreshShareUsageItem>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientLogTailReply {
    #[serde(default)]
    pub ok: bool,
    pub lines: usize,
    pub truncated: bool,
    pub content: String,
}

/// Why a control RPC did not produce an authoritative result. The caller maps
/// `Unreachable`/`Timeout` to the async fallback (pending edit + SSE) and maps
/// `Rejected`/`Malformed` to a hard error surfaced to the dashboard.
#[derive(Debug)]
pub enum CtlError {
    /// Could not establish a connection to the client's tunnel backend.
    Unreachable(String),
    /// Connected but the client did not answer within the deadline.
    Timeout,
    /// Client answered with a non-success HTTP status.
    Rejected {
        status: u16,
        body: String,
        message: Option<String>,
        code: Option<String>,
        retryable: Option<bool>,
        current_config_revision: Option<u64>,
        current_share: Option<Box<ShareDescriptor>>,
    },
    /// Client answered 2xx but the payload was missing/!ok/unparseable.
    Malformed(String),
}

impl std::fmt::Display for CtlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CtlError::Unreachable(msg) => write!(f, "control client unreachable: {msg}"),
            CtlError::Timeout => write!(f, "control client timed out"),
            CtlError::Rejected { status, body, .. } => {
                write!(f, "control client rejected ({status}): {body}")
            }
            CtlError::Malformed(msg) => write!(f, "control client malformed reply: {msg}"),
        }
    }
}

/// Market control paths report a non-success status as `Malformed` with this
/// prefix; `CtlError::http_status` reads it back.
const MARKET_HTTP_STATUS_PREFIX: &str = "Client returned HTTP ";

impl CtlError {
    /// The Client's HTTP status, for `Rejected` replies and for the market
    /// control paths, which carry it in a `Malformed` message.
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::Rejected { status, .. } => Some(*status),
            Self::Malformed(message) => message
                .strip_prefix(MARKET_HTTP_STATUS_PREFIX)?
                .parse()
                .ok(),
            _ => None,
        }
    }

    /// True when the failure is a transport problem (offline/timeout) and the
    /// caller should fall back to the async pending-edit path rather than
    /// failing the dashboard request.
    pub fn is_transport(&self) -> bool {
        matches!(self, CtlError::Unreachable(_) | CtlError::Timeout)
    }

    pub fn error_code(&self) -> Option<&str> {
        match self {
            Self::Rejected { code, .. } => code.as_deref(),
            _ => None,
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Rejected {
                retryable: Some(true),
                ..
            }
        )
    }

    pub fn current_config_revision(&self) -> Option<u64> {
        match self {
            Self::Rejected {
                current_config_revision,
                ..
            } => *current_config_revision,
            _ => None,
        }
    }

    pub fn current_share(&self) -> Option<&ShareDescriptor> {
        match self {
            Self::Rejected { current_share, .. } => current_share.as_deref(),
            _ => None,
        }
    }

    pub fn client_message(&self) -> String {
        match self {
            Self::Rejected { body, message, .. } => message.clone().unwrap_or_else(|| body.clone()),
            _ => self.to_string(),
        }
    }
}

/// Canonical string signed by both sides:
/// `METHOD\nPATH\n<body>\n<timestamp_ms>\n<nonce>`
fn signature(path: &str, secret: &str, body: &str, timestamp_ms: i64, nonce: &str) -> String {
    signature_for_method("POST", path, secret, body.as_bytes(), timestamp_ms, nonce)
}

fn signature_for_method(
    method: &str,
    path: &str,
    secret: &str,
    body: &[u8],
    timestamp_ms: i64,
    nonce: &str,
) -> String {
    base64::engine::general_purpose::STANDARD.encode(signature_bytes_for_method(
        method,
        path,
        secret,
        body,
        timestamp_ms,
        nonce,
    ))
}

fn signature_bytes_for_method(
    method: &str,
    path: &str,
    secret: &str,
    body: &[u8],
    timestamp_ms: i64,
    nonce: &str,
) -> Vec<u8> {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any size");
    mac.update(method.as_bytes());
    mac.update(b"\n");
    mac.update(path.as_bytes());
    mac.update(b"\n");
    mac.update(body);
    mac.update(b"\n");
    mac.update(timestamp_ms.to_string().as_bytes());
    mac.update(b"\n");
    mac.update(nonce.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

const SIGNATURE_WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_PENDING_GETS: usize = 10_000;

#[derive(Clone, Copy)]
pub(crate) struct ControlTime {
    pub wall_ms: i64,
    pub monotonic: Instant,
}

impl ControlTime {
    pub(crate) fn now() -> Self {
        Self {
            wall_ms: chrono::Utc::now().timestamp_millis(),
            monotonic: Instant::now(),
        }
    }
}

/// Shared by the sending and receiving sides of this Router's public tunnel GETs.
#[derive(Default)]
pub(crate) struct TunnelGets(Mutex<PendingGets>);

#[derive(Default)]
struct PendingGets {
    by_nonce: hashlink::LinkedHashMap<String, (Instant, String)>,
    last_warning: Option<Instant>,
}

impl TunnelGets {
    fn pending(&self, now: Instant) -> std::sync::MutexGuard<'_, PendingGets> {
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while pending
            .by_nonce
            .front()
            .is_some_and(|(_, (sent, _))| now.saturating_duration_since(*sent) > SIGNATURE_WINDOW)
        {
            pending.by_nonce.pop_front();
        }
        pending
    }

    pub(crate) fn authorize(
        &self,
        request: reqwest::RequestBuilder,
        path: &str,
        installation: &str,
        secret: &str,
        now: ControlTime,
    ) -> reqwest::RequestBuilder {
        let nonce = uuid::Uuid::new_v4().to_string();
        let signed = sign_control_request(
            request,
            "GET",
            path,
            installation,
            secret,
            &[],
            now.wall_ms,
            &nonce,
        );
        let mut pending = self.pending(now.monotonic);
        let mut warn = false;
        if pending.by_nonce.len() >= MAX_PENDING_GETS {
            pending.by_nonce.pop_front();
            if pending.last_warning.is_none_or(|last| {
                now.monotonic.saturating_duration_since(last) >= Duration::from_secs(60)
            }) {
                pending.last_warning = Some(now.monotonic);
                warn = true;
            }
        }
        pending
            .by_nonce
            .insert(nonce, (now.monotonic, installation.to_owned()));
        drop(pending);
        if warn {
            tracing::warn!("pending tunnel GET limit reached, evicted oldest nonce");
        }
        signed
    }

    pub(crate) fn take(&self, installation: &str, nonce: &str, now: Instant) -> bool {
        let mut pending = self.pending(now);
        let Some((sent, owner)) = pending.by_nonce.get(nonce) else {
            return false;
        };
        // Concurrent signers can acquire the lock out of timestamp order.
        if owner != installation {
            return false;
        }
        let expired = now.saturating_duration_since(*sent) > SIGNATURE_WINDOW;
        pending.by_nonce.remove(nonce);
        !expired
    }
}

pub(crate) fn verify_control_request_signature(
    method: &str,
    path: &str,
    control_secret: &str,
    body: &[u8],
    timestamp_ms: i64,
    nonce: &str,
    provided_signature: &str,
    now_ms: i64,
) -> bool {
    if nonce.trim().is_empty()
        || now_ms.abs_diff(timestamp_ms) > SIGNATURE_WINDOW.as_millis() as u64
    {
        return false;
    }
    let Ok(provided) = base64::engine::general_purpose::STANDARD.decode(provided_signature) else {
        return false;
    };
    let expected =
        signature_bytes_for_method(method, path, control_secret, body, timestamp_ms, nonce);
    constant_time_eq(&expected, &provided)
}

pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    let compared_len = left.len().max(right.len());
    for index in 0..compared_len {
        let left_byte = left.get(index).copied().unwrap_or_default();
        let right_byte = right.get(index).copied().unwrap_or_default();
        difference |= usize::from(left_byte ^ right_byte);
    }
    difference == 0
}

pub(crate) fn authorize_control_request(
    request: reqwest::RequestBuilder,
    method: &str,
    path: &str,
    installation_id: &str,
    control_secret: &str,
    body: &[u8],
) -> reqwest::RequestBuilder {
    sign_control_request(
        request,
        method,
        path,
        installation_id,
        control_secret,
        body,
        chrono::Utc::now().timestamp_millis(),
        &uuid::Uuid::new_v4().to_string(),
    )
}

fn sign_control_request(
    request: reqwest::RequestBuilder,
    method: &str,
    path: &str,
    installation_id: &str,
    control_secret: &str,
    body: &[u8],
    timestamp_ms: i64,
    nonce: &str,
) -> reqwest::RequestBuilder {
    let signature = signature_for_method(method, path, control_secret, body, timestamp_ms, nonce);
    request
        .header("x-ctl-installation-id", installation_id)
        .header("x-ctl-timestamp-ms", timestamp_ms.to_string())
        .header("x-ctl-nonce", nonce)
        .header("x-ctl-signature", signature)
}

pub(crate) async fn post_control<T: serde::de::DeserializeOwned>(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    path: &str,
    body: String,
) -> Result<T, CtlError> {
    post_control_with_timeout(
        backend,
        installation_id,
        control_secret,
        path,
        body,
        CTL_TIMEOUT,
    )
    .await
}

pub async fn preview_account_reset(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    expected_config_revision: u64,
    policies: &std::collections::BTreeMap<String, crate::models::ShareUserPolicy>,
) -> Result<serde_json::Value, CtlError> {
    post_control(backend, installation_id, control_secret, PREVIEW_ACCOUNT_RESET_PATH,
        serde_json::json!({"shareId":share_id,"expectedConfigRevision":expected_config_revision,"policies":policies}).to_string()).await
}
pub async fn preview_value_quota(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    expected_config_revision: u64,
    policies: &std::collections::BTreeMap<String, crate::models::ShareUserPolicy>,
) -> Result<serde_json::Value, CtlError> {
    post_control(backend,installation_id,control_secret,"/_ctl/preview_value_quota",
        serde_json::json!({"shareId":share_id,"expectedConfigRevision":expected_config_revision,"policies":policies}).to_string()).await
}
pub async fn prepare_quota_history(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    expected_config_revision: u64,
    emails: &[String],
    restart: bool,
) -> Result<serde_json::Value, CtlError> {
    post_control(backend,installation_id,control_secret,"/_ctl/prepare_quota_history",
        serde_json::json!({"shareId":share_id,"expectedConfigRevision":expected_config_revision,"emails":emails,"restart":restart}).to_string()).await
}

pub async fn edit_value_usage(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    expected_config_revision: u64,
    actor: &str,
    edits: &std::collections::BTreeMap<String, crate::share_value_pricing::ValueUsageEdit>,
) -> Result<serde_json::Value, CtlError> {
    post_control(backend,installation_id,control_secret,"/_ctl/edit_value_usage",
        serde_json::json!({"shareId":share_id,"expectedConfigRevision":expected_config_revision,"actor":actor,"edits":edits}).to_string()).await
}

pub(crate) async fn post_control_with_timeout<T: serde::de::DeserializeOwned>(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    path: &str,
    body: String,
    timeout: Duration,
) -> Result<T, CtlError> {
    let timestamp_ms = chrono::Utc::now().timestamp_millis();
    let nonce = uuid::Uuid::new_v4().to_string();
    let sig = signature(path, control_secret, &body, timestamp_ms, &nonce);

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|e| CtlError::Unreachable(format!("build http client failed: {e}")))?;

    let url = format!("http://{backend}{path}");
    let resp = client
        .post(&url)
        .header("content-type", "application/json")
        .header("x-ctl-installation-id", installation_id)
        .header("x-ctl-timestamp-ms", timestamp_ms.to_string())
        .header("x-ctl-nonce", &nonce)
        .header("x-ctl-signature", sig)
        .body(body)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                CtlError::Timeout
            } else {
                CtlError::Unreachable(e.to_string())
            }
        })?;

    let status = resp.status();
    if path.starts_with("/_ctl/market/") {
        if !status.is_success() {
            return Err(CtlError::Malformed(format!(
                "{MARKET_HTTP_STATUS_PREFIX}{}",
                status.as_u16()
            )));
        }
        let body = read_bounded_body(resp, 512 * 1024)
            .await
            .map_err(CtlError::Malformed)?;
        return serde_json::from_slice(&body).map_err(|e| CtlError::Malformed(e.to_string()));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let structured = serde_json::from_str::<ControlErrorReply>(&body).ok();
        let current_config_revision = structured
            .as_ref()
            .and_then(|reply| reply.details.as_ref())
            .and_then(|details| details.current_config_revision);
        let current_share = structured
            .as_ref()
            .and_then(|reply| reply.details.as_ref())
            .and_then(|details| details.current_share.clone())
            .map(Box::new);
        return Err(CtlError::Rejected {
            status: status.as_u16(),
            body: body
                .chars()
                .take(
                    if structured.as_ref().and_then(|reply| reply.code.as_deref())
                        == Some("QUOTA_CYCLE_CONFLICT")
                    {
                        8192
                    } else {
                        500
                    },
                )
                .collect(),
            message: structured.as_ref().and_then(|reply| reply.error.clone()),
            code: structured.as_ref().and_then(|reply| reply.code.clone()),
            retryable: structured.as_ref().and_then(|reply| reply.retryable),
            current_config_revision,
            current_share,
        });
    }
    resp.json()
        .await
        .map_err(|e| CtlError::Malformed(e.to_string()))
}

pub(crate) async fn read_bounded_body(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let oversized = || format!("response exceeds {limit} bytes");
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return Err(oversized());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if chunk.len() > limit - bytes.len() {
            return Err(oversized());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn verify_share_account_recovery(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    app: &str,
    expected_provider_id: &str,
) -> Result<VerifyShareAccountRecoveryReply, CtlError> {
    let timeout_ms = 30_000;
    let body = serde_json::to_string(&VerifyShareAccountRecoveryBody {
        share_id,
        app,
        expected_provider_id,
        timeout_ms,
    })
    .map_err(|error| CtlError::Malformed(format!("serialize control body failed: {error}")))?;
    post_control_with_timeout(
        backend,
        installation_id,
        control_secret,
        VERIFY_SHARE_ACCOUNT_RECOVERY_PATH,
        body,
        Duration::from_secs(35),
    )
    .await
}

type AppliedSettings = Result<
    (
        ShareDescriptor,
        Option<crate::models::ShareSettingsReceipt>,
        QuotaConversionResult,
    ),
    CtlError,
>;

/// Synchronously ask the installation behind `backend` (a `host:port` tunnel
/// target) to apply `patch` to `share_id`, returning the descriptor the client
/// actually wrote. `backend` comes from `RouteEntry::route_target()`.
pub fn apply_share_settings<'a>(
    backend: &'a str,
    installation_id: &'a str,
    control_secret: &'a str,
    share_id: &'a str,
    patch: &'a ShareSettingsPatch,
) -> futures_util::future::BoxFuture<'a, AppliedSettings> {
    Box::pin(apply_share_settings_unboxed(
        backend,
        installation_id,
        control_secret,
        share_id,
        patch,
    ))
}

pub(crate) async fn apply_share_settings_unboxed(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    patch: &ShareSettingsPatch,
) -> AppliedSettings {
    let body = serde_json::to_string(&ApplyShareSettingsBody { share_id, patch })
        .map_err(|e| CtlError::Malformed(format!("serialize control body failed: {e}")))?;
    let reply: ApplyShareSettingsReply = post_control(
        backend,
        installation_id,
        control_secret,
        APPLY_SHARE_SETTINGS_PATH,
        body,
    )
    .await?;
    if !reply.ok {
        return Err(CtlError::Malformed("client replied ok=false".into()));
    }
    let share = reply
        .share
        .ok_or_else(|| CtlError::Malformed("client reply missing share".into()))?;
    Ok((share, reply.settings_receipt, reply.quota_result))
}

pub async fn refresh_share_usage(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    share_id: &str,
    app: Option<&str>,
) -> Result<RefreshShareUsageReply, CtlError> {
    let body = serde_json::to_string(&RefreshShareUsageBody { share_id, app })
        .map_err(|e| CtlError::Malformed(format!("serialize control body failed: {e}")))?;
    let reply: RefreshShareUsageReply = post_control(
        backend,
        installation_id,
        control_secret,
        REFRESH_SHARE_USAGE_PATH,
        body,
    )
    .await?;
    if !reply.ok {
        return Err(CtlError::Malformed("client replied ok=false".into()));
    }
    Ok(reply)
}

pub async fn prepare_client_subdomain_adoption(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    takeover_id: &str,
    from_subdomain: &str,
    to_subdomain: &str,
    activate_at_ms: i64,
) -> Result<ClientSubdomainAdoptionReply, CtlError> {
    let body = serde_json::to_string(&PrepareClientSubdomainAdoptionBody {
        takeover_id,
        from_subdomain,
        to_subdomain,
        activate_at_ms,
    })
    .map_err(|error| CtlError::Malformed(format!("serialize control body failed: {error}")))?;
    let reply: ClientSubdomainAdoptionReply = post_control(
        backend,
        installation_id,
        control_secret,
        PREPARE_CLIENT_SUBDOMAIN_ADOPTION_PATH,
        body,
    )
    .await?;
    if !reply.ok
        || reply.takeover_id != takeover_id
        || !matches!(reply.status.as_str(), "prepared" | "committed")
    {
        return Err(CtlError::Malformed(
            "Client subdomain adoption prepare was not acknowledged".into(),
        ));
    }
    Ok(reply)
}

pub async fn commit_client_subdomain_adoption(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    takeover_id: &str,
) -> Result<ClientSubdomainAdoptionReply, CtlError> {
    let body = serde_json::to_string(&ClientSubdomainAdoptionIdBody { takeover_id })
        .map_err(|error| CtlError::Malformed(format!("serialize control body failed: {error}")))?;
    let reply: ClientSubdomainAdoptionReply = post_control(
        backend,
        installation_id,
        control_secret,
        COMMIT_CLIENT_SUBDOMAIN_ADOPTION_PATH,
        body,
    )
    .await?;
    if !reply.ok || reply.takeover_id != takeover_id || reply.status != "committed" {
        return Err(CtlError::Malformed(
            "Client subdomain adoption commit was not acknowledged".into(),
        ));
    }
    Ok(reply)
}

pub async fn abort_client_subdomain_adoption(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    takeover_id: &str,
) -> Result<bool, CtlError> {
    let body = serde_json::to_string(&ClientSubdomainAdoptionIdBody { takeover_id })
        .map_err(|error| CtlError::Malformed(format!("serialize control body failed: {error}")))?;
    let reply: AbortClientSubdomainAdoptionReply = post_control(
        backend,
        installation_id,
        control_secret,
        ABORT_CLIENT_SUBDOMAIN_ADOPTION_PATH,
        body,
    )
    .await?;
    if !reply.ok {
        return Err(CtlError::Malformed(
            "Client subdomain adoption abort was not acknowledged".into(),
        ));
    }
    Ok(reply.aborted)
}

pub async fn fetch_client_log_tail(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    lines: usize,
) -> Result<ClientLogTailReply, CtlError> {
    let path = format!("{CLIENT_LOG_TAIL_PATH}?lines={}", lines.clamp(1, 100));
    let client = reqwest::Client::builder()
        .timeout(CTL_TIMEOUT)
        .build()
        .map_err(|error| CtlError::Unreachable(format!("build http client failed: {error}")))?;
    let request = authorize_control_request(
        client.get(format!("http://{backend}{path}")),
        "GET",
        &path,
        installation_id,
        control_secret,
        &[],
    );
    let response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            CtlError::Timeout
        } else {
            CtlError::Unreachable(error.to_string())
        }
    })?;
    let status = response.status();
    let body = read_bounded_client_log_body(response).await?;
    if !status.is_success() {
        let structured = serde_json::from_slice::<ControlErrorReply>(&body).ok();
        return Err(CtlError::Rejected {
            status: status.as_u16(),
            body: String::from_utf8_lossy(&body).chars().take(500).collect(),
            message: structured.as_ref().and_then(|reply| reply.error.clone()),
            code: structured.as_ref().and_then(|reply| reply.code.clone()),
            retryable: structured.as_ref().and_then(|reply| reply.retryable),
            current_config_revision: None,
            current_share: None,
        });
    }
    let reply = serde_json::from_slice::<ClientLogTailReply>(&body)
        .map_err(|error| CtlError::Malformed(error.to_string()))?;
    if !reply.ok {
        return Err(CtlError::Malformed("client replied ok=false".into()));
    }
    Ok(reply)
}

async fn read_bounded_client_log_body(response: reqwest::Response) -> Result<Vec<u8>, CtlError> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            if error.is_timeout() {
                CtlError::Timeout
            } else {
                CtlError::Unreachable(error.to_string())
            }
        })?;
        if body.len().saturating_add(chunk.len()) > CLIENT_LOG_RESPONSE_MAX_BYTES {
            return Err(CtlError::Malformed(format!(
                "Client log response exceeds {CLIENT_LOG_RESPONSE_MAX_BYTES} bytes"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_stable_and_key_sensitive() {
        let body = r#"{"shareId":"s1","patch":{"ownerEmail":"a@b.com"}}"#;
        let a = signature(
            APPLY_SHARE_SETTINGS_PATH,
            "secret-1",
            body,
            1700000000000,
            "nonce-1",
        );
        let b = signature(
            APPLY_SHARE_SETTINGS_PATH,
            "secret-1",
            body,
            1700000000000,
            "nonce-1",
        );
        assert_eq!(a, b, "same inputs must produce same signature");
        let c = signature(
            APPLY_SHARE_SETTINGS_PATH,
            "secret-2",
            body,
            1700000000000,
            "nonce-1",
        );
        assert_ne!(a, c, "different secret must change signature");
        let d = signature(
            APPLY_SHARE_SETTINGS_PATH,
            "secret-1",
            body,
            1700000000001,
            "nonce-1",
        );
        assert_ne!(a, d, "different timestamp must change signature");
        let e = signature(
            APPLY_SHARE_SETTINGS_PATH,
            "secret-1",
            body,
            1700000000000,
            "nonce-2",
        );
        assert_ne!(a, e, "different nonce must change signature");
        let f = signature(
            REFRESH_SHARE_USAGE_PATH,
            "secret-1",
            body,
            1700000000000,
            "nonce-1",
        );
        assert_ne!(a, f, "different path must change signature");

        let get = signature_for_method(
            "GET",
            APPLY_SHARE_SETTINGS_PATH,
            "secret-1",
            body.as_bytes(),
            1700000000000,
            "nonce-1",
        );
        assert_ne!(a, get, "different method must change signature");
    }

    #[test]
    fn authorized_get_binds_method_path_and_query() {
        let request = authorize_control_request(
            reqwest::Client::new().get("http://127.0.0.1/internal?shareId=share-a"),
            "GET",
            "/internal?shareId=share-a",
            "inst-a",
            "secret-a",
            &[],
        )
        .build()
        .unwrap();
        let timestamp_ms = request.headers()["x-ctl-timestamp-ms"]
            .to_str()
            .unwrap()
            .parse::<i64>()
            .unwrap();
        let nonce = request.headers()["x-ctl-nonce"].to_str().unwrap();
        let expected = signature_for_method(
            "GET",
            "/internal?shareId=share-a",
            "secret-a",
            &[],
            timestamp_ms,
            nonce,
        );

        assert_eq!(request.headers()["x-ctl-installation-id"], "inst-a");
        assert_eq!(request.headers()["x-ctl-signature"], expected);
        assert_ne!(
            expected,
            signature_for_method(
                "GET",
                "/internal?shareId=share-b",
                "secret-a",
                &[],
                timestamp_ms,
                nonce,
            )
        );
    }

    #[test]
    fn log_line_limit_is_part_of_control_signature() {
        let signature_10 = signature_for_method(
            "GET",
            "/_ctl/logs/tail?lines=10",
            "secret-a",
            &[],
            1_700_000_000_000,
            "nonce-a",
        );
        let signature_100 = signature_for_method(
            "GET",
            "/_ctl/logs/tail?lines=100",
            "secret-a",
            &[],
            1_700_000_000_000,
            "nonce-a",
        );
        assert_ne!(signature_10, signature_100);
    }

    #[test]
    fn verifier_rejects_tampering_and_stale_requests() {
        let now_ms = 1_700_000_000_000;
        let signature = signature_for_method(
            "GET",
            "/_share-router/request-logs?shareId=share-a",
            "secret-a",
            &[],
            now_ms,
            "nonce-a",
        );
        assert!(verify_control_request_signature(
            "GET",
            "/_share-router/request-logs?shareId=share-a",
            "secret-a",
            &[],
            now_ms,
            "nonce-a",
            &signature,
            now_ms,
        ));
        assert!(!verify_control_request_signature(
            "GET",
            "/_share-router/request-logs?shareId=share-b",
            "secret-a",
            &[],
            now_ms,
            "nonce-a",
            &signature,
            now_ms,
        ));
        assert!(!verify_control_request_signature(
            "GET",
            "/_share-router/request-logs?shareId=share-a",
            "secret-a",
            &[],
            now_ms,
            "nonce-a",
            &signature,
            now_ms + 5 * 60 * 1_000 + 1,
        ));
    }

    fn registered_get(gets: &TunnelGets, path: &str, time: ControlTime) -> reqwest::Request {
        gets.authorize(
            reqwest::Client::new().get(format!("http://router.test{path}")),
            path,
            "inst-a",
            "secret-a",
            time,
        )
        .build()
        .unwrap()
    }

    fn request_nonce(request: &reqwest::Request) -> String {
        request.headers()["x-ctl-nonce"]
            .to_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn tunnel_get_nonces_are_single_use_and_expire_on_monotonic_time() {
        let gets = TunnelGets::default();
        let base = Instant::now();
        let sent = ControlTime {
            wall_ms: 1_700_000_000_000,
            monotonic: base,
        };
        let path = "/_share-router/health";
        let request = registered_get(&gets, path, sent);
        let nonce = request_nonce(&request);
        assert!(gets.take("inst-a", &nonce, base + Duration::from_millis(1)));
        assert!(!gets.take("inst-a", &nonce, base + Duration::from_millis(2)));
        assert!(!gets.take("inst-a", "not-registered", base));

        let expired = registered_get(&gets, path, sent);
        let expired_nonce = request_nonce(&expired);
        let expired_at = base + SIGNATURE_WINDOW + Duration::from_millis(1);
        assert!(!gets.take("inst-a", &expired_nonce, expired_at));
        assert!(
            gets.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .by_nonce
                .is_empty()
        );
    }

    #[test]
    fn tunnel_get_nonce_take_is_atomic_across_threads() {
        let gets = std::sync::Arc::new(TunnelGets::default());
        let time = ControlTime::now();
        let request = registered_get(&gets, "/_share-router/health", time);
        let nonce = request_nonce(&request);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let mut threads = Vec::new();
            for _ in 0..2 {
                let gets = gets.clone();
                let barrier = barrier.clone();
                let nonce = nonce.clone();
                threads.push(scope.spawn(move || {
                    barrier.wait();
                    gets.take("inst-a", &nonce, time.monotonic)
                }));
            }
            let successes = threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .filter(|passed| *passed)
                .count();
            assert_eq!(successes, 1);
        });
    }

    #[test]
    fn tunnel_get_nonce_limit_evicts_only_the_oldest_entry() {
        let gets = TunnelGets::default();
        let time = ControlTime {
            wall_ms: 1_700_000_000_000,
            monotonic: Instant::now(),
        };
        let path = "/_share-router/health";
        let mut nonces = Vec::new();
        for _ in 0..MAX_PENDING_GETS {
            nonces.push(request_nonce(&registered_get(&gets, path, time)));
        }
        let newest = request_nonce(&registered_get(&gets, path, time));

        assert!(!gets.take("inst-a", &nonces[0], time.monotonic));
        assert!(gets.take("inst-a", &nonces[1], time.monotonic));
        assert!(gets.take("inst-a", &newest, time.monotonic));
    }

    #[test]
    fn poisoned_tunnel_get_nonce_lock_recovers() {
        let gets = std::sync::Arc::new(TunnelGets::default());
        let poisoned = gets.clone();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = poisoned.0.lock().unwrap();
            panic!("fixture");
        }));
        assert!(panic.is_err());

        let time = ControlTime::now();
        let request = registered_get(&gets, "/_share-router/health", time);
        let nonce = request_nonce(&request);
        assert!(gets.take("inst-a", &nonce, time.monotonic));
    }

    #[test]
    fn constant_time_comparison_rejects_length_and_content_changes() {
        assert!(constant_time_eq(b"same-value", b"same-value"));
        assert!(!constant_time_eq(b"same-value", b"same-valuE"));
        assert!(!constant_time_eq(b"same-value", b"same-value-longer"));
    }

    #[test]
    fn transport_errors_fall_back_others_do_not() {
        assert!(CtlError::Timeout.is_transport());
        assert!(CtlError::Unreachable("x".into()).is_transport());
        assert!(
            !CtlError::Rejected {
                status: 422,
                body: "x".into(),
                message: None,
                code: None,
                retryable: Some(false),
                current_config_revision: None,
                current_share: None,
            }
            .is_transport()
        );
        assert!(!CtlError::Malformed("x".into()).is_transport());
    }

    #[test]
    fn rejected_client_message_survives_a_truncated_structured_body() {
        let error = CtlError::Rejected {
            status: 409,
            body: "{\"error\":\"truncated".into(),
            message: Some("authoritative revision conflict".into()),
            code: Some("tokenswitch_share_revision_conflict".into()),
            retryable: Some(true),
            current_config_revision: None,
            current_share: None,
        };

        assert_eq!(error.client_message(), "authoritative revision conflict");
    }
}

pub async fn preview_share_capabilities(
    backend: &str,
    installation_id: &str,
    control_secret: &str,
    input: serde_json::Value,
) -> Result<serde_json::Value, CtlError> {
    post_control(
        backend,
        installation_id,
        control_secret,
        "/_ctl/preview_share_capabilities",
        input.to_string(),
    )
    .await
}
