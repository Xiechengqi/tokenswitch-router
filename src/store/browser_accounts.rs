//! The browser can resume a parked login only with BOTH its host-only cookie
//! and a fresh signature by the device that originally signed in.
use super::*;
use serde_json::json;

const MAX_ACCOUNTS: usize = 10;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Proof {
    auth_device_id: String,
    timestamp_ms: i64,
    nonce: String,
    signature: String,
    revision: String,
}

pub(crate) enum Operation<'a> {
    List,
    Login(&'a VerifyEmailCodeResponse, Option<&'a str>),
    Switch(&'a str),
    Remove(&'a str),
    LogoutAll,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Account {
    id: String,
    email: String,
    active: bool,
    expired: bool,
    #[serde(skip)]
    session_id: String,
}

#[derive(Serialize, Default)]
pub(crate) struct Accounts {
    pub(crate) revision: String,
    pub(crate) accounts: Vec<Account>,
}

pub(crate) struct Change {
    pub(crate) list: Accounts,
    pub(crate) login: Option<VerifyEmailCodeResponse>,
    pub(crate) clear_session: bool,
    pub(crate) cookie: Option<String>,
}

fn changed() -> AppError {
    AppError::coded_conflict(
        "accounts_changed",
        "The browser accounts changed. Try again.",
        json!({}),
    )
}

fn expired() -> AppError {
    AppError::coded_conflict(
        "account_expired",
        "Sign in to this account again.",
        json!({}),
    )
}

impl Proof {
    fn verify(
        &self,
        tx: &Connection,
        operation: &Operation<'_>,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let (action, target) = match operation {
            Operation::List => ("auth_accounts_list", ""),
            Operation::Login(login, _) => ("auth_accounts_login", login.user.email.as_str()),
            Operation::Switch(id) => ("auth_accounts_switch", *id),
            Operation::Remove(id) => ("auth_accounts_remove", *id),
            Operation::LogoutAll => ("auth_accounts_logout_all", ""),
        };
        validate_request_nonce(&self.nonce)?;
        if self.revision.len() > 64
            || self.auth_device_id.len() > 100
            || now.timestamp_millis().abs_diff(self.timestamp_ms)
                > SIGNED_REQUEST_MAX_SKEW_MS as u64
        {
            return Err(AppError::Unauthorized(
                "stale browser account request".into(),
            ));
        }
        let key: String = tx.query_row(
            "SELECT public_key FROM auth_devices WHERE id=?1 AND kind='browser' AND status='active'",
            params![self.auth_device_id],
            |r| r.get(0),
        ).optional()?.ok_or_else(|| AppError::Unauthorized("auth device not found".into()))?;
        verify_signed_payload(
            &key,
            &self.auth_device_id,
            action,
            &json!({"revision":self.revision,"target":target}),
            self.timestamp_ms,
            &self.nonce,
            &self.signature,
        )?;
        consume_auth_source_nonce(
            tx,
            AUTH_SOURCE_AUTH_DEVICE,
            &self.auth_device_id,
            action,
            &self.nonce,
            now,
        )
    }
}

fn read(
    tx: &Connection,
    hash: &str,
    device: &str,
    now: DateTime<Utc>,
) -> Result<Accounts, AppError> {
    let mut stmt = tx.prepare(
        "SELECT a.user_id,u.email_normalized,a.active,a.session_id,a.revision,
                (s.revoked_at IS NOT NULL OR s.auth_version<>u.auth_version OR u.status<>'active'
                 OR julianday(s.refresh_expires_at)<=julianday(?3))
           FROM router_browser_accounts a
           JOIN users u ON u.id=a.user_id
           JOIN user_sessions s ON s.id=a.session_id AND s.user_id=a.user_id
               AND s.auth_source_id=a.device_id AND s.auth_source_kind='auth_device'
          WHERE a.browser_hash=?1 AND a.device_id=?2
          ORDER BY a.active DESC,a.last_used_at DESC,a.user_id",
    )?;
    let mut result = Accounts::default();
    let rows = stmt.query_map(params![hash, device, now.to_rfc3339()], |r| {
        Ok((
            r.get::<_, String>(4)?,
            Account {
                id: r.get(0)?,
                email: r.get(1)?,
                active: r.get(2)?,
                session_id: r.get(3)?,
                expired: r.get(5)?,
            },
        ))
    })?;
    for row in rows {
        let (revision, account) = row?;
        result.revision = revision;
        result.accounts.push(account);
    }
    Ok(result)
}

// A concurrent refresh can fork during the short rotation grace period. Keep
// the latest replacement, then invalidate the entire login on switch/logout.
pub(super) fn follow_rotation(tx: &Connection, from: &str, to: &str) -> Result<(), AppError> {
    tx.execute(
        "UPDATE router_browser_accounts SET session_id=?2,last_used_at=unixepoch()
        WHERE active=1 AND session_id IN (
          SELECT id FROM user_sessions WHERE id=?1 OR login_event_id=(
            SELECT login_event_id FROM user_sessions WHERE id=?1))",
        params![from, to],
    )?;
    Ok(())
}

fn retire(tx: &Connection, id: &str, park: bool, now: DateTime<Utc>) -> Result<(), AppError> {
    tx.execute(
        "UPDATE user_sessions SET revoked_at=coalesce(revoked_at,?2),rotated_at=NULL
        WHERE (id=?1 OR (user_id,login_event_id)=(SELECT user_id,login_event_id FROM user_sessions WHERE id=?1))
          AND (id<>?1 OR NOT ?3)",
        params![id, now.to_rfc3339(), park],
    )?;
    if park {
        // Leave just the expiry and original login evidence. Neither old token
        // nor a cookie, outstanding ticket or Client window can use this row.
        tx.execute(
            "UPDATE user_sessions SET access_token_hash=?2,refresh_token_hash=?3,
            access_expires_at=?4,rotated_at=NULL WHERE id=?1 AND revoked_at IS NULL",
            params![
                id,
                hash_token(&generate_secret(48)),
                hash_token(&generate_secret(64)),
                now.to_rfc3339()
            ],
        )?;
        tx.execute(
            "UPDATE router_browser_accounts SET active=0 WHERE session_id=?1",
            params![id],
        )?;
    } else {
        tx.execute(
            "DELETE FROM router_browser_accounts WHERE session_id=?1",
            params![id],
        )?;
    }
    tx.execute(
        "DELETE FROM router_browser_sessions WHERE session_id IN (
           SELECT id FROM user_sessions WHERE id=?1 OR (user_id,login_event_id)=(
             SELECT user_id,login_event_id FROM user_sessions WHERE id=?1))",
        params![id],
    )?;
    Ok(())
}

