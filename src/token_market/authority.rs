//! A Router veto survives Client rejection and unrelated settings edits.
//! Resuming requires a new explicit grant after the old grant was removed.
use super::*;
use crate::{
    ServerState,
    models::{ShareSettingsPatch, ShareUserGrant, ShareUserGrantEdit},
};
use std::collections::BTreeMap;

pub(super) fn stop_key(installation: &str, share: &str, owner: &str) -> String {
    json!([share, installation, owner]).to_string()
}

pub(super) fn state(
    c: &Connection,
    installation: &str,
    share: &str,
    owner: &str,
    market: &str,
) -> Result<Option<(i64, String)>> {
    Ok(c.batch_row(
        crate::db::By::Stop,
        "SELECT s.seq,s.cleanup,k.value FROM json_each(?1) k JOIN token_market_stops s
         ON s.share_id=k.value->>0 AND s.installation=k.value->>1 AND s.owner=k.value->>2
         WHERE s.market=?2 AND s.resumed_ms IS NULL",
        params![stop_key(installation, share, owner), market],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?)
}

fn current(
    c: &Connection,
    share: &str,
    owner: &str,
    market: &str,
) -> Result<(String, u64, Option<ShareUserGrant>)> {
    let (installation, config, raw): (String, u64, String) = c
        .query_row(
            "SELECT installation_id,config_revision,coalesce(user_grants_json,'{}') FROM shares
 WHERE share_id=?1 AND owner_email=?2 COLLATE NOCASE",
            params![share, owner],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| AppError::Forbidden("Share ownership changed".into()))?;
    let mut grants: BTreeMap<String, ShareUserGrant> = decode(&raw)?;
    Ok((installation, config, grants.remove(market)))
}

pub(crate) fn stop(
    c: &Connection,
    share: &str,
    owner: &str,
    market: &str,
    rev: u64,
    op: &str,
) -> Result<Value> {
    atomic(c, |c| {
        let ts = now();
        let (installation, _, grant) = current(c, share, owner, market)?;
        let previous=c.query_row("SELECT s.seq,s.cleanup,s.resumed_ms IS NULL AND s.installation=?2 AND s.share_id=?3 AND s.owner=?4 AND s.market=?5 AND r.grant_revision=?6,r.child,s.child IS ?1
 FROM token_market_stop_operations r JOIN token_market_stops s ON s.seq=r.seq WHERE r.operation=?1",
 params![op,installation,share,owner,market,rev],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,bool>(2)?,r.get::<_,bool>(3)?,r.get::<_,bool>(4)?))).optional()?;
        if let Some((seq, step, matches, child, current)) = previous {
            if !matches || (child && !current) {
                return Err(AppError::Conflict(
                    "stop operation is stale or changed".into(),
                ));
            }
            if !child {
                return Ok(result(op, seq, &step));
            }
            if grant.as_ref().is_some_and(|g| {
                g.active && g.revision == rev && g.role.starts_with("token_market")
            }) {
                return Ok(result(op, seq, &step));
            }
            return Err(AppError::Conflict("cleanup authorization changed".into()));
        }
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_schedule_versions WHERE operation=?1)
              OR EXISTS(SELECT 1 FROM share_edit_requests WHERE id=?1)",
            params![op],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(AppError::Conflict(
                "operation already used for an edit".into(),
            ));
        }
        if grant.as_ref().map_or(0, |g| g.revision) != rev
            || grant
                .as_ref()
                .is_some_and(|g| g.active && !g.role.starts_with("token_market"))
        {
            return Err(AppError::Conflict("market grant changed".into()));
        }
        c.execute("UPDATE token_market_listings SET retired_ms=?2,reason='withdrawn' WHERE share_id=?1 AND retired_ms IS NULL",params![share,ts])?;
        let seq = if let Some((seq, _)) = state(c, &installation, share, owner, market)? {
            // A fresh seller command may explicitly target the new grant. Invalidate
            // any older child and consent, including an ACK still in transit.
            c.execute("UPDATE token_market_stops SET next_ms=?2,consent=NULL,child=NULL,cleanup='pending',grant_revision=?3 WHERE seq=?1",params![seq,ts,rev])?;
            seq
        } else {
            c.execute("INSERT INTO token_market_stops(operation,installation,share_id,owner,market,grant_revision,stopped_ms,next_ms)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?7)",params![op,installation,share,owner,market,rev,ts])?;
            c.last_insert_rowid()
        };
        c.execute("INSERT INTO token_market_stop_operations(operation,seq,grant_revision) VALUES(?1,?2,?3)",params![op,seq,rev])?;
        audit(
            c,
            owner,
            "stop_supply",
            share,
            json!({"operation":op,"control":seq,"grantRevision":rev}),
            ts,
        )?;
        Ok(result(op, seq, "pending"))
    })
}
fn result(op: &str, seq: i64, step: &str) -> Value {
    json!({"operationId":op,"controlRevision":seq,"acceptingNewOrders":false,"syncState":step,"retryable":matches!(step,"failed"|"changed"),"status":"stopped"})
}
pub(crate) fn consent(
    c: &Connection,
    installation: &str,
    share: &str,
    owner: &str,
    market: &str,
    op: &str,
    active: bool,
) -> Result<()> {
    if c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_stop_operations WHERE operation=?1)",
        params![op],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(AppError::Conflict(
            "operation already used to withdraw supply".into(),
        ));
    }
    if let Some((seq, step)) = state(c, installation, share, owner, market)? {
        if step != "removed" || active {
            return Err(AppError::Conflict(
                "finish removing the previous authorization before re-enrolling".into(),
            ));
        }
        c.execute(
            "UPDATE token_market_stops SET consent=?2 WHERE seq=?1 AND resumed_ms IS NULL",
            params![seq, op],
        )?;
    }
    Ok(())
}

