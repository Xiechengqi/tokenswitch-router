//! Optional Router passwords. All credential mutations share one versioned
//! transaction. Password changes require a real login session, not API keys.
use super::*;
use argon2::{
    Argon2, Params as ArgonParams, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use axum::http::StatusCode;
use serde::Deserialize;
use std::sync::OnceLock;
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

mod notice_crypto;
use notice_crypto::{NoticeCipher, SEALED_PREFIX};

pub(crate) const PASSWORD_POLICY_HINT: &str = "Use 6–128 characters without control characters.";
const MAX_PASSWORD_BYTES: usize = 512;
#[cfg(test)]
pub(crate) static HASH_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordState {
    pub has_password: bool,
    #[serde(default = "require_proof")]
    pub proof_required: bool,
    pub version: i64,
    pub login_event_id: Option<String>,
}

fn require_proof() -> bool {
    true
}

// Deliberately no Debug: request bodies contain credentials.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PasswordLoginRequest {
    pub email: String,
    pub password: Zeroizing<String>,
    pub auth_device_id: String,
    pub timestamp_ms: i64,
    pub nonce: String,
    pub signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PasswordUpdateRequest {
    pub new_password: Zeroizing<String>,
    pub expected_version: i64,
    #[serde(default, deserialize_with = "provided")]
    pub current_password: Option<Zeroizing<String>>,
    #[serde(default, deserialize_with = "provided")]
    pub email_code: Option<Zeroizing<String>>,
    #[serde(default, deserialize_with = "provided")]
    pub auth_device_id: Option<String>,
}

// Omitted proof is allowed for a recent email login. Explicit null is not proof.
fn provided<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PasswordStatus {
    pub user_id: String,
    pub email: String,
    pub status: String,
    pub email_verified: bool,
    pub has_password: bool,
    pub version: i64,
    pub updated_at: Option<String>,
}

pub(crate) fn coded(status: StatusCode, code: &'static str, message: &str) -> AppError {
    AppError::Coded {
        status,
        code,
        message: message.into(),
        details: serde_json::json!({}),
    }
}

pub(crate) fn email_verification_error(error: AppError, status: StatusCode) -> AppError {
    match &error {
        AppError::Unauthorized(message) if message == "invalid verification code" => {
            coded(status, "email_code_invalid", message)
        }
        AppError::Unauthorized(message)
            if message == "verification code expired or not found"
                || (status == StatusCode::FORBIDDEN
                    && message == "authentication source not found") =>
        {
            coded(
                status,
                "email_code_expired",
                "verification code expired or not found",
            )
        }
        AppError::TooManyRequests(message)
            if message == "too many invalid verification attempts" =>
        {
            coded(
                StatusCode::TOO_MANY_REQUESTS,
                "email_code_attempts",
                message,
            )
        }
        _ => error,
    }
}

fn invalid_password() -> AppError {
    coded(
        StatusCode::UNAUTHORIZED,
        "password_invalid",
        "Email or password is incorrect.",
    )
}

pub(crate) fn validate_password(password: &str) -> Result<(), AppError> {
    let chars = password.chars().count();
    if !(6..=128).contains(&chars)
        || password.len() > MAX_PASSWORD_BYTES
        || password.chars().any(char::is_control)
        || password.trim().is_empty()
    {
        return Err(coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            "password_policy",
            PASSWORD_POLICY_HINT,
        ));
    }
    Ok(())
}

fn algorithm() -> Argon2<'static> {
    // Two concurrent jobs cap Argon2 working memory at 128 MiB.
    Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        ArgonParams::new(65_536, 3, 1, None).expect("constant Argon2 parameters"),
    )
}

async fn password_job<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    static JOBS: Semaphore = Semaphore::const_new(2);
    let permit = JOBS.try_acquire().map_err(|_| {
        coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "password_busy",
            "Password authentication is busy. Please retry shortly.",
        )
    })?;
    // Keep the permit even if the caller disconnects: blocking jobs cannot be cancelled.
    let owned = std::sync::Arc::new(permit);
    tokio::task::spawn_blocking(move || {
        let _permit = owned;
        job()
    })
    .await
    .map_err(|_| AppError::Internal("password worker failed".into()))?
}

pub(crate) async fn hash_password(password: Zeroizing<String>) -> Result<String, AppError> {
    validate_password(&password)?;
    password_job(move || {
        algorithm()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map(|v| v.to_string())
            .map_err(|_| AppError::Internal("password hashing failed".into()))
    })
    .await
}