// A conventional logout can only present an active token. A remote sign-out
// can also target a parked account, which must bump the browser revision too.
pub(super) fn logout(tx: &Connection, id: &str) -> Result<(), AppError> {
    let browser: Option<(String, String)> = tx
        .query_row(
            "SELECT browser_hash,session_id FROM router_browser_accounts
               WHERE session_id IN (
                 SELECT id FROM user_sessions WHERE id=?1 OR (user_id,login_event_id)=(
                   SELECT user_id,login_event_id FROM user_sessions WHERE id=?1))",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((hash, active)) = browser {
        retire(tx, &active, false, Utc::now())?;
        bump(tx, &hash)?;
    } else {
        retire(tx, id, false, Utc::now())?;
    }
    Ok(())
}

fn save(tx: &Connection, hash: &str, session: &AuthSession, active: bool) -> Result<(), AppError> {
    tx.execute("INSERT INTO router_browser_accounts(browser_hash,device_id,user_id,session_id,active,revision,last_used_at)
        VALUES(?1,?2,?3,?4,?5,'',unixepoch())",
        params![hash,session.auth_source_id,session.user_id,session.session_id,active])?;
    Ok(())
}

fn bump(tx: &Connection, hash: &str) -> Result<(), AppError> {
    tx.execute(
        "UPDATE router_browser_accounts SET revision=?2 WHERE browser_hash=?1",
        params![hash, Uuid::new_v4().to_string()],
    )?;
    Ok(())
}

