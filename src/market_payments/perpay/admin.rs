use super::*;

async fn owner(state: &ServerState, headers: &HeaderMap) -> Result<(), AppError> {
    let user = crate::api::require_admin_session(state, headers).await?;
    if !crate::api::is_finance_owner(&state.config, &user.email) {
        return Err(AppError::Forbidden("Router owner required".into()));
    }
    Ok(())
}
fn channel(c: &Connection) -> Result<Option<String>, AppError> {
    c.query_row("SELECT id FROM market_payment_channels WHERE gateway_kind='perpay' AND archived_at IS NULL",[],|r|r.get(0)).optional().map_err(db_error("PerPay channel"))
}
pub(super) async fn summary(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<review::Filter>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    owner(&state, &headers).await?;
    let c = state.store.conn.lock().await;
    let result = summary_tx(&c, &query, &topup_base_url(&state))?;
    Ok((no_store(), Json(result)))
}

pub(super) fn summary_tx(
    c: &Connection,
    query: &review::Filter,
    router_origin: &str,
) -> Result<Value, AppError> {
    let mut result = json!({"channel":null,"routerOrigin":router_origin,"orders":[]});
    if let Some(id) = channel(c)? {
        let view = channel_view_tx(c, &id)?;
        let config=c.query_row("SELECT origin,site_id,client_id,webhook_key_id FROM market_perpay_revisions WHERE channel_id=?1 AND revision=?2",params![id,view.current_revision],|r|Ok(json!({
          "origin":r.get::<_,String>(0)?,"siteId":r.get::<_,String>(1)?,"clientId":r.get::<_,String>(2)?,"webhookKeyId":r.get::<_,String>(3)?
        }))).map_err(db_error("read PerPay configuration"))?;
        result["channel"] = json!(view);
        result["config"] = config;
        result["notifyUrl"] = json!(format!("{}/v1/payment-webhooks/perpay/{id}", router_origin));
        result["orders"] = review::list(c, query)?;
        let ts = Utc::now().timestamp();
        let fx = crate::market_fx::load_snapshot(c, 0)?;
        let fx_ready = Quote::new(c, 100, ts).is_ok();
        result["health"] = c
            .query_row(
                "SELECT COUNT(*),COALESCE(?1-MIN(next_check),0)
             FROM market_perpay_orders WHERE next_check<=?1 AND lease_until<=?1",
                params![ts],
                |r| {
                    Ok(json!({
                        "due":r.get::<_,i64>(0)?, "oldestSeconds":r.get::<_,i64>(1)?,
                        "rejected":webhook::rejected(), "lastLookupMs":client::last_lookup_ms(),
                        "sourceAgeSeconds":fx.source_timestamp.map(|v|ts.saturating_sub(v).max(0)),
                        "fetchedAgeSeconds":fx.fetched_at.map(|v|ts.saturating_sub(v).max(0)),
                        "fxReady":fx_ready
                    }))
                },
            )
            .map_err(db_error("read PerPay monitoring"))?;
        result["stats"]=c.query_row(
            "SELECT COUNT(*),COUNT(CASE WHEN o.create_last_error_code='amount_slots_exhausted' THEN 1 END),
                (SELECT COUNT(*) FROM market_topup_orders a WHERE a.channel_id=?1 AND a.status IN ('creating','create_unknown')),
                (SELECT COUNT(*) FROM market_perpay_orders WHERE review_reason IS NOT NULL)
             FROM market_topup_orders o WHERE o.channel_id=?1 AND julianday(o.created_at)>=julianday('now')-1",
            params![id],
            |r| Ok(json!({
                "requests":r.get::<_,i64>(0)?, "busy":r.get::<_,i64>(1)?,
                "unknown":r.get::<_,i64>(2)?, "review":r.get::<_,i64>(3)?
            })),
        ).map_err(db_error("PerPay stats"))?;
        result["creditPaused"] = json!(credit_paused(c, &id)?);
        let mut capacity=c.prepare("SELECT fx.cny_fen,COUNT(*),COUNT(CASE WHEN o.create_last_error_code='amount_slots_exhausted' THEN 1 END)
            FROM market_topup_orders o JOIN market_perpay_quotes fx ON fx.quote_id=o.quote_id
            WHERE o.channel_id=?1 AND julianday(o.created_at)>=julianday('now')-1
            GROUP BY fx.cny_fen ORDER BY 3 DESC,2 DESC LIMIT 10").map_err(db_error("prepare PerPay capacity"))?;
        result["capacity"]=Value::Array(capacity.query_map(params![id],|r| Ok(json!({"fen":r.get::<_,i64>(0)?,"total":r.get::<_,i64>(1)?,"busy":r.get::<_,i64>(2)?}))).map_err(db_error("PerPay capacity"))?.collect::<Result<Vec<_>,_>>().map_err(db_error("read PerPay capacity"))?);
        let mut events=c.prepare("SELECT event_id,outcome,received_at FROM market_perpay_deliveries WHERE outcome IN ('orphan','conflict') ORDER BY rowid DESC LIMIT 20").map_err(db_error("prepare PerPay exceptions"))?;
        result["exceptions"]=Value::Array(events.query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"outcome":r.get::<_,String>(1)?,"time":r.get::<_,String>(2)?}))).map_err(db_error("query PerPay exceptions"))?.collect::<Result<Vec<_>,_>>().map_err(db_error("read PerPay exceptions"))?);
        result["orphans"]=c.query_row("SELECT COUNT(DISTINCT event_id) FROM market_perpay_deliveries WHERE outcome IN ('orphan','conflict')",[],|r|r.get::<_,i64>(0)).map(Value::from).map_err(db_error("PerPay quarantined deliveries"))?;
    }
    Ok(result)
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    origin: String,
    site_id: String,
    client_id: String,
    webhook_key_id: String,
    api_secret: String,
    webhook_secret: String,
    expected_version: i64,
}
fn check_status(s: &client::Status) -> Result<(), AppError> {
    if s.status != "ready" || s.code.is_some() || !s.accepting_orders || !s.notifications_enabled {
        return Err(AppError::coded_conflict(
            "PERPAY_NOT_READY",
            "PerPay site or callbacks not ready",
            json!({"code":s.code,"notificationsEnabled":s.notifications_enabled}),
        ));
    }
    Ok(())
}
pub(super) async fn configure(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<Config>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let actor = crate::market_finance_auth::write_owner_session(&state, &headers).await?;
    client::origin(&topup_base_url(&state))?;
    let base = client::origin(&input.origin)?;
    let id_ok = |s: &str| {
        (3..=64).contains(&s.len())
            && s.as_bytes()[0].is_ascii_alphanumeric()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    if !id_ok(&input.client_id)
        || !id_ok(&input.site_id)
        || Uuid::parse_str(&input.webhook_key_id).is_err()
        || input.api_secret == input.webhook_secret
    {
        return Err(AppError::BadRequest(
            "invalid PerPay identity or keys".into(),
        ));
    }
    client::secret(&input.api_secret)?;
    client::secret(&input.webhook_secret)?;
    let merchant_id = client::merchant_id(&base, &input.site_id);
    let cl = {
        let c = state.store.conn.lock().await;
        crate::market_finance_auth::require_live_session_tx(&c, &actor, &now())?;
        let (channel, revision) = match channel(&c)? {
            None if input.expected_version == 0 => (format!("pp_{}", Uuid::new_v4().simple()), 1),
            Some(id) => {
                let rev = editable_revision_tx(&c, &id, input.expected_version)?;
                let prev = Client::load(&c, &state.market_payments, &id, rev)?;
                if prev.origin != base || prev.site != input.site_id {
                    return Err(conflict());
                }
                if prev.key_id == input.webhook_key_id
                    && prev
                        .credentials
                        .webhook_secret
                        .as_deref()
                        .map(String::as_str)
                        != Some(&input.webhook_secret)
                {
                    return Err(AppError::BadRequest(
                        "rotated webhook secret needs a new Key ID".into(),
                    ));
                }
                (id, rev + 1)
            }
            _ => return Err(conflict()),
        };
        Client {
            channel,
            revision,
            origin: base,
            site: input.site_id.clone(),
            client_id: input.client_id.clone(),
            key_id: input.webhook_key_id.clone(),
            merchant: sha(merchant_id),
            credentials: Credentials {
                key_id: super::KEY_ID.into(),
                api_secret: Zeroizing::new(input.api_secret.clone()),
                webhook_secret: Some(Zeroizing::new(input.webhook_secret.clone())),
            },
        }
    };
    // A paused site may still need a key change for outstanding orders.
    let status = cl.status().await?;
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin PerPay configuration"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &actor, &now())?;
    save(&tx, &state.market_payments, &cl, input.expected_version)?;
    audit_tx(
        &tx,
        &actor.user_id,
        "perpay_configured",
        "payment_channel",
        &cl.channel,
        None,
        &now(),
    )?;
    tx.commit().map_err(db_error("save PerPay configuration"))?;
    Ok((
        no_store(),
        Json(
            json!({"ready":check_status(&status).is_ok(),"notificationsEnabled":status.notifications_enabled,"code":status.code}),
        ),
    ))
}

pub(super) fn save(
    c: &Connection,
    runtime: &MarketPaymentsRuntime,
    cl: &Client,
    version: i64,
) -> Result<(), AppError> {
    let id = &cl.channel;
    let rev = cl.revision;
    let time = now();
    if rev == 1 {
        if version != 0 || channel(c)?.is_some() {
            return Err(conflict());
        }
        c.execute("INSERT INTO market_payment_channels(id,gateway_kind,display_name,current_revision,created_at,updated_at) VALUES(?1,'perpay','Alipay',1,?2,?2)",params![id,time]).map_err(db_error("add PerPay channel"))?;
    } else {
        let until =
            (Utc::now() + chrono::Duration::minutes(WEBHOOK_KEY_GRACE_MINUTES)).to_rfc3339();
        let changed=c.execute("UPDATE market_payment_channels SET current_revision=?2,previous_webhook_revision=current_revision,previous_webhook_valid_until=?3,webhook_verified_at=NULL,webhook_verified_revision=NULL,api_reverify_required=0,version=version+1,updated_at=?4,rollout_state='off',promoted_at=NULL WHERE id=?1 AND version=?5 AND current_revision=?2-1 AND gateway_kind='perpay' AND archived_at IS NULL",params![id,rev,until,time,version]).map_err(db_error("rotate PerPay channel"))?;
        if changed != 1 {
            return Err(conflict());
        }
    }
    let fp = &cl.merchant;
    let (a, an) = runtime
        .cipher
        .seal(&cl.credentials.api_secret, &aad(id, rev, fp, "api"))?;
    let (w, wn) = runtime.cipher.seal(
        cl.credentials
            .webhook_secret
            .as_ref()
            .ok_or_else(conflict)?,
        &aad(id, rev, fp, "webhook"),
    )?;
    c.execute("INSERT INTO market_payment_channel_revisions(channel_id,revision,merchant_id,merchant_fingerprint,api_key_id,api_secret_ciphertext,api_secret_nonce,webhook_secret_ciphertext,webhook_secret_nonce,key_version,verified_at,created_at,webhook_mode) VALUES (?1,?2,?3,?4,?11,?5,?6,?7,?8,?9,?10,?10,'signed')",params![id,rev,client::merchant_id(&cl.origin,&cl.site),fp,a,an,w,wn,runtime.cipher.version,time,KEY_ID]).map_err(db_error("seal PerPay keys"))?;
    c.execute("INSERT INTO market_perpay_revisions(channel_id,revision,origin,site_id,client_id,webhook_key_id,credit_paused) VALUES(?1,?2,?3,?4,?5,?6,COALESCE((SELECT credit_paused FROM market_perpay_revisions WHERE channel_id=?1 AND revision=?2-1),0))",params![id,rev,cl.origin,cl.site,cl.client_id,cl.key_id]).map_err(db_error("bind PerPay identity"))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Rollout {
    mode: String,
    expected_version: i64,
}

pub(super) async fn rollout(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<Rollout>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let actor = crate::market_finance_auth::write_owner_session(&state, &headers).await?;
    let cl = {
        let c = state.store.conn.lock().await;
        let id = channel(&c)?.ok_or_else(conflict)?;
        Client::current(&c, &state.market_payments, &id)?
    };
    if matches!(input.mode.as_str(), "canary" | "live") {
        client::origin(&topup_base_url(&state))?;
        check_status(&cl.status().await?)?;
    }
    let c = state.store.conn.lock().await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin PerPay rollout"))?;
    crate::market_finance_auth::require_live_session_tx(&tx, &actor, &now())?;
    set_mode(&tx, &cl, &input.mode, input.expected_version)?;
    audit_tx(
        &tx,
        &actor.user_id,
        "perpay_rollout",
        "payment_channel",
        &cl.channel,
        Some(&input.mode),
        &now(),
    )?;
    tx.commit().map_err(db_error("commit PerPay rollout"))?;
    Ok((no_store(), Json(json!({"mode":input.mode}))))
}
pub(super) fn credit_paused(c: &Connection, id: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT r.credit_paused FROM market_perpay_revisions r JOIN market_payment_channels c
        ON c.id=r.channel_id AND c.current_revision=r.revision WHERE c.id=?1",
        params![id],
        |r| r.get(0),
    )
    .map_err(db_error("read PerPay credit switch"))
}
pub(super) fn set_mode(
    c: &Connection,
    cl: &Client,
    mode: &str,
    version: i64,
) -> Result<(), AppError> {
    let id = &cl.channel;
    if editable_revision_tx(c, id, version)? != cl.revision {
        return Err(conflict());
    }
    if matches!(mode, "pause" | "resume") {
        c.execute("UPDATE market_perpay_revisions SET credit_paused=?3 WHERE channel_id=?1 AND revision=?2",params![id,cl.revision,mode=="pause"]).map_err(db_error("change PerPay credit switch"))?;
        c.execute("UPDATE market_payment_channels SET rollout_state='off',version=version+1,updated_at=?2 WHERE id=?1",params![id,now()]).map_err(db_error("pause PerPay sales"))?;
        return Ok(());
    }
    if !matches!(mode, "off" | "canary" | "live") || (mode != "off" && credit_paused(c, id)?) {
        return Err(conflict());
    }
    if mode != "off" {
        require_single_active_method_tx(c, id)?;
        Quote::new(c, 100, Utc::now().timestamp())?;
        let v = channel_view_tx(c, id)?;
        if !v.verified {
            return Err(conflict());
        }
        if mode == "live" {
            let proven:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM market_verified_topup_evidence e
            JOIN market_perpay_orders p ON p.order_id=e.id AND p.review_reason IS NULL AND p.payment_status='CONFIRMED'
            JOIN market_perpay_deliveries d ON d.order_id=e.id AND d.event_type='PAYMENT_CONFIRMED' AND d.outcome='accepted'
            JOIN market_perpay_receipts r ON r.order_id=e.id AND r.order_version=d.order_version
            WHERE e.channel_id=?1 AND e.channel_revision=?2 AND d.key_revision=?2 AND p.verified_version>=p.notified_version
            AND p.refund_status='NONE' AND p.basis='INFERRED'
            AND NOT EXISTS(SELECT 1 FROM market_perpay_decisions a WHERE a.order_id=e.id)
            AND NOT EXISTS(SELECT 1 FROM market_topup_owner_actions a WHERE a.order_id=e.id))",
            params![id,cl.revision],|r|r.get(0)).map_err(db_error("verify PerPay live proof"))?;
            if !v.webhook_verified || !proven {
                return Err(AppError::coded_conflict(
                    "PERPAY_PROOF_REQUIRED",
                    "A verified test payment and signed callback are required",
                    json!({}),
                ));
            }
        }
    }
    c.execute("UPDATE market_payment_channels SET rollout_state=?2,version=version+1,updated_at=?3,promoted_at=CASE WHEN ?2='live' THEN ?3 END WHERE id=?1",params![id,mode,now()]).map_err(db_error("update PerPay rollout"))?;
    Ok(())
}
pub(super) async fn event(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    owner(&state, &headers).await?;
    let cl = {
        let c = state.store.conn.lock().await;
        Client::current(
            &c,
            &state.market_payments,
            &channel(&c)?.ok_or_else(conflict)?,
        )?
    };
    let v = cl.event(id).await.map_err(|_| unavailable())?;
    Ok((
        no_store(),
        Json(
            json!({"eventId":v["event_id"],"orderId":v["order_id"],"version":v["order_version"],"eventType":v["event_type"],"createdAt":v["created_at"]}),
        ),
    ))
}