async fn check_password(
    password: Zeroizing<String>,
    hash: Option<String>,
) -> Result<bool, AppError> {
    password_job(move || {
        // Lazily generated once, using the same algorithm and cost as real credentials.
        static DUMMY: OnceLock<String> = OnceLock::new();
        let real = hash.is_some();
        let hash = hash.as_deref().unwrap_or_else(|| {
            DUMMY.get_or_init(|| {
                algorithm()
                    .hash_password(
                        b"not-an-account-password",
                        &SaltString::generate(&mut OsRng),
                    )
                    .expect("constant dummy password")
                    .to_string()
            })
        });
        let parsed = PasswordHash::new(hash)
            .map_err(|_| AppError::Internal("invalid stored password credential".into()))?;
        Ok(algorithm()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
            && real)
    })
    .await
}

/// Verifies a password against a stored credential with the login algorithm
/// and cost. Callers reserve a [`reserve_attempt`] slot first.
pub(crate) async fn verify_password_hash(
    password: Zeroizing<String>,
    hash: String,
) -> Result<bool, AppError> {
    check_password(password, Some(hash)).await
}

pub(crate) fn record_email_login(
    conn: &Connection,
    id: &str,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    conn.execute(
        "UPDATE user_sessions SET auth_method='email', authenticated_at=?2,
        email_authenticated_at=?2, login_event_id=?3 WHERE id=?1",
        params![id, now.to_rfc3339(), Uuid::new_v4().to_string()],
    )
    .map_err(|e| AppError::Internal(format!("record primary authentication failed: {e}")))?;
    Ok(())
}

pub(crate) fn inherit_login(conn: &Connection, from: &str, to: &str) -> Result<(), AppError> {
    conn.execute(
        "UPDATE user_sessions SET
        (auth_method,authenticated_at,email_authenticated_at,login_event_id)=
        (SELECT auth_method,authenticated_at,email_authenticated_at,login_event_id
         FROM user_sessions WHERE id=?1) WHERE id=?2",
        params![from, to],
    )
    .map_err(|e| AppError::Internal(format!("inherit primary authentication failed: {e}")))?;
    browser_accounts::follow_rotation(conn, from, to)
}

pub(crate) fn session_state(conn: &Connection, id: &str) -> Result<PasswordState, AppError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_password_credentials p WHERE p.user_id=s.user_id),
            s.login_event_id,s.auth_version,
            CASE WHEN s.auth_method='email' AND julianday(s.email_authenticated_at)
              BETWEEN julianday('now','-10 minutes') AND julianday('now','+5 seconds')
              THEN 0 ELSE 1 END
            FROM user_sessions s WHERE s.id=?1",
        params![id],
        |r| {
            Ok(PasswordState {
                has_password: r.get(0)?,
                login_event_id: r.get(1)?,
                version: r.get(2)?,
                proof_required: r.get(3)?,
            })
        },
    )
    .map_err(|e| AppError::Internal(format!("read password session state failed: {e}")))
}

pub(crate) fn status(conn: &Connection, email: &str) -> Result<PasswordStatus, AppError> {
    let email = normalize_email(email)?;
    conn.query_row(
        "SELECT u.id,u.email_normalized,u.status,u.email_verified_at IS NOT NULL,
        p.user_id IS NOT NULL,u.auth_version,p.updated_at
        FROM users u LEFT JOIN user_password_credentials p ON p.user_id=u.id
        WHERE u.email_normalized=?1",
        params![email],
        |r| {
            Ok(PasswordStatus {
                user_id: r.get(0)?,
                email: r.get(1)?,
                status: r.get(2)?,
                email_verified: r.get(3)?,
                has_password: r.get(4)?,
                version: r.get(5)?,
                updated_at: r.get(6)?,
            })
        },
    )
    .optional()
    .map_err(|e| AppError::Internal(format!("read password status failed: {e}")))?
    .ok_or_else(|| {
        AppError::NotFound("user not found; password management does not create accounts".into())
    })
}