impl AppStore {
    pub(crate) async fn browser_accounts(
        &self,
        config: &Config,
        cookie: Option<&str>,
        proof: Proof,
        operation: Operation<'_>,
    ) -> Result<Change, AppError> {
        let conn = self.conn.lock().await;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        proof.verify(&tx, &operation, now)?;
        let device = &proof.auth_device_id;
        let mut hash = hash_token(cookie.unwrap_or_default());
        let list = read(&tx, &hash, device, now)?;
        let mut result = Change {
            list,
            login: None,
            cookie: None,
            clear_session: false,
        };
        if matches!(operation, Operation::List) {
            tx.commit()?;
            return Ok(result);
        }
        if proof.revision != result.list.revision {
            return Err(changed());
        }
        let accounts = &result.list.accounts;
        match operation {
            Operation::List => unreachable!(),
            Operation::Login(login, previous) => {
                let session = get_session_by_access_hash(&tx, &hash_token(&login.access_token))?
                    .filter(|s| {
                        s.auth_source_kind == AUTH_SOURCE_AUTH_DEVICE
                            && s.auth_source_id == *device
                            && s.user_id == login.user.id
                            && s.access_expires_at > now
                    })
                    .ok_or_else(expired)?;
                if accounts.is_empty() {
                    // Existing single-session installations join on their first
                    // additional login. Only import the explicitly held Bearer.
                    let secret = generate_secret(64);
                    hash = hash_token(&secret);
                    result.cookie = Some(secret);
                    if let Some(old) = previous
                        .map(|t| get_session_by_access_hash(&tx, &hash_token(t)))
                        .transpose()?
                        .flatten()
                        .filter(|s| {
                            s.auth_source_kind == AUTH_SOURCE_AUTH_DEVICE
                                && s.auth_source_id == *device
                                && s.refresh_expires_at > now
                                && s.session_id != session.session_id
                        })
                    {
                        let remember =
                            old.user_id != session.user_id && old.access_expires_at > now;
                        if remember {
                            tx.execute(
                                "DELETE FROM router_browser_accounts WHERE session_id=?1",
                                params![old.session_id],
                            )?;
                            save(&tx, &hash, &old, false)?;
                        }
                        retire(&tx, &old.session_id, remember, now)?;
                    }
                } else if accounts.len() >= MAX_ACCOUNTS
                    && !accounts.iter().any(|a| a.id == session.user_id)
                {
                    return Err(AppError::coded_conflict(
                        "account_limit",
                        "Remove an account before adding another.",
                        json!({}),
                    ));
                }
                for a in accounts {
                    if a.id == session.user_id {
                        retire(&tx, &a.session_id, false, now)?;
                    } else if a.active {
                        retire(&tx, &a.session_id, true, now)?;
                    }
                }
                save(&tx, &hash, &session, true)?;
            }
            Operation::Switch(id) => {
                let target = accounts.iter().find(|a| a.id == id).ok_or_else(changed)?;
                if target.expired {
                    return Err(expired());
                }
                let access_hash: String = tx.query_row(
                    "SELECT access_token_hash FROM user_sessions WHERE id=?1",
                    params![target.session_id],
                    |r| r.get(0),
                )?;
                let session = get_session_by_access_hash(&tx, &access_hash)?.ok_or_else(expired)?;
                self.check_login_renewal(&session, now)?;
                for a in accounts.iter().filter(|a| a.active && a.id != id) {
                    retire(&tx, &a.session_id, true, now)?;
                }
                let user = AuthUser {
                    id: session.user_id.clone(),
                    email: session.email.clone(),
                };
                retire(&tx, &session.session_id, false, now)?;
                let mut login = Self::renew_login(&tx, config, session, user, now)?;
                let replacement =
                    get_session_by_access_hash(&tx, &hash_token(&login.access_token))?
                        .ok_or_else(expired)?;
                // Keep the original event and proof timestamps for audit. Even
                // an account parked a second ago must sign in interactively to
                // claim or decline a Client. Refresh inherits this method too.
                tx.execute(
                    "UPDATE user_sessions SET auth_method='account_switch' WHERE id=?1",
                    params![replacement.session_id],
                )?;
                login.password = Some(password_auth::session_state(&tx, &replacement.session_id)?);
                save(&tx, &hash, &replacement, true)?;
                result.login = Some(login);
            }
            Operation::Remove(id) => {
                let account = accounts.iter().find(|a| a.id == id).ok_or_else(changed)?;
                retire(&tx, &account.session_id, false, now)?;
                result.clear_session = account.active;
            }
            Operation::LogoutAll => {
                if accounts.is_empty() {
                    return Err(changed());
                }
                for a in accounts {
                    retire(&tx, &a.session_id, false, now)?;
                }
                result.clear_session = true;
            }
        }
        bump(&tx, &hash)?;
        result.list = read(&tx, &hash, device, now)?;
        tx.commit()?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
