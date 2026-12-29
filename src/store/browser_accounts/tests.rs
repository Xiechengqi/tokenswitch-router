use super::*;
use ed25519_dalek::{Signer, SigningKey};

struct Browser {
    key: SigningKey,
    cookie: Option<String>,
    revision: String,
    config: Config,
}

impl Browser {
    async fn new(store: &AppStore) -> Self {
        let key = SigningKey::generate(&mut rand::rngs::OsRng);
        store.conn.lock().await.execute("INSERT INTO auth_devices(id,public_key,kind,platform,app_version,status,created_at,last_seen_at)
            VALUES('browser',?1,'browser','test','test','active',?2,?2)",
            params![base64::engine::general_purpose::STANDARD.encode(key.verifying_key().as_bytes()),Utc::now().to_rfc3339()]).unwrap();
        Self {
            key,
            cookie: None,
            revision: String::new(),
            config: crate::store::tests::test_config("browser-accounts"),
        }
    }

    fn proof(&self, action: &str, target: &str) -> Proof {
        let timestamp_ms = Utc::now().timestamp_millis();
        let nonce = Uuid::new_v4().to_string();
        let revision = self.revision.clone();
        let payload = json!({"revision":revision,"target":target});
        let canonical = format!(
            "{PROTOCOL_EPOCH}\nbrowser\nauth_accounts_{action}\n{payload}\n{timestamp_ms}\n{nonce}"
        );
        Proof {
            auth_device_id: "browser".into(),
            timestamp_ms,
            nonce,
            revision,
            signature: base64::engine::general_purpose::STANDARD
                .encode(self.key.sign(canonical.as_bytes()).to_bytes()),
        }
    }

    async fn apply(&mut self, store: &AppStore, op: Operation<'_>) -> Result<Change, AppError> {
        let proof = match &op {
            Operation::Login(login, _) => self.proof("login", &login.user.email),
            Operation::List => self.proof("list", ""),
            Operation::Switch(id) => self.proof("switch", id),
            Operation::Remove(id) => self.proof("remove", id),
            Operation::LogoutAll => self.proof("logout_all", ""),
        };
        let result = store
            .browser_accounts(&self.config, self.cookie.as_deref(), proof, op)
            .await?;
        if let Some(cookie) = &result.cookie {
            self.cookie = Some(cookie.clone());
        }
        self.revision = result.list.revision.clone();
        Ok(result)
    }
}

async fn login(store: &AppStore, name: &str) -> VerifyEmailCodeResponse {
    let c = store.conn.lock().await;
    let now = Utc::now();
    let user = upsert_user_by_email(&c, &format!("{name}@example.test"), now).unwrap();
    record_verified_email_user(&c, &user.id, now).unwrap();
    let token = generate_secret(48);
    let refresh = generate_secret(64);
    let session = AuthSession {
        session_id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        email: user.email.clone(),
        auth_source_kind: AUTH_SOURCE_AUTH_DEVICE.into(),
        auth_source_id: "browser".into(),
        access_token_hash: hash_token(&token),
        refresh_token_hash: hash_token(&refresh),
        access_expires_at: now + Duration::hours(1),
        refresh_expires_at: now + Duration::days(1),
        created_at: now,
        last_used_at: now,
        financial_proof_id: None,
    };
    persist_session(&c, &session).unwrap();
    password_auth::record_email_login(&c, &session.session_id, now - Duration::hours(1)).unwrap();
    VerifyEmailCodeResponse {
        user,
        access_token: token,
        refresh_token: refresh,
        expires_at: session.access_expires_at,
        refresh_expires_at: session.refresh_expires_at,
        password: Some(password_auth::session_state(&c, &session.session_id).unwrap()),
        api_token: None,
        api_token_prefix: None,
    }
}