/// Counts one password check before it runs. The caller settles it with
/// `release_attempt_tx` once the password proved right; every other outcome,
/// a crash included, stays counted against the guessing budgets.
///
/// Settled rows stay for the window under an `ok:` id. They no longer use up
/// guesses, yet they cap how often one account or address can occupy the two
/// hashing workers with a password it knows.
pub(crate) fn reserve_attempt(
    conn: &Connection,
    email: &str,
    source: &str,
    device: &str,
    now: DateTime<Utc>,
) -> Result<String, AppError> {
    let email = hash_token(email);
    let source = hash_token(source);
    let window = Duration::minutes(15);
    let cutoff = (now - window).to_rfc3339();
    // Each full budget frees a slot when its oldest attempt expires. If
    // several are full, the last of those expiries determines Retry-After.
    let oldest: Option<String> = conn
        .query_row(
            "SELECT MAX(oldest) FROM (
            SELECT MIN(created_at) AS oldest FROM auth_password_attempts
                WHERE email_hash=?1 AND source_hash=?2 AND created_at>?4 AND id NOT LIKE 'ok:%' HAVING COUNT(*)>=10
            UNION ALL SELECT MIN(created_at) FROM auth_password_attempts
                WHERE email_hash=?1 AND created_at>?4 AND id NOT LIKE 'ok:%' HAVING COUNT(*)>=100
            UNION ALL SELECT MIN(created_at) FROM auth_password_attempts
                WHERE source_hash=?2 AND created_at>?4 AND id NOT LIKE 'ok:%' HAVING COUNT(*)>=60
            UNION ALL SELECT MIN(created_at) FROM auth_password_attempts
                WHERE device_id=?3 AND created_at>?4 AND id NOT LIKE 'ok:%' HAVING COUNT(*)>=20
            UNION ALL SELECT MIN(created_at) FROM auth_password_attempts
                WHERE created_at>?4 AND id NOT LIKE 'ok:%' HAVING COUNT(*)>=2000
            UNION ALL SELECT MIN(created_at) FROM auth_password_attempts
                WHERE email_hash=?1 AND created_at>?4 HAVING COUNT(*)>=200
            UNION ALL SELECT MIN(created_at) FROM auth_password_attempts
                WHERE source_hash=?2 AND created_at>?4 HAVING COUNT(*)>=400
        )",
            params![email, source, device, cutoff],
            |r| r.get(0),
        )
        .map_err(|e| AppError::Internal(format!("read password attempt limits failed: {e}")))?;
    if let Some(oldest) = oldest {
        let start = DateTime::parse_from_rfc3339(&oldest)
            .map_err(|_| AppError::Internal("invalid password attempt time".into()))?;
        let retry_after_secs = (window.num_seconds()
            - now.signed_duration_since(start).num_seconds())
        .clamp(1, window.num_seconds());
        return Err(AppError::Coded {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "PASSWORD_RATE_LIMITED",
            message: "Too many password attempts. Try again later or use an email code.".into(),
            details: serde_json::json!({"retryAfterSeconds": retry_after_secs}),
        });
    }
    conn.execute(
        "DELETE FROM auth_password_attempts WHERE created_at<=?1",
        params![cutoff],
    )
    .map_err(|e| AppError::Internal(format!("prune password attempts failed: {e}")))?;
    let id = Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO auth_password_attempts VALUES(?1,?2,?3,?4,?5)",
        params![id, email, source, device, now.to_rfc3339()],
    )
    .map_err(|e| AppError::Internal(format!("record password attempt failed: {e}")))?;
    Ok(id)
}

/// Only the transaction recording a successful authentication may release its slot.
pub(crate) fn release_attempt_tx(conn: &Connection, id: &str) -> Result<(), AppError> {
    conn.execute(
        "UPDATE auth_password_attempts SET id='ok:'||id WHERE id=?1",
        params![id],
    )?;
    Ok(())
}

fn password_changed() -> AppError {
    coded(
        StatusCode::CONFLICT,
        "password_changed",
        "Password changed elsewhere. Reload and retry.",
    )
}

fn missing_proof() -> AppError {
    coded(
        StatusCode::FORBIDDEN,
        "password_proof_required",
        "修改密码前要先验证旧密码或邮箱验证码，请刷新页面后重试。 Verify your current password or an email code first. Reload the page and try again.",
    )
}