struct Job {
    seq: i64,
    share: String,
    owner: String,
    config: u64,
    rev: u64,
    op: Uuid,
}
fn next(c: &Connection, market: &str, ts: i64) -> Result<Option<Job>> {
    let Some((seq, installation, share, owner, expected)) = c
        .query_row(
            "SELECT seq,installation,share_id,owner,grant_revision FROM token_market_stops
 WHERE resumed_ms IS NULL AND next_ms<=?1 AND market=?2 ORDER BY next_ms LIMIT 1",
            params![ts, market],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, u64>(4)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let row = current(c, &share, &owner, market);
    let (_, config, grant) = match row {
        Ok(r) if r.0 == installation => r,
        Err(AppError::Forbidden(_)) | Ok(_) => {
            c.execute(
                "UPDATE token_market_stops SET cleanup='retired',next_ms=NULL WHERE seq=?1",
                params![seq],
            )?;
            cleanup_signal(c, &share, seq, "retired", ts, true)?;
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    if crate::store::get_active_share_edit(c, &share)?.is_some() {
        c.execute(
            "UPDATE token_market_stops SET next_ms=?2 WHERE seq=?1",
            params![seq, ts + 5000],
        )?;
        return Ok(None);
    }
    let Some(g) = grant.filter(|g| g.active && g.role.starts_with("token_market")) else {
        c.execute(
            "UPDATE token_market_stops SET cleanup='removed',next_ms=NULL WHERE seq=?1",
            params![seq],
        )?;
        cleanup_signal(c, &share, seq, "removed", ts, true)?;
        audit(
            c,
            "router",
            "supply_removed",
            &share,
            json!({"control":seq}),
            ts,
        )?;
        return Ok(None);
    };
    if g.revision != expected {
        c.execute(
            "UPDATE token_market_stops SET cleanup='changed',next_ms=NULL,child=NULL WHERE seq=?1",
            params![seq],
        )?;
        cleanup_signal(c, &share, seq, "cleanup_grant_changed", ts, false)?;
        audit(
            c,
            "router",
            "cleanup_grant_changed",
            &share,
            json!({"control":seq}),
            ts,
        )?;
        return Ok(None);
    }
    let op = Uuid::new_v4();
    c.execute(
        "INSERT INTO token_market_stop_operations VALUES(?1,?2,?3,1)",
        params![op.to_string(), seq, expected],
    )?;
    c.execute(
        "UPDATE token_market_stops SET child=?2,next_ms=?3 WHERE seq=?1",
        params![seq, op.to_string(), ts + 30000],
    )?;
    Ok(Some(Job {
        seq,
        share,
        owner,
        config,
        rev: g.revision,
        op,
    }))
}
fn cleanup_signal(
    c: &Connection,
    share: &str,
    seq: i64,
    cause: &str,
    ts: i64,
    resolved: bool,
) -> Result<()> {
    // A reused Share id or a fresh consent gets its own alert lifecycle.
    if resolved && !c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_audit WHERE subject=?1 AND action IN ('cleanup_grant_changed','supply_cleanup_failed') AND json_extract(details_json,'$.control')=?2)",params![share,seq],|r|r.get::<_,bool>(0))?{return Ok(())}
    crate::market_notifications::owner_signal_tx(
        c,
        "token_review_due",
        "token_market_stop",
        &seq.to_string(),
        json!({"cause":cause,"shareId":share}),
        &time(ts)?,
        resolved,
    )
}
pub(super) fn cleanup(state: &ServerState) -> futures_util::future::BoxFuture<'_, Result<()>> {
    Box::pin(cleanup_unboxed(state))
}

async fn cleanup_unboxed(state: &ServerState) -> Result<()> {
    let email = state.store.market_email.as_str();
    let job = {
        let c = state.store.conn.lock().await;
        atomic(&c, |c| next(c, email, now()))?
    };
    if let Some(j) = job {
        let patch = ShareSettingsPatch {
            user_grant_edits: Some(BTreeMap::from([(
                email.into(),
                ShareUserGrantEdit {
                    expected_revision: j.rev,
                    policy: None,
                },
            )])),
            ..Default::default()
        };
        let result = crate::api::update_share_settings_with_email(
            state,
            &j.share,
            &j.owner,
            crate::models::ShareSettingsUpdateRequest {
                patch,
                base_config_revision: Some(j.config),
                operation_id: Some(j.op),
            },
        )
        .await;
        let c = state.store.conn.lock().await;
        let ts = now();
        atomic(&c, |c| {
            let failed = result.is_err();
            let changed=c.execute("UPDATE token_market_stops SET cleanup=?3,next_ms=?4 WHERE seq=?1 AND child=?2 AND resumed_ms IS NULL AND cleanup!='removed'",params![j.seq,j.op.to_string(),if failed{"failed"}else{"pending"},if failed{ts+60000}else{ts+1000}])?;
            if failed && changed > 0 {
                audit(
                    c,
                    "router",
                    "supply_cleanup_failed",
                    &j.share,
                    json!({"control":j.seq}),
                    ts,
                )?;
                cleanup_signal(c, &j.share, j.seq, "supply_cleanup_failed", ts, false)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Last durable permission immediately before proxy send. No pool is allocated
/// here: this request already holds its slot and the buyer's reservation.
pub(crate) async fn permit(s: &ServerState, d: &Dispatch) -> Result<()> {
    let net = supply::Snapshot::new(s).await;
    let c = s.store.conn.lock().await;
    atomic(&c, |c| {
        let ts = now();
        let m = &d.context;
        inference::verify(c, &d.principal, ts)?;
        billing::require_buyer_tx(c, &d.buyer)?;
        let product = supply::products(c)?
            .into_iter()
            .find(|p| p.enabled && p.model == m.model)
            .and_then(|p| p.variant(d.api))
            .ok_or_else(inactive)?;
        let p = if d.principal.key == "web" {
            product
        } else {
            let rules = keys::usable_tx(c, &d.principal.key, ts)?;
            keys::product(&rules, product)?
        };
        let supplier = m
            .admission
            .as_ref()
            .map_or(&m.provider_type, |a| &a.supplier);
        let live = p.coefficient(supplier).ok_or_else(inactive)?;
        let rates = billing::Rates::read(c, &m.order_id)?;
        billing::quote_tx(c, &m.order_id, &rates, supplier, live, ts, None)?;
        let mut items = crate::store::matching_share(c, &d.share, &d.email)?;
        items.retain(|(i, x)| *i == d.installation && x.share_id == d.share);
        let rejected =
            |reason| AppError::coded_conflict(reason, "supply window no longer valid", json!({}));
        if ts >= m.expires_at_ms {
            return Err(rejected("schedule_closed"));
        }
        let Some((install, share)) = items.first() else {
            return Err(rejected("supply_changed"));
        };
        let current = net.schedule(c, install, share, &d.email, ts)?;
        if current.problem == Some("clock_skew") {
            return Err(rejected("clock_skew"));
        }
        if current.window(ts) != Some(d.window) {
            return Err(rejected("schedule_changed"));
        }
        let eligible = supply::evaluate(c, &s.store, &net, &items, &p, ts, supply::View::Dispatch)?;
        let Some(offer) = eligible.offers.iter().find(|o| {
            o.pool == m.pool
                && o.binding.api == d.api
                && m.app == d.api.app()
                && o.binding.revision == m.config_revision
                && o.binding.grant_revision == m.grant_revision
                && o.binding.provider == m.provider_id
                && o.binding.provider_type == m.provider_type
                && o.binding.admission == m.admission
        }) else {
            // Withdrawal, changed grants and pending edits are local vetoes.
            // No bytes left the Router and this is not a Client outage.
            return Err(rejected("supply_changed"));
        };
        if let Some(started) = rates.trial_day {
            trial::require_finance(c, &d.buyer)?;
            if !offer.allow_trial
                || !trial::enabled(c)?
                || !trial::can_give(c, &offer.seller, started, Some(&m.order_id))?
            {
                return Err(rejected("supply_changed"));
            }
        }
        if !supply::confirm_seller(c, offer, ts)? {
            return Err(rejected("supply_changed"));
        }
        let ts = now();
        if ts >= m.expires_at_ms || d.window.start.is_some_and(|start| ts < start) {
            return Err(rejected("schedule_closed"));
        }
        let source = d.api.source(share);
        // Pin the receipt policy to the signed execution path. Never
        // reinterpret existing orders when the registry gains a driver.
        let require_receipt = d.api.requires_receipt(share);
        if require_receipt && !evidence::strict(c, &m.order_id)? {
            return Err(rejected("supply_changed"));
        }
        let permission = encode(
            &json!({"requireReceipt":require_receipt,"metered":d.api.metered(share),"execution":source.and_then(|v|v.execution.as_ref()),"model":m.model,"api":d.api,"supplier":supplier,"productRevision":p.revision,
            "profile":source.map(|v|&v.profile),"driver":source.map(|v|&v.driver),"providerType":m.provider_type,
            "grantRevision":m.grant_revision,"allowed":p.sources.keys().collect::<Vec<_>>(),"seller":offer.seller,
            "share":d.share,"installation":d.installation,"pool":m.pool,
            "listing":source.and_then(|v|v.listing.as_ref()),"binding":source.map(|v|&v.binding),"consent":source.and_then(|v|v.consent.as_ref())}),
        )?;
        if c.execute("UPDATE token_market_attempts SET permit_ms=?2,permit_deadline_ms=?8,permit_source=?12 WHERE id=?1 AND schedule_revision=?9 AND window_end_ms IS ?10 AND window_start_ms IS ?11 AND permit_ms IS NULL AND finished_ms IS NULL AND binding=?3
 AND EXISTS(SELECT 1 FROM token_market_attempts first,json_each(first.initial_sources) j WHERE first.order_id=?4 AND first.position=1 AND j.value=?13)
 AND EXISTS(SELECT 1 FROM token_market_orders WHERE id=?4 AND buyer=?5 AND key_id=?6 AND status='active' AND attempt_id=?1 AND cancel_ms IS NULL AND deadline_ms>?2 AND seller=?7 AND api=json_extract(binding,'$.api') AND order_deadline_ms=deadline_ms AND ?8=min(deadline_ms,coalesce(?10,deadline_ms),coalesce(json_extract(binding,'$.admission.validUntil'),deadline_ms)))",
 params![d.attempt,ts,encode(&offer.binding)?,m.order_id,d.buyer,d.principal.key,offer.seller,m.expires_at_ms,d.window.revision,d.window.end,d.window.start,permission,supplier])?!=1{return Err(inactive())}
        Ok(())
    })
}