async fn valid(store: &AppStore, login: &VerifyEmailCodeResponse) -> bool {
    store
        .resolve_session_by_access_token(&login.access_token)
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn session_switch_retires_access_refresh_cookie_and_grace_but_keeps_login_age() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut browser = Browser::new(&store).await;
    let a = login(&store, "a").await;
    browser
        .apply(&store, Operation::Login(&a, None))
        .await
        .unwrap();
    let renew = || {
        store.refresh_session(
            &browser.config,
            RefreshSessionRequest {
                refresh_token: a.refresh_token.clone(),
            },
        )
    };
    let fork = renew().await.unwrap();
    let rotated = renew().await.unwrap();
    let (cookie, renew_accounts) = store
        .issue_browser_cookie(&rotated.access_token, browser.cookie.as_deref())
        .await
        .unwrap();
    assert!(renew_accounts);
    let b = login(&store, "b").await;
    let result = browser
        .apply(&store, Operation::Login(&b, None))
        .await
        .unwrap();
    assert_eq!(result.list.accounts.len(), 2);
    assert!(result.list.accounts[0].active);
    assert!(!valid(&store, &rotated).await && !valid(&store, &fork).await);
    assert!(
        store
            .resolve_browser_session(&cookie)
            .await
            .unwrap()
            .is_none()
    );
    for old in [&a, &rotated, &fork] {
        assert!(
            store
                .refresh_session(
                    &browser.config,
                    RefreshSessionRequest {
                        refresh_token: old.refresh_token.clone()
                    }
                )
                .await
                .is_err()
        );
    }
    let resumed = browser
        .apply(&store, Operation::Switch(&a.user.id))
        .await
        .unwrap()
        .login
        .unwrap();
    assert!(!valid(&store, &b).await);
    assert!(valid(&store, &resumed).await);
    assert_ne!(resumed.access_token, a.access_token);
    assert_eq!(
        resumed.password.unwrap().login_event_id,
        a.password.unwrap().login_event_id
    );
    let c = store.conn.lock().await;
    let session = get_session_by_access_hash(&c, &hash_token(&resumed.access_token))
        .unwrap()
        .unwrap();
    assert!(!client_activation::recent(&c, &session.session_id).unwrap());
}

#[tokio::test]
async fn session_switch_fences_replay_other_browsers_stale_revisions_and_password_reset() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut browser = Browser::new(&store).await;
    let a = login(&store, "a").await;
    let b = login(&store, "b").await;
    let list = browser
        .apply(&store, Operation::Login(&b, Some(&a.access_token)))
        .await
        .unwrap()
        .list;
    assert_eq!(list.accounts.len(), 2);
    assert!(!valid(&store, &a).await);
    let proof = browser.proof("switch", &a.user.id);
    let cookie = browser.cookie.as_deref();
    let result = store
        .browser_accounts(&browser.config, None, proof, Operation::Switch(&a.user.id))
        .await;
    assert!(result.is_err());
    let signed = browser.proof("switch", &a.user.id);
    assert!(
        store
            .browser_accounts(
                &browser.config,
                cookie,
                signed,
                Operation::Remove(&a.user.id)
            )
            .await
            .is_err()
    );
    let stale = browser.proof("switch", &a.user.id);
    let b2 = login(&store, "b").await;
    assert_eq!(
        browser
            .apply(&store, Operation::Login(&b2, None))
            .await
            .unwrap()
            .list
            .accounts
            .len(),
        2
    );
    assert!(!valid(&store, &b).await);
    assert!(
        store
            .browser_accounts(
                &browser.config,
                browser.cookie.as_deref(),
                stale,
                Operation::Switch(&a.user.id)
            )
            .await
            .is_err()
    );
    store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE users SET auth_version=auth_version+1 WHERE id=?1",
            params![a.user.id],
        )
        .unwrap();
    assert!(
        browser
            .apply(&store, Operation::Switch(&a.user.id))
            .await
            .is_err()
    );
    assert!(valid(&store, &b2).await);
    let list = browser.apply(&store, Operation::List).await.unwrap().list;
    assert!(
        list.accounts
            .iter()
            .any(|item| item.id == a.user.id && item.expired)
    );
    let first = browser.proof("list", "");
    let mut replay = browser.proof("list", "");
    replay.timestamp_ms = first.timestamp_ms;
    replay.nonce = first.nonce.clone();
    replay.signature = first.signature.clone();
    store
        .browser_accounts(
            &browser.config,
            browser.cookie.as_deref(),
            first,
            Operation::List,
        )
        .await
        .unwrap();
    assert!(
        store
            .browser_accounts(
                &browser.config,
                browser.cookie.as_deref(),
                replay,
                Operation::List
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn session_saved_account_limit_remove_and_browser_only_logout() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut browser = Browser::new(&store).await;
    let mut logins = Vec::new();
    for i in 0..MAX_ACCOUNTS {
        let next = login(&store, &format!("user-{i}")).await;
        browser
            .apply(&store, Operation::Login(&next, None))
            .await
            .unwrap();
        logins.push(next);
    }
    let extra = login(&store, "extra").await;
    assert!(
        browser
            .apply(&store, Operation::Login(&extra, None))
            .await
            .is_err()
    );
    let active = logins.last().unwrap();
    assert!(valid(&store, active).await);
    assert!(
        !browser
            .apply(&store, Operation::Remove(&logins[0].user.id))
            .await
            .unwrap()
            .clear_session
    );
    assert!(valid(&store, active).await);
    assert!(
        browser
            .apply(&store, Operation::Remove(&active.user.id))
            .await
            .unwrap()
            .clear_session
    );
    assert!(!valid(&store, active).await);
    let selected = browser
        .apply(&store, Operation::Switch(&logins[1].user.id))
        .await
        .unwrap()
        .login
        .unwrap();
    let unrelated = login(&store, "user-1").await;
    let (cookie, renew_accounts) = store
        .issue_browser_cookie(&unrelated.access_token, browser.cookie.as_deref())
        .await
        .unwrap();
    assert!(!renew_accounts);
    assert!(
        !store
            .logout_browser(Some(&active.access_token), Some(&cookie))
            .await
            .unwrap()
    );
    assert!(
        store
            .resolve_browser_session(&cookie)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        browser
            .apply(&store, Operation::LogoutAll)
            .await
            .unwrap()
            .list
            .accounts
            .is_empty()
    );
    assert!(!valid(&store, &selected).await);
    assert!(valid(&store, &unrelated).await);
}

#[tokio::test]
async fn session_expiry_is_immediate_while_saved_email_hints_have_bounded_retention() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut browser = Browser::new(&store).await;
    let a = login(&store, "owner").await;
    let b = login(&store, "other").await;
    browser
        .apply(&store, Operation::Login(&b, Some(&a.access_token)))
        .await
        .unwrap();
    let proxy = ProxyRegistry::default();
    for days in [2, 9] {
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE user_sessions SET refresh_expires_at=?2 WHERE user_id=?1",
                params![a.user.id, (Utc::now() - Duration::days(days)).to_rfc3339()],
            )
            .unwrap();
        store
            .cleanup_expired_data(&browser.config, &proxy)
            .await
            .unwrap();
        let saved = browser.apply(&store, Operation::List).await.unwrap().list;
        let hint = saved.accounts.iter().find(|item| item.id == a.user.id);
        if days == 2 {
            assert!(hint.unwrap().expired);
        } else {
            assert!(hint.is_none());
        }
        assert!(
            browser
                .apply(&store, Operation::Switch(&a.user.id))
                .await
                .is_err()
        );
        assert!(valid(&store, &b).await);
    }
}

