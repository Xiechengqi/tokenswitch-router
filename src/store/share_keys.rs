//! Router-only credentials. A Share list can only narrow the caller's live ACL.
use super::*;
use crate::market_finance_auth as auth;
use serde_json::{Value, json};

const INVOKE: &str = r#"["share:invoke"]"#;
const DAY_MS: i64 = 86_400_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Rules {
    pub name: String,
    pub share_ids: Vec<String>,
    pub daily_limit_picos: Option<String>,
    pub expires_ms: Option<i64>,
}

fn invalid() -> AppError {
    AppError::BadRequest("Invalid API key settings".into())
}

impl Rules {
    fn check(&mut self, now: i64) -> Result<String, AppError> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty()
            || self.name.eq_ignore_ascii_case(USER_DEFAULT_API_TOKEN_NAME)
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
            || self.share_ids.len() > 500
            || self
                .share_ids
                .iter()
                .any(|s| s.is_empty() || s.trim() != s || s.len() > 256)
            || self
                .expires_ms
                .is_some_and(|v| v <= now || DateTime::from_timestamp_millis(v).is_none())
            || self.daily_limit_picos.as_ref().is_some_and(|s| {
                !s.parse::<i128>()
                    .is_ok_and(|v| v > 0 && v.to_string() == *s)
            })
        {
            return Err(invalid());
        }
        self.share_ids.sort();
        self.share_ids.dedup();
        serde_json::to_string(&self.share_ids).map_err(|_| invalid())
    }
}

fn capacity(c: &Connection, user: &str, now: i64) -> Result<(), AppError> {
    let count: i64 = c.query_row(
        "SELECT count(*) FROM user_api_tokens WHERE user_id=?1
        AND revoked_at IS NULL AND (expires_ms IS NULL OR expires_ms>?2)",
        params![user, now],
        |r| r.get(0),
    )?;
    if count >= 50 {
        return Err(AppError::Coded {status: axum::http::StatusCode::CONFLICT, code:"share_key_limit",
            message:"Disable a key first. Each account can have 50 active keys. 每个账号最多 50 把有效 Key，请先停用一把。".into(), details:json!({})});
    }
    Ok(())
}

pub(crate) fn create(
    c: &Connection,
    user: &str,
    mut rules: Rules,
    now: DateTime<Utc>,
    binding: Option<&str>,
) -> Result<String, AppError> {
    let shares = rules.check(now.timestamp_millis())?;
    capacity(c, user, now.timestamp_millis())?;
    let raw = format!("ccrt_{}", generate_secret(48));
    c.execute(
        "INSERT INTO user_api_tokens(id,user_id,name,token_hash,token_prefix,scopes_json,
        created_at,share_ids_json,daily_limit_picos,expires_ms,client_binding)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            Uuid::new_v4().to_string(),
            user,
            rules.name,
            hash_token(&raw),
            &raw[..14],
            INVOKE,
            now.to_rfc3339(),
            shares,
            rules.daily_limit_picos,
            rules.expires_ms,
            binding
        ],
    )?;
    Ok(raw)
}

pub(crate) fn edit(
    c: &Connection,
    user: &str,
    id: &str,
    mut rules: Rules,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let at = now.timestamp_millis();
    let shares = rules.check(at)?;
    changed(c.execute("UPDATE user_api_tokens SET name=?3,share_ids_json=?4,daily_limit_picos=?5,expires_ms=?6
        WHERE user_id=?1 AND id=?2 AND name!='default' AND revoked_at IS NULL AND (expires_ms IS NULL OR expires_ms>?7)
        AND (client_binding IS NULL OR share_ids_json=?4)",
        params![user,id,rules.name,shares,rules.daily_limit_picos,rules.expires_ms,at])?)
}

pub(crate) fn disable(
    c: &Connection,
    user: &str,
    id: &str,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    changed(c.execute(
        "UPDATE user_api_tokens SET revoked_at=?3 WHERE user_id=?1 AND id=?2
        AND name!='default' AND revoked_at IS NULL",
        params![user, id, now.to_rfc3339()],
    )?)
}

fn changed(n: usize) -> Result<(), AppError> {
    if n == 1 {
        Ok(())
    } else {
        Err(AppError::NotFound("Active API key not found".into()))
    }
}