/// Caller owns an immediate transaction. Also used by the offline rescue CLI.
pub(crate) fn replace_tx(
    conn: &Connection,
    email: &str,
    hash: &str,
    expected: i64,
    source: &str,
    actor: &str,
    event: &str,
    now: DateTime<Utc>,
) -> Result<PasswordStatus, AppError> {
    let user = status(conn, email)?;
    if user.version != expected {
        return Err(password_changed());
    }
    let updated = conn
        .execute(
            "UPDATE users SET auth_version=auth_version+1 WHERE id=?1 AND auth_version=?2",
            params![user.user_id, expected],
        )
        .map_err(|e| AppError::Internal(format!("advance authentication version failed: {e}")))?;
    if updated != 1 {
        return Err(password_changed());
    }
    conn.execute("INSERT INTO user_password_credentials(user_id,password_hash,updated_at) VALUES(?1,?2,?3)
        ON CONFLICT(user_id) DO UPDATE SET password_hash=excluded.password_hash,updated_at=excluded.updated_at",
        params![user.user_id,hash,now.to_rfc3339()])
        .map_err(|e| AppError::Internal(format!("replace password failed: {e}")))?;
    conn.execute(
        "UPDATE user_sessions SET revoked_at=COALESCE(revoked_at,?2),rotated_at=NULL WHERE user_id=?1",
        params![user.user_id, now.to_rfc3339()],
    )
    .map_err(|e| AppError::Internal(format!("revoke password sessions failed: {e}")))?;
    conn.execute(
        "INSERT INTO auth_password_events VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            event,
            user.user_id,
            expected + 1,
            source,
            actor,
            now.to_rfc3339()
        ],
    )
    .map_err(|e| AppError::Internal(format!("record password event failed: {e}")))?;
    conn.execute(
        "UPDATE auth_password_notifications SET status='failed',envelope_json=NULL,
            last_error='superseded by a newer password'
         WHERE status IN ('pending','sending') AND event_id IN
            (SELECT id FROM auth_password_events WHERE user_id=?1 AND auth_version<?2)",
        params![user.user_id, expected + 1],
    )
    .map_err(|e| AppError::Internal(format!("supersede old password notices failed: {e}")))?;
    let time = now.to_rfc3339();
    crate::market_notifications::enqueue_user_notification_tx(
        conn,
        "buyer",
        &user.user_id,
        "login_password_changed",
        "auth_password_event",
        event,
        &format!("login_password_changed:{event}"),
        serde_json::json!({
            "source": source,
            "firstSet": !user.has_password,
            "authVersion": expected + 1,
            "notificationTime": time,
        }),
        &time,
    )?;
    status(conn, email)
}

fn issue_session(
    conn: &Connection,
    config: &Config,
    user: AuthUser,
    device: &str,
    now: DateTime<Utc>,
) -> Result<(AuthSession, VerifyEmailCodeResponse), AppError> {
    let access_token = generate_secret(48);
    let refresh_token = generate_secret(64);
    let session = AuthSession {
        financial_proof_id: None,
        session_id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        email: user.email.clone(),
        auth_source_kind: AUTH_SOURCE_AUTH_DEVICE.into(),
        auth_source_id: device.into(),
        access_token_hash: hash_token(&access_token),
        refresh_token_hash: hash_token(&refresh_token),
        access_expires_at: now + Duration::seconds(config.auth_session_ttl_secs),
        refresh_expires_at: now + Duration::seconds(config.auth_refresh_ttl_secs),
        created_at: now,
        last_used_at: now,
    };
    persist_session(conn, &session)?;
    conn.execute("UPDATE user_sessions SET auth_method='password',authenticated_at=?2,login_event_id=?3 WHERE id=?1",
        params![session.session_id,now.to_rfc3339(),Uuid::new_v4().to_string()])
        .map_err(|e| AppError::Internal(format!("record password authentication failed: {e}")))?;
    let response = VerifyEmailCodeResponse {
        password: Some(session_state(conn, &session.session_id)?),
        user,
        access_token,
        refresh_token,
        expires_at: session.access_expires_at,
        refresh_expires_at: session.refresh_expires_at,
        api_token: None,
        api_token_prefix: None,
    };
    Ok((session, response))
}