#[tokio::test]
async fn session_switch_is_not_interactive_even_during_the_client_claim_window() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut browser = Browser::new(&store).await;
    let a = login(&store, "recent").await;
    let b = login(&store, "other").await;
    let original = {
        let c = store.conn.lock().await;
        let session = get_session_by_access_hash(&c, &hash_token(&a.access_token))
            .unwrap()
            .unwrap();
        password_auth::record_email_login(&c, &session.session_id, Utc::now()).unwrap();
        assert!(client_activation::recent(&c, &session.session_id).unwrap());
        session.session_id
    };
    browser
        .apply(&store, Operation::Login(&b, Some(&a.access_token)))
        .await
        .unwrap();
    let resumed = browser
        .apply(&store, Operation::Switch(&a.user.id))
        .await
        .unwrap()
        .login
        .unwrap();
    assert!(resumed.password.as_ref().unwrap().proof_required);
    let session = store
        .resolve_session_by_access_token(&resumed.access_token)
        .await
        .unwrap()
        .unwrap();
    let input =
        serde_json::from_value(serde_json::json!({"newPassword":"valid6","expectedVersion":0}))
            .unwrap();
    let error = store
        .update_password(&browser.config, &session, input, "192.0.2.1")
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("password_proof_required"));
    let renewed = store
        .refresh_session(
            &browser.config,
            RefreshSessionRequest {
                refresh_token: resumed.refresh_token.clone(),
            },
        )
        .await
        .unwrap();
    assert!(renewed.password.as_ref().unwrap().proof_required);
    let c = store.conn.lock().await;
    assert!(!client_activation::recent(&c, &original).unwrap());
    let current = get_session_by_access_hash(&c, &hash_token(&renewed.access_token))
        .unwrap()
        .unwrap();
    assert!(!client_activation::recent(&c, &current.session_id).unwrap());
    let proof_preserved: bool = c.query_row(
        "SELECT u.authenticated_at=o.authenticated_at AND u.email_authenticated_at=o.email_authenticated_at
           AND u.login_event_id=o.login_event_id AND u.auth_method='account_switch'
         FROM user_sessions u,user_sessions o WHERE u.id=?1 AND o.id=?2",
        params![current.session_id, original], |row|row.get(0),
    ).unwrap();
    assert!(proof_preserved);
}