pub(crate) fn convert(c: &Connection, user: &str, id: &str) -> Result<(), AppError> {
    crate::proxy::client_connection::preserve_legacy(c, user, id)?;
    changed(c.execute("UPDATE user_api_tokens SET name='API Key · ' || token_prefix, scopes_json=?3, token_plaintext=NULL
        WHERE user_id=?1 AND id=?2 AND name='default' AND revoked_at IS NULL",params![user,id,INVOKE])?)
}

pub(crate) fn management(
    c: &Connection,
    user: &str,
    now: DateTime<Utc>,
    reset: bool,
) -> Result<UserApiTokenResetResponse, AppError> {
    if get_default_user_api_token(c, user)?.is_some() != reset {
        return Err(AppError::Conflict(
            "Management key changed. Refresh this page.".into(),
        ));
    }
    if !reset {
        capacity(c, user, now.timestamp_millis())?;
    }
    let (api_token, record) = reset_default_user_api_token(c, user, now)?;
    Ok(UserApiTokenResetResponse {
        api_token,
        token: user_api_token_status(record),
    })
}

impl AppStore {
    pub(crate) async fn with_share_keys<T>(
        &self,
        session: &AuthSession,
        f: impl FnOnce(&Connection, &str, DateTime<Utc>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        self.check_non_market_email(&session.email)?;
        let conn = self.conn.lock().await;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        auth::require_live_session_tx(&tx, session, &now.to_rfc3339())?;
        let value = f(&tx, &session.user_id, now)?;
        tx.commit()?;
        Ok(value)
    }
}

fn picos(s: &str) -> Result<i128, AppError> {
    s.parse()
        .map_err(|_| AppError::Internal("Invalid key usage".into()))
}

pub(crate) fn list(c: &Connection, user: &str, now: DateTime<Utc>) -> Result<Value, AppError> {
    let day = now.timestamp_millis() / DAY_MS;
    let mut stmt=c.prepare("SELECT id,name,token_prefix,share_ids_json,daily_limit_picos,expires_ms,last_used_at,revoked_at,
        client_binding IS NOT NULL,coalesce(max(CASE WHEN d.day=?2 THEN d.usage_picos END),'0'),
        coalesce(max(CASE WHEN d.day=?2 THEN d.requests END),0),coalesce(sum(d.requests),0),
        coalesce(group_concat(d.usage_picos),'0') FROM user_api_tokens t LEFT JOIN share_key_days d
        ON d.key_id=t.id AND d.day BETWEEN ?2-6 AND ?2
        WHERE t.user_id=?1 AND (name!='default' OR revoked_at IS NULL)
        GROUP BY t.id ORDER BY name='default' DESC,t.created_at DESC")?;
    let mut keys = Vec::new();
    for row in stmt.query_map(params![user,day],|r|{
        let name:String=r.get(1)?;
        let end=r.get::<_,Option<i64>>(5)?;
        let status=if r.get::<_,Option<String>>(7)?.is_some(){"disabled"}else if end.is_some_and(|e|e<=now.timestamp_millis()){"expired"}else{"active"};
        Ok((json!({"id":r.get::<_,String>(0)?,"name":name,"management":name==USER_DEFAULT_API_TOKEN_NAME,
            "prefix":r.get::<_,String>(2)?,"shareIds":parse_scopes_json(r.get(3)?)?,
            "dailyLimitPicos":r.get::<_,Option<String>>(4)?,"expiresMs":end,
            "lastUsedAt":r.get::<_,Option<String>>(6)?,"status":status,"clientBound":r.get::<_,bool>(8)?,
            "todayPicos":r.get::<_,String>(9)?,"todayRequests":r.get::<_,i64>(10)?,"weekRequests":r.get::<_,i64>(11)?}),
            r.get::<_,String>(12)?))
    })?{
        let (mut key,amounts)=row?;
        key["weekPicos"]=json!(amounts.split(',').map(picos).sum::<Result<i128,_>>()?.to_string());
        keys.push(key);
    }
    Ok(Value::Array(keys))
}

pub(super) fn lookup(
    c: &Connection,
    hash: &str,
    now: i64,
    catalog: bool,
) -> Result<KeyLookup<UserApiTokenPrincipal>, AppError> {
    let day = now / DAY_MS;
    let row = c
        .query_row(
            "SELECT t.id,t.user_id,u.email_normalized,t.scopes_json,u.status='active',
        t.revoked_at IS NOT NULL,t.expires_ms,t.share_ids_json,t.daily_limit_picos,
        coalesce(d.usage_picos,'0'),t.client_binding
        FROM user_api_tokens t JOIN users u ON u.id=t.user_id
        LEFT JOIN share_key_days d ON d.key_id=t.id AND d.day=?2 WHERE t.token_hash=?1",
            params![hash, day],
            |r| {
                if !r.get::<_, bool>(4)? {
                    return Ok(Err(KeyError::Inactive));
                }
                if r.get::<_, bool>(5)? {
                    return Ok(Err(KeyError::Revoked));
                }
                if r.get::<_, Option<i64>>(6)?.is_some_and(|t| t <= now) {
                    return Ok(Err(KeyError::Expired));
                }
                let limit = r.get::<_, Option<String>>(8)?;
                Ok(Ok((
                    UserApiTokenPrincipal {
                        key_id: Some(r.get(0)?),
                        user_id: r.get(1)?,
                        email: r.get(2)?,
                        scopes: parse_scopes_json(r.get(3)?)?,
                        share_ids: parse_scopes_json(r.get(7)?)?,
                        client_binding: r.get(10)?,
                        has_daily_limit: limit.is_some(),
                    },
                    limit,
                    r.get::<_, String>(9)?,
                )))
            },
        )
        .optional()?;
    let (principal, limit, used) = match row {
        Some(Ok(v)) => v,
        Some(Err(e)) => return Ok(Err(e)),
        None => return Ok(Err(KeyError::Invalid)),
    };
    // Discovery cannot spend the key's daily budget. All scope checks still apply.
    if !catalog
        && let Some(limit) = limit
        && picos(&used)? >= picos(&limit)?
    {
        return Ok(Err(KeyError::DailyLimit((day + 1) * DAY_MS)));
    }
    Ok(Ok(principal))
}

impl UserApiTokenPrincipal {
    pub(crate) fn allows(&self, share: &str) -> bool {
        self.share_ids.is_empty() || self.share_ids.iter().any(|id| id == share)
    }
}

impl AppStore {
    pub(crate) async fn bind_share_key(
        &self,
        request: &str,
        key: &str,
        share: &str,
        installation: &str,
    ) -> Result<(), AppError> {
        self.conn.lock().await.execute(
            "INSERT INTO share_key_requests(request_id,key_id,share_id,installation_id,accepted_at)
            VALUES(?1,?2,?3,?4,?5)",
            params![request, key, share, installation, Utc::now().timestamp()],
        )?;
        Ok(())
    }
}

fn adjust(c: &Connection, key: &str, day: i64, count: i64, delta: i128) -> Result<(), AppError> {
    if count == 0 && delta == 0 {
        return Ok(());
    }
    let prev = c
        .query_row(
            "SELECT usage_picos FROM share_key_days WHERE key_id=?1 AND day=?2",
            params![key, day],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_else(|| "0".into());
    let total = picos(&prev)? + delta;
    c.execute("INSERT INTO share_key_days(key_id,day,requests,usage_picos) VALUES (?1,?2,?3,?4)
        ON CONFLICT(key_id,day) DO UPDATE SET requests=requests+excluded.requests,usage_picos=excluded.usage_picos",
        params![key,day,count,total.to_string()])?;
    Ok(())
}

/// Both regular sync and history recovery call this in the log transaction.
/// Read the accepted revision, including normalized cache TTLs, never the incoming estimate.
pub(super) fn save_log(
    c: &Connection,
    installation: &str,
    log: &ShareRequestLogEntry,
    book: &share_value_quotas::owner_prices::PriceBook,
) -> Result<bool, AppError> {
    use crate::share_daily::breakdown::{USAGE_COLUMNS, amount, usage};
    if !upsert_share_request_log_tx(c, installation, log.clone())? {
        return Ok(false);
    }
    let receipt = c
        .query_row(
            &format!(
                "SELECT {USAGE_COLUMNS},k.key_id,k.day,k.usage_picos,l.is_health_check,l.price_supplier
        FROM share_key_requests k JOIN share_request_logs l ON l.request_id=k.request_id
        AND l.share_id=k.share_id AND l.installation_id=k.installation_id WHERE k.request_id=?1"
            ),
            params![log.request_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    usage(r)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, Option<i64>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, bool>(13)?,r.get::<_,Option<String>>(14)?,
                ))
            },
        )
        .optional()?;
    if let Some((ms, model, (tier, tokens, _), key, old_day, old, health, supplier)) = receipt {
        let day = (!health).then_some(ms / DAY_MS);
        let price = book
            .for_supplier(supplier.as_deref(), &model, ms / 1000)
            .and_then(crate::model_price_catalog::execution_price);
        let cost = amount(price.as_ref(), tier, &tokens);
        let previous = old.as_deref().map(picos).transpose()?.unwrap_or_default();
        if let Some(old_day) = old_day
            && Some(old_day) != day
        {
            adjust(c, &key, old_day, -1, -previous)?;
        }
        if let Some(d) = day {
            let same = old_day == day;
            adjust(
                c,
                &key,
                d,
                i64::from(!same),
                cost.unwrap_or_default() - if same { previous } else { 0 },
            )?;
        }
        c.execute(
            "UPDATE share_key_requests SET day=?2,usage_picos=?3 WHERE request_id=?1",
            params![log.request_id, day, cost.map(|n| n.to_string())],
        )?;
    }
    Ok(true)
}

impl AppStore {
    // Dashboard checks already authenticated the login. No reusable credential
    // is provisioned, and each check still passes the live Share ACL.
    pub(crate) async fn probe_actor(
        &self,
        email: &str,
    ) -> Result<KeyLookup<UserApiTokenPrincipal>, AppError> {
        let email = normalize_email(email)?;
        self.check_non_market_email(&email)?;
        let c = self.conn.lock().await;
        let id = c
            .query_row(
                "SELECT id FROM users WHERE email_normalized=?1 AND status='active'",
                params![email],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id
            .map(|user_id| UserApiTokenPrincipal {
                key_id: None,
                user_id,
                email,
                scopes: vec!["share:invoke".into()],
                share_ids: vec![],
                client_binding: None,
                has_daily_limit: false,
            })
            .ok_or(KeyError::Inactive))
    }

    #[cfg(test)]
    pub(crate) async fn legacy_api_token(
        &self,
        email: &str,
    ) -> Result<UserApiTokenResponse, AppError> {
        let user = self.ensure_user_by_email(email).await?;
        {
            let conn = self.conn.lock().await;
            if let (Some(raw), _) = ensure_default_user_api_token(&conn, &user.id, Utc::now())? {
                conn.execute(
                    "UPDATE user_api_tokens SET token_plaintext=?1 WHERE token_hash=?2",
                    params![raw, hash_token(&raw)],
                )?;
            }
        }
        self.get_default_api_token(email).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{setup_store, test_share_request_log_entry};
    #[tokio::test]
    async fn two_keys_keep_separate_utc_totals_on_replay_corrections_and_expiry() {
        let (store, _) = setup_store("key-meter").await;
        let now = Utc::now();
        let user = store
            .ensure_user_by_email("keys@example.org")
            .await
            .unwrap();
        assert!(store.get_default_api_token(&user.email).await.is_err());
        let book = store.price_book("inst").await.unwrap();
        let c = store.conn.lock().await;
        let rules = || Rules {
            name: "Codex".into(),
            share_ids: vec![],
            daily_limit_picos: Some("1".into()),
            expires_ms: None,
        };
        for name in ["Alice", "Bob"] {
            let raw = create(
                &c,
                &user.id,
                Rules {
                    name: name.into(),
                    ..rules()
                },
                now,
                None,
            )
            .unwrap();
            let hash = hash_token(&raw);
            let actor = lookup(&c, &hash, now.timestamp_millis(), false)
                .unwrap()
                .unwrap();
            let key = actor.key_id.unwrap();
            assert!(
                c.query_row(
                    "SELECT token_plaintext IS NULL FROM user_api_tokens WHERE id=?1",
                    params![key],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
            );
            for i in 0..3 {
                let id = format!("{name}-{i}");
                c.execute("INSERT INTO share_key_requests(request_id,key_id,share_id,installation_id,accepted_at) VALUES(?1,?2,'s','inst',?3)",params![id,key,now.timestamp()]).unwrap();
                let mut log = test_share_request_log_entry(&id, "s", now.timestamp());
                let save = |log: &ShareRequestLogEntry| save_log(&c, "inst", log, &book).unwrap();
                assert!(save(&log));
                save(&log);
                log.usage_revision = 1;
                log.output_tokens = 10;
                save(&log);
                log.usage_revision = 0;
                assert!(!save(&log));
            }
            assert!(matches!(
                lookup(&c, &hash, now.timestamp_millis(), false).unwrap(),
                Err(KeyError::DailyLimit(_))
            ));
            assert!(
                lookup(&c, &hash, now.timestamp_millis() + DAY_MS, false)
                    .unwrap()
                    .is_ok()
            );
            assert!(
                lookup(&c, &hash, now.timestamp_millis(), true)
                    .unwrap()
                    .is_ok()
            );
            let end = now.timestamp_millis() + DAY_MS;
            edit(
                &c,
                &user.id,
                &key,
                Rules {
                    expires_ms: Some(end),
                    ..rules()
                },
                now,
            )
            .unwrap();
            assert!(matches!(
                lookup(&c, &hash, end, true).unwrap(),
                Err(KeyError::Expired)
            ));
            assert!(matches!(
                lookup(&c, &hash, end, false).unwrap(),
                Err(KeyError::Expired)
            ));
        }
        let keys = list(&c, &user.id, now).unwrap();
        assert_eq!(keys.as_array().unwrap().len(), 2);
        for k in keys.as_array().unwrap() {
            assert_eq!(k["todayRequests"], 3);
            assert_eq!(k["weekRequests"], 3);
            let n: String = c
                .query_row(
                    "SELECT usage_picos FROM share_key_requests WHERE key_id=?1 LIMIT 1",
                    params![k["id"].as_str().unwrap()],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(k["todayPicos"], (picos(&n).unwrap() * 3).to_string());
            assert_eq!(k["weekPicos"], k["todayPicos"]);
        }
        for _ in 2..50 {
            create(&c, &user.id, rules(), now, None).unwrap();
        }
        assert!(create(&c, &user.id, rules(), now, None).is_err());
        assert!(create(&c, &user.id, rules(), now + chrono::Duration::days(1), None).is_ok());
    }

    #[tokio::test]
    async fn disabled_priority_leaves_daily_headroom() {
        let (store, _config) = setup_store("key-standard").await;
        let user = store
            .ensure_user_by_email("keys@example.org")
            .await
            .unwrap();
        let now = Utc::now();
        let book = store.price_book("inst").await.unwrap();
        let mut log = test_share_request_log_entry("standard", "s", now.timestamp());
        log.input_tokens = 1000;
        log.output_tokens = 0;
        log.client_service_tier = Some("priority".into());
        log.service_tier_decision = Some("server_disabled".into());
        let price =
            crate::model_price_catalog::execution_price(book.at("gpt-5", now.timestamp()).unwrap())
                .unwrap();
        let tokens = crate::share_value_pricing::ValueTokens {
            fresh_input: 1000,
            ..Default::default()
        };
        let cost = price.price("standard", &tokens).unwrap().usage_picos;
        assert!(price.price("priority", &tokens).unwrap().usage_picos > cost + 1);
        let c = store.conn.lock().await;
        let raw = create(
            &c,
            &user.id,
            Rules {
                name: "Limited".into(),
                share_ids: vec![],
                daily_limit_picos: Some((cost + 1).to_string()),
                expires_ms: None,
            },
            now,
            None,
        )
        .unwrap();
        let hash = hash_token(&raw);
        let actor = lookup(&c, &hash, now.timestamp_millis(), false)
            .unwrap()
            .unwrap();
        c.execute("INSERT INTO share_key_requests(request_id,key_id,share_id,installation_id,accepted_at) VALUES('standard',?1,'s','inst',?2)",params![actor.key_id,now.timestamp()]).unwrap();
        assert!(save_log(&c, "inst", &log, &book).unwrap());
        let used: String = c
            .query_row(
                "SELECT usage_picos FROM share_key_days WHERE key_id=?1",
                params![actor.key_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(used, cost.to_string());
        assert!(
            lookup(&c, &hash, now.timestamp_millis(), false)
                .unwrap()
                .is_ok()
        );
    }
}