impl AppStore {
    pub(crate) async fn password_login(
        &self,
        config: &Config,
        input: PasswordLoginRequest,
        metadata: ClientMetadata,
    ) -> Result<VerifyEmailCodeResponse, AppError> {
        let email = normalize_email(&input.email)?;
        self.check_non_market_email(&email)?;
        let password = input.password;
        if password.len() > MAX_PASSWORD_BYTES || input.auth_device_id.len() > 100 {
            return Err(invalid_password());
        }
        let now = Utc::now();
        let (user, hash, attempt) = {
            let conn = self.conn.lock().await;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| AppError::Internal(format!("begin password login failed: {e}")))?;
            let key = auth_source_public_key(&tx, AUTH_SOURCE_AUTH_DEVICE, &input.auth_device_id)?;
            validate_request_nonce(&input.nonce)?;
            if now.timestamp_millis().abs_diff(input.timestamp_ms)
                > SIGNED_REQUEST_MAX_SKEW_MS as u64
            {
                return Err(AppError::Unauthorized("stale signed request".into()));
            }
            verify_signed_payload(
                &key,
                &input.auth_device_id,
                "auth_password_login",
                &serde_json::json!({"email":email,"password":password.as_str()}),
                input.timestamp_ms,
                &input.nonce,
                &input.signature,
            )?;
            consume_auth_source_nonce(
                &tx,
                AUTH_SOURCE_AUTH_DEVICE,
                &input.auth_device_id,
                "auth_password_login",
                &input.nonce,
                now,
            )?;
            let attempt = reserve_attempt(
                &tx,
                &email,
                metadata.ip.as_deref().unwrap_or("unknown"),
                &input.auth_device_id,
                now,
            )?;
            let user = match status(&tx, &email) {
                Ok(user) => Some(user),
                Err(AppError::NotFound(_)) => None,
                Err(e) => return Err(e),
            };
            let hash = tx.query_row("SELECT password_hash FROM user_password_credentials WHERE user_id=(SELECT id FROM users WHERE email_normalized=?1)",
                params![email],|r| r.get::<_,String>(0)).optional()
                .map_err(|e| AppError::Internal(format!("read password credential failed: {e}")))?;
            tx.commit()
                .map_err(|e| AppError::Internal(format!("reserve password login failed: {e}")))?;
            (user, hash, attempt)
        };
        let valid = check_password(password, hash).await?;
        let Some(user) = user.filter(|u| u.has_password) else {
            return Err(coded(
                StatusCode::UNAUTHORIZED,
                "password_unavailable",
                "This account cannot use password login. Sign in with an email code, then set a login password.",
            ));
        };
        if !valid || user.status != "active" || !user.email_verified {
            return Err(invalid_password());
        }
        let now = Utc::now();
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| AppError::Internal(format!("begin password session failed: {e}")))?;
        let current = status(&tx, &email)?;
        if current.version != user.version || current.status != "active" || !current.email_verified
        {
            return Err(invalid_password());
        }
        auth_source_public_key(&tx, AUTH_SOURCE_AUTH_DEVICE, &input.auth_device_id)?;
        let (_, response) = issue_session(
            &tx,
            config,
            AuthUser {
                id: user.user_id,
                email: email.clone(),
            },
            &input.auth_device_id,
            now,
        )?;
        tx.execute(
            "UPDATE users SET last_login_at=?2 WHERE email_normalized=?1",
            params![email, now.to_rfc3339()],
        )
        .map_err(|e| AppError::Internal(format!("update password login time failed: {e}")))?;
        release_attempt_tx(&tx, &attempt)?;
        tx.commit()
            .map_err(|e| AppError::Internal(format!("commit password login failed: {e}")))?;
        Ok(response)
    }

    pub(crate) async fn update_password(
        &self,
        config: &Config,
        session: &AuthSession,
        input: PasswordUpdateRequest,
        source_ip: &str,
    ) -> Result<VerifyEmailCodeResponse, AppError> {
        let PasswordUpdateRequest {
            new_password,
            expected_version,
            current_password,
            email_code,
            auth_device_id,
        } = input;
        validate_password(&new_password)?;
        if email_code.is_some() != auth_device_id.is_some()
            || (email_code.is_some() && current_password.is_some())
        {
            return Err(AppError::UnprocessableEntity(
                "Provide a current password or an email code with its device ID.".into(),
            ));
        }
        let no_proof = current_password.is_none() && email_code.is_none();
        let active = |tx: &Connection| {
            let now = Utc::now();
            Ok::<_, AppError>(
                get_session_by_access_hash(tx, &session.access_token_hash)?
                    .filter(|s| s.access_expires_at > now && s.refresh_expires_at > now),
            )
        };
        let (current, stored_hash, attempt) = {
            let conn = self.conn.lock().await;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current =
                active(&tx)?.ok_or_else(|| AppError::Unauthorized("login required".into()))?;
            let state = session_state(&tx, &current.session_id)?;
            if state.version != expected_version {
                return Err(password_changed());
            }
            if no_proof && state.proof_required {
                return Err(missing_proof());
            }
            let attempt = reserve_attempt(
                &tx,
                &current.email,
                source_ip,
                &current.auth_source_id,
                Utc::now(),
            )?;
            let stored_hash = if current_password.is_some() {
                tx.query_row(
                    "SELECT password_hash FROM user_password_credentials WHERE user_id=?1",
                    params![current.user_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            } else {
                None
            };
            tx.commit()?;
            (current, stored_hash, attempt)
        };
        // Both Argon2 jobs run without the database lock.
        if let Some(password) = current_password {
            if password.len() > MAX_PASSWORD_BYTES || !check_password(password, stored_hash).await?
            {
                return Err(coded(
                    StatusCode::FORBIDDEN,
                    "current_password_invalid",
                    "Current password is incorrect.",
                ));
            }
        }
        let hash = hash_password(new_password).await?;
        let complete = |tx: &Connection, email: &str, now: DateTime<Utc>| {
            // Another change revokes this session as well as advancing its version.
            let Some(session) = active(tx)?.filter(|s| s.email == email) else {
                if status(tx, email)?.version != expected_version {
                    return Err(password_changed());
                }
                return Err(AppError::Unauthorized("login required".into()));
            };
            if no_proof && session_state(tx, &session.session_id)?.proof_required {
                return Err(missing_proof());
            }
            replace_tx(
                tx,
                email,
                &hash,
                expected_version,
                "web",
                &session.session_id,
                &Uuid::new_v4().to_string(),
                now,
            )?;
            let (replacement, mut response) = issue_session(
                tx,
                config,
                AuthUser {
                    id: session.user_id,
                    email: session.email,
                },
                &session.auth_source_id,
                now,
            )?;
            // An email code used here does not start a new email login window.
            tx.execute(
                "UPDATE user_sessions SET auth_source_kind=?2 WHERE id=?1",
                params![replacement.session_id, session.auth_source_kind],
            )?;
            inherit_login(tx, &session.session_id, &replacement.session_id)?;
            response.password = Some(session_state(tx, &replacement.session_id)?);
            release_attempt_tx(tx, &attempt)?;
            Ok(response)
        };
        if let Some((code, device)) = email_code.zip(auth_device_id) {
            // The code is bound to the device that asked for it. That can differ
            // from the session's device after the browser identity is replaced.
            return self
                .consume_email_challenge(
                    config,
                    &current.email,
                    &code,
                    AUTH_SOURCE_AUTH_DEVICE,
                    &device,
                    complete,
                )
                .await
                .map_err(|e| email_verification_error(e, StatusCode::FORBIDDEN));
        }
        let conn = self.conn.lock().await;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let response = complete(&tx, &current.email, Utc::now())?;
        tx.commit()?;
        Ok(response)
    }
}

#[derive(Serialize, Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
struct NoticeEnvelope {
    from: String,
    recipient: String,
    html: String,
    text: String,
    reply_to: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum StoredNotice {
    Password { password: Zeroizing<String> },
    Envelope { envelope: NoticeEnvelope },
}

fn notice_cipher(conn: &Connection, data_dir: &std::path::Path) -> anyhow::Result<NoticeCipher> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM auth_password_notifications
         WHERE status IN ('pending','sending') AND envelope_json LIKE ?1)",
        params![format!("{SEALED_PREFIX}%")],
        |r| r.get(0),
    )?;
    NoticeCipher::load(data_dir, !exists)
}

/// Called in the same transaction as credential replacement, including by CLI.
/// Mail can be configured later; only its short-lived encrypted seed is queued.
/// Legacy sealing of a password into a queued notice. New password changes no
/// longer queue the password; this remains for tests of notices sealed before
/// that change, which are now rendered without it.
#[cfg(test)]
pub(crate) fn queue_password_notice_tx(
    conn: &Connection,
    data_dir: &std::path::Path,
    email: &str,
    event: &str,
    password: &str,
) -> Result<(), AppError> {
    let queued = (|| -> anyhow::Result<()> {
        let cipher = notice_cipher(conn, data_dir)?;
        let seed = Zeroizing::new(serde_json::to_string(&StoredNotice::Password {
            password: Zeroizing::new(password.into()),
        })?);
        let sealed = cipher.seal(&seed, event, email)?;
        anyhow::ensure!(conn.execute(
            "UPDATE auth_password_notifications SET envelope_json=?2 WHERE event_id=?1 AND status='pending'",
            params![event, sealed],
        )? == 1, "password notice was not queued");
        Ok(())
    })();
    queued.map_err(|_| AppError::Internal("could not securely queue password email".into()))
}

fn render_notice(
    sender: &str,
    email: &str,
    at: &str,
    source: &str,
    password: Option<&str>,
    template: &NotificationTemplateContext,
) -> NoticeEnvelope {
    let password_text = Zeroizing::new(password.map(|value| format!(
        "\nNew password: {value}\nKeep this email private. Save your password in a password manager, then delete this email.\n"
    )).unwrap_or_default());
    let password_html = Zeroizing::new(password.map(|value| format!(
        "<p>New password:</p><pre style=\"white-space:pre-wrap;overflow-wrap:anywhere;padding:16px;background:#f1f5f9;border-radius:8px;\">{}</pre><p>Keep this email private. Save your password in a password manager, then delete this email.</p>",
        escape_html(value)
    )).unwrap_or_default());
    NoticeEnvelope {
        from: sender.into(),
        recipient: email.into(),
        html: render_email_layout(
            "Login password changed",
            "Your account security settings changed.",
            &format!(
                "<p>Your TokenSwitch login password was changed.</p>{}<p>Recorded: {}</p><p>Source: {}</p><p>All previous login sessions were revoked.</p><p>If this was not you, sign in with an email code and reset your password, or contact the Router operator.</p><p><a href=\"{}\">Open TokenSwitch</a></p>",
                &*password_html,
                escape_html(at),
                escape_html(source),
                escape_html(&template.dashboard_url)
            ),
        ),
        text: format!(
            "Your TokenSwitch login password was changed.\n{}Recorded: {at}\nSource: {source}\nAll previous login sessions were revoked.\nIf this was not you, sign in with an email code and reset your password, or contact the Router operator.\n{}",
            &*password_text, template.dashboard_url
        ),
        reply_to: template.reply_to.clone(),
    }
}

/// Run even without email credentials so disabled mail cannot retain passwords forever.
fn expire_notices(conn: &Connection, now: DateTime<Utc>) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE auth_password_notifications SET status='failed',envelope_json=NULL,
            last_error='delivery window exhausted'
         WHERE status IN ('pending','sending') AND
            (event_id IN (SELECT id FROM auth_password_events WHERE created_at<?1)
             OR (attempts>=6 AND next_attempt_at<=?2))",
        params![(now - Duration::hours(12)).to_rfc3339(), now.to_rfc3339()],
    )?;
    Ok(())
}

/// Frozen envelopes and stable provider idempotency keys prevent retries from
/// sending multiple receipts. Six attempts stay inside Resend's 24-hour window.
pub(crate) async fn deliver_notices(store: AppStore, config: Config) -> anyhow::Result<()> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        interval.tick().await;
        {
            let conn = store.conn.lock().await;
            if expire_notices(&conn, Utc::now()).is_err() {
                tracing::warn!("password notice cleanup deferred; will retry");
                continue;
            }
        }
        let Some(key) = config.resend_api_key.as_deref().filter(|v| !v.is_empty()) else {
            continue;
        };
        let template = NotificationTemplateContext::from_config(&config);
        let Some(sender) = template.sender.as_deref() else {
            continue;
        };
        // A transient database/transport error must not kill this background worker.
        if deliver_one_notice(&store, &http, key, sender, &template, &config.data_dir)
            .await
            .is_err()
        {
            tracing::warn!("password security notice delivery deferred; will retry");
        }
    }
}

struct ClaimedNotice {
    id: String,
    attempt: i64,
    envelope: NoticeEnvelope,
}

fn claim_notice(
    conn: &Connection,
    sender: &str,
    template: &NotificationTemplateContext,
    data_dir: &std::path::Path,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<ClaimedNotice>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let candidate: Option<(String, String, String, String, Option<String>, i64)> = tx
        .query_row(
            "SELECT e.id,u.email_normalized,e.created_at,e.source,n.envelope_json,n.attempts
                 FROM auth_password_notifications n JOIN auth_password_events e ON e.id=n.event_id
                 JOIN users u ON u.id=e.user_id WHERE n.status IN ('pending','sending')
                 AND n.next_attempt_at<=?1 ORDER BY e.created_at LIMIT 1",
            params![now.to_rfc3339()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    if let Some((id, email, at, source, frozen, attempts)) = candidate {
        let age = DateTime::parse_from_rfc3339(&at)
            .ok()
            .map(|at| now.signed_duration_since(at));
        if attempts >= 6 || age.is_none_or(|age| age > Duration::hours(12)) {
            tx.execute("UPDATE auth_password_notifications SET status='failed',envelope_json=NULL,last_error='delivery window exhausted' WHERE event_id=?1",params![id])?;
            tx.commit()?;
            return Ok(None);
        }
        let cipher = notice_cipher(&tx, data_dir)?;
        let parsed = (|| -> anyhow::Result<NoticeEnvelope> {
            let Some(frozen) = frozen.as_deref() else {
                return Ok(render_notice(sender, &email, &at, &source, None, template));
            };
            if !frozen.starts_with(SEALED_PREFIX) {
                // Existing generic notifications never contained a password.
                return Ok(serde_json::from_str(frozen)?);
            }
            let plaintext = cipher.open(frozen, &id, &email)?;
            match serde_json::from_str::<StoredNotice>(&plaintext)? {
                StoredNotice::Envelope { envelope } => Ok(envelope),
                // Notices sealed before passwords stopped being emailed are
                // rendered without the password.
                StoredNotice::Password { .. } => {
                    Ok(render_notice(sender, &email, &at, &source, None, template))
                }
            }
        })();
        // Never copy invalid payloads or transport diagnostics into last_error.
        let parsed = match parsed {
            Ok(value) => value,
            Err(_) => {
                tx.execute("UPDATE auth_password_notifications SET status='failed',envelope_json=NULL,last_error='invalid frozen notice' WHERE event_id=?1", params![id])?;
                tx.commit()?;
                return Ok(None);
            }
        };
        let stored = StoredNotice::Envelope { envelope: parsed };
        let serialized = Zeroizing::new(serde_json::to_string(&stored)?);
        let envelope = cipher.seal(&serialized, &id, &email)?;
        let StoredNotice::Envelope { envelope: parsed } = stored else {
            unreachable!("serialized notice envelope")
        };
        tx.execute("UPDATE auth_password_notifications SET status='sending',attempts=attempts+1,next_attempt_at=?2,envelope_json=?3 WHERE event_id=?1",
                    params![id,(now+Duration::minutes(2)).to_rfc3339(),envelope])?;
        tx.commit()?;
        Ok(Some(ClaimedNotice {
            id,
            attempt: attempts + 1,
            envelope: parsed,
        }))
    } else {
        tx.commit()?;
        Ok(None)
    }
}

async fn deliver_one_notice(
    store: &AppStore,
    http: &reqwest::Client,
    key: &str,
    sender: &str,
    template: &NotificationTemplateContext,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let notice = {
        let conn = store.conn.lock().await;
        claim_notice(&conn, sender, template, data_dir, Utc::now())?
    };
    let Some(notice) = notice else {
        return Ok(());
    };
    let envelope = &notice.envelope;
    let idempotency = format!("router-password-{}", notice.id);
    let sent = crate::notifications::send_resend_frozen_email_to(
        http,
        key,
        crate::notifications::FrozenEmailEnvelope {
            from: &envelope.from,
            recipient: &envelope.recipient,
            subject: "Your TokenSwitch login password changed",
            html: &envelope.html,
            text: &envelope.text,
            reply_to: envelope.reply_to.as_deref(),
            idempotency_key: &idempotency,
        },
        &store.platform_email,
    )
    .await;
    let conn = store.conn.lock().await;
    finish_notice(&conn, &notice, sent, Utc::now())
}

fn finish_notice(
    conn: &Connection,
    notice: &ClaimedNotice,
    sent: Result<String, crate::notifications::DeliveryFailure>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let (status, next, error, message_id) = match sent {
        Ok(id) => ("sent", now, None, Some(id)),
        Err(e) if e.retryable => (
            "pending",
            e.retry_at
                .unwrap_or(now + Duration::hours(1))
                .max(now + Duration::hours(1)),
            Some("email provider temporarily unavailable"),
            None,
        ),
        Err(_) => (
            "failed",
            now,
            Some("email provider rejected notification"),
            None,
        ),
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let updated = tx.execute(
        "UPDATE auth_password_notifications SET status=?2,next_attempt_at=?3,last_error=?4,
        envelope_json=CASE WHEN ?2 IN ('sent','failed') THEN NULL ELSE envelope_json END
        WHERE event_id=?1 AND status='sending' AND attempts=?5",
        params![notice.id, status, next.to_rfc3339(), error, notice.attempt],
    )?;
    if updated == 1 && status == "sent" {
        tx.execute("INSERT OR IGNORE INTO email_send_logs(id,email_type,to_email,provider_message_id,status,created_at)
                VALUES(?1,'password_changed',?2,?3,'sent',?4)", params![format!("password-{}",notice.id),notice.envelope.recipient,message_id,now.to_rfc3339()])?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
