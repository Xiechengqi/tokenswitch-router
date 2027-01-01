use super::*;
use futures_util::{StreamExt, stream};
use std::time::Duration as Delay;

pub(super) fn iso(sec: i64) -> Result<String, AppError> {
    chrono::DateTime::from_timestamp(sec, 0)
        .map(|d| d.to_rfc3339())
        .ok_or_else(|| conflict("invalid lease timestamp"))
}
pub(super) fn fence(
    c: &Connection,
    installation: &str,
    id: &str,
    now: i64,
) -> Result<(), AppError> {
    let time = iso(now)?;
    if current(c, installation)?.is_none_or(|r| r.id != id || r.cutoff.is_some()) {
        return Ok(());
    }
    let seq = advance(c, installation)?;
    c.execute("UPDATE online_client_leases SET state='ending',sequence=?2,cutoff_at=?3 WHERE id=?1 AND cutoff_at IS NULL",params![id,seq,now]).market()?;
    crate::public_hosts::tombstone_subject(c, crate::namespace::PublicHostKind::Client, id)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    c.execute("UPDATE share_market_listings SET status='closed',updated_at=?2 WHERE status='active' AND share_id IN(SELECT share_id FROM online_client_share_bindings WHERE lease_id=?1)",params![id,time]).market()?;
    queue(
        c,
        installation,
        seq,
        json!({"operation":"fence","leaseId":id}),
    )?;
    // Persist the cutoff and revoke public access even if a wallet is frozen.
    // The ending lease is the durable retry record for the financial snapshot.
    c.execute_batch("SAVEPOINT online_automatic_exit")
        .market()?;
    match automatic_exit_tx(c, id, now) {
        Ok(()) => c.execute_batch("RELEASE online_automatic_exit").market()?,
        Err(error) => {
            c.execute_batch("ROLLBACK TO online_automatic_exit; RELEASE online_automatic_exit")
                .market()?;
            tracing::warn!(lease_id=id, %error, "Client access revoked; termination accounting deferred");
        }
    }
    Ok(())
}
/// Capture the cause before acceptance clears the renewal policy and suspension.
/// An earlier termination (such as the buyer leaving) still wins in accept_tx.
pub(super) fn automatic_exit_tx(c: &Connection, id: &str, cutoff: i64) -> Result<(), AppError> {
    let (seller, reason): (String, String) = c.query_row(
        &format!("SELECT r.seller_id, CASE
           WHEN r.reclaim_effective_at<=?2 AND r.reclaim_cancelled_at IS NULL AND r.reclaim_reason='idle'
             THEN CASE WHEN r.reclaim_mode='immediate' THEN 'unused' ELSE 'idle' END
           WHEN r.reclaim_effective_at<=?2 AND r.reclaim_cancelled_at IS NULL THEN 'provider_reclaim'
           WHEN c.renewal_policy='automatic' AND pc.lease_id IS NOT NULL AND ({}) IS NULL
             AND unixepoch(p.period_end)<=?2 THEN 'client_price_unconfirmed'
           WHEN c.after_trial='end' AND c.paid_started_at IS NULL AND c.trial_seconds_remaining=0 THEN 'trial_completed'
           WHEN c.status='ending' AND (
                 (c.renewal_policy='automatic' AND c.paid_started_at IS NOT NULL AND p.status='closed'
                  AND unixepoch(p.period_end)<=?2)
                 OR (c.paid_started_at IS NULL AND c.after_trial='continue'
                     AND c.trial_seconds_remaining=0 AND c.activated_at IS NOT NULL)) THEN 'insufficient_funds'
           WHEN r.grant_until<=?2 AND (c.status='trialing'
             OR (c.status='active' AND unixepoch(p.period_end)>?2)) THEN 'client_unreachable'
           ELSE 'workspace_expired' END
         FROM online_client_leases r {LEASE_TERM_JOINS} {} WHERE r.id=?1",price_changes::NEXT_PRICE,price_changes::PRICE_JOIN),
        params![id,cutoff], |r| Ok((r.get(0)?,r.get(1)?)),
    ).market()?;
    let actor = (reason == "provider_reclaim").then_some(seller.as_str());
    crate::client_market_termination::accept_tx(c, id, actor, &reason, None, &iso(cutoff)?)
}

fn children_finished(c: &Connection, id: &str, at: &str) -> Result<bool, AppError> {
    let mut stmt=c.prepare("SELECT s.id,s.service_started_at FROM share_market_subscriptions s JOIN online_client_share_bindings b ON b.share_id=s.share_id
        WHERE b.lease_id=?1 AND s.status NOT IN ('released','grant_failed')").market()?;
    let subs = stmt
        .query_map(params![id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?;
    for (sub, started) in &subs {
        if started.is_some() {
            crate::share_market_termination::parent_release_tx(c, sub, at)?;
        } else {
            crate::share_market::request_termination_revoke_tx(c, sub, at)?;
        }
    }
    let pending:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM share_market_terminations t JOIN online_client_share_bindings b ON b.share_id=t.share_id
        WHERE b.lease_id=?1 AND (json_extract(t.payload_json,'$.revokedAt') IS NULL OR t.status='finance_pending'))",params![id],|r|r.get(0)).market()?;
    Ok(subs.is_empty() && !pending)
}

/// Local self-cleanup margin only. The contract controls access and billing.
pub(super) const RENEWAL_GRACE_SECS: i64 = 72 * 3600;
// Refresh halfway through the extra day to keep 72 hours even between probes.
pub(super) const TRIAL_GRANT_SECS: i64 = RENEWAL_GRACE_SECS + 24 * 3600;

/// A seller's Client that never returns must not hold the buyer's money. Access
/// and billing stopped at the cutoff; after this long the termination settles
/// without the cleanup receipt, which still gates relisting.
pub(super) const OFFLINE_SETTLEMENT_SECS: i64 = 86_400;

fn settle_offline(c: &Connection, lease: &str, cutoff: i64, now: i64) -> Result<(), AppError> {
    let installation: String = c
        .query_row(
            "SELECT installation_id FROM online_client_leases WHERE id=?1",
            params![lease],
            |r| r.get(0),
        )
        .market()?;
    c.execute_batch("SAVEPOINT online_offline_settlement")
        .market()?;
    // The fence defers the termination record when accounting fails; record
    // it now at the original cutoff. An existing record wins.
    let settled = automatic_exit_tx(c, lease, cutoff).and_then(|()| {
        crate::client_market_termination::settle_unconfirmed_cleanup_tx(
            c,
            lease,
            &installation,
            &iso(now)?,
        )
    });
    match settled {
        Ok(settled) => {
            c.execute_batch("RELEASE online_offline_settlement")
                .market()?;
            if settled {
                tracing::info!(
                    lease_id = lease,
                    "settled ending lease without cleanup receipt"
                );
            }
        }
        Err(error) => {
            c.execute_batch(
                "ROLLBACK TO online_offline_settlement; RELEASE online_offline_settlement",
            )
            .market()?;
            tracing::debug!(lease_id = lease, %error, "offline settlement deferred");
        }
    }
    Ok(())
}

// Offline parents can stay in 'ending' or 'cleaning' indefinitely: a Client
// can drop after acknowledging the fence and before the cleanup receipt. Walk
// the index across ticks so their pending receipts cannot starve later
// third-party refunds.
fn next_exiting_batch(c: &Connection, after: &mut String) -> Result<Vec<(String, i64)>, AppError> {
    const BATCH_SIZE: usize = 100;
    let mut stmt = c
        .prepare(
            "SELECT id,cutoff_at FROM online_client_leases
         WHERE state IN ('ending','cleaning') AND cutoff_at IS NOT NULL AND id>?1 ORDER BY id LIMIT ?2",
        )
        .market()?;
    let rows = stmt
        .query_map(params![after.as_str(), BATCH_SIZE as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?;
    if rows.len() == BATCH_SIZE {
        after.clone_from(&rows[BATCH_SIZE - 1].0);
    } else {
        after.clear();
    }
    Ok(rows)
}
struct Pending {
    seq: i64,
    command: Value,
}
struct Rental {
    id: String,
    state: String,
    buyer: String,
    seller: String,
    email: String,
    /// Internal handle: names the lease's entry-gate public host.
    #[cfg_attr(not(test), allow(dead_code))]
    alias: String,
    /// Public name the tenant uses, and the `alias` the Client's grant holds:
    /// the Client's own subdomain, or the lease's `rent-` alias for legacy
    /// leases.
    label: String,
    until: i64,
    cutoff: Option<i64>,
    management_version: i64,
}
fn current(c: &Connection, id: &str) -> Result<Option<Rental>, AppError> {
    c.query_row("SELECT id,state,buyer_id,seller_id,tenant_email,alias,grant_until,cutoff_at,management_version,coalesce(host_label,alias) FROM online_client_leases WHERE installation_id=?1 AND released_at IS NULL",
        params![id],|r|Ok(Rental{id:r.get(0)?,state:r.get(1)?,buyer:r.get(2)?,seller:r.get(3)?,email:r.get(4)?,alias:r.get(5)?,until:r.get(6)?,cutoff:r.get(7)?,management_version:r.get(8)?,label:r.get(9)?})).optional().market()
}
fn take_work(c: &Connection, id: &str) -> Result<(i64, Option<Pending>, Value), AppError> {
    let seq = c
        .query_row(
            "SELECT sequence FROM online_client_listings WHERE installation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .market()?;
    let p:Option<(i64,String)>=c.query_row("SELECT sequence,request_json FROM online_client_operations WHERE installation_id=?1 AND next_attempt<=unixepoch()",params![id],|r|Ok((r.get(0)?,r.get(1)?))).optional().market()?;
    let p = p
        .map(|(seq, v)| serde_json::from_str(&v).map(|command| Pending { seq, command }))
        .transpose()
        .map_err(|e| AppError::Internal(format!("corrupt Client operation: {e}")))?;
    c.execute(
        "UPDATE online_client_listings SET next_probe=(unixepoch()/300+1)*300 + abs(random()%25) WHERE installation_id=?1",
        params![id],
    )
    .market()?;
    if p.is_some() {
        c.execute("UPDATE online_client_operations SET next_attempt=unixepoch()+min(120,5*(attempts+1)),attempts=attempts+1,last_attempt_at=unixepoch() WHERE installation_id=?1",params![id]).market()?;
    }
    let mut ack=c.query_row("SELECT r.id,r.receipt_ack_json FROM online_client_leases r WHERE installation_id=?1 AND released_at IS NULL",params![id],|r|Ok(json!({"leaseId":r.get::<_,String>(0)?,"received":serde_json::from_str::<Value>(&r.get::<_,String>(1)?).unwrap_or_default()}))).optional().market()?.unwrap_or_else(||json!({}));
    let refresh_hardware:bool=c.query_row("SELECT coalesce(hardware_at,0)<=unixepoch()-3600 FROM online_client_listings WHERE installation_id=?1",params![id],|r|r.get(0)).market()?;
    if refresh_hardware {
        ack["hardware"] = json!(true);
    }
    Ok((seq, p, ack))
}
fn record(c: &Connection, lease: &Rental, events: &[AccessEvent]) -> Result<(), AppError> {
    for e in events.iter().take(1024) {
        if e.id.len() != 32
            || !e.id.bytes().all(|b| b.is_ascii_hexdigit())
            || e.occurrences == Some(0)
            || !matches!(
                e.kind.as_str(),
                "assistance"
                    | "terminal"
                    | "restart"
                    | "upgrade"
                    | "rollback"
                    | "host_settings"
                    | "tenant_upgrade"
                    | "tenant_auto_upgrade"
                    | "tenant_restart"
                    | "tenant_rollback"
            )
        {
            return Err(conflict("invalid workspace access receipt"));
        }
        let inserted = c.execute("INSERT OR IGNORE INTO online_client_events(lease_id,event_key,kind,recorded_at,occurrences) VALUES(?1,?2,?3,?4,?5)",params![lease.id,e.id,e.kind,e.at,e.occurrences.unwrap_or(1)]).market()?;
        // Use the first receipt time. A delayed receipt must protect the tenant
        // even if the machine clock is behind. Replays do not count again.
        if inserted == 1 && e.kind.starts_with("tenant_") {
            idle::touch_tx(c, &lease.id, &lease.buyer, stamp())?;
        }
        c.execute("INSERT OR IGNORE INTO user_notification_events(id,scope,recipient_email,category,event_kind,object_kind,object_id,payload_json,created_at_ms)
            VALUES(?1,'user',?2,'client',?6,'client',?3,?4,?5)",
            params![format!("lease:{}:{}",lease.id,e.id),lease.email,lease.id,json!({"clientLabel":lease.label,"action":e.kind,"count":e.occurrences.unwrap_or(1)}).to_string(),e.at.saturating_mul(1000), if e.kind.starts_with("tenant_") { "client_workspace_management" } else { "client_workspace_access" }]).market()?;
    }
    let received: Vec<_> = events.iter().take(1024).map(|event| &event.id).collect();
    c.execute(
        "UPDATE online_client_leases SET receipt_ack_json=?2 WHERE id=?1",
        params![lease.id, json!(received).to_string()],
    )
    .market()?;
    Ok(())
}
fn notify_seller(
    c: &Connection,
    id: &str,
    l: &Rental,
    contract: Option<&str>,
    at: &str,
) -> Result<(), AppError> {
    let mut payload = json!({"market":"client","clientLabel":l.label,"installationId":id});
    if let Some(contract) = contract {
        // The grant is a technical deadline. The paid period starts at activation,
        // and a short trial can end well before the grant expires.
        let (price, trial, paid): (i64, Option<String>, Option<String>) = c
            .query_row(
                "SELECT k.cycle_price_minor,
                    CASE WHEN k.status='trialing' THEN strftime('%Y-%m-%dT%H:%M:%SZ',
                        k.activated_at,'+'||k.trial_seconds_remaining||' seconds') END,
                    p.period_end
             FROM market_platform_contracts k LEFT JOIN market_platform_periods p
               ON p.contract_id=k.id AND p.sequence=1 WHERE k.id=?1",
                params![contract],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .market()?;
        payload["priceMinor"] = json!(price);
        payload["trialUntil"] = json!(trial);
        payload["paidUntil"] = json!(paid);
    } else {
        payload["priceMinor"] = json!(0);
    }
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "provider",
        &l.seller,
        "market_sold",
        "client_lease",
        &l.id,
        &format!("market_sold:client:{}", l.id),
        payload,
        at,
    )
}

fn activate(c: &Connection, id: &str, l: &Rental, now: i64) -> Result<(), AppError> {
    if l.state != "starting" {
        return Ok(());
    }
    let at = iso(now)?;
    let contract = wallet::contract_for_product_tx(c, "client_host", &l.id)?;
    if let Some(contract) = &contract {
        wallet::activate_contract_tx(c, contract, &at, &at)?;
    }
    let (days, free_seconds): (Option<u32>, i64) = c
        .query_row(
            "SELECT q.free_days, r.grant_until-r.created_at
             FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id WHERE r.id=?1",
            params![l.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .market()?;
    if let Some(days) = days {
        if !crate::market_common::claim_free_usage_tx(
            c,
            &l.buyer,
            &l.seller,
            "client_host",
            id,
            days,
            free_seconds,
            &at,
        )? {
            return fence(c, id, &l.id, now);
        }
    }
    c.execute("UPDATE online_client_leases SET state='active',activated_at=?2 WHERE id=?1 AND state='starting'",params![l.id,now]).market()?;
    // A short trial or the last free hour may end before the next hourly scan.
    expiry::queue_tx(c, now, Some(&l.id))?;
    c.execute("UPDATE public_hosts SET lifecycle='active',revision=revision+1,updated_at=?2 WHERE subject_id=?1 AND kind='client' AND lifecycle='disabled'",params![l.id,at]).market()?;
    c.execute("INSERT OR IGNORE INTO user_notification_events(id,scope,recipient_email,category,event_kind,object_kind,object_id,payload_json,created_at_ms)
        VALUES(?1,'user',?2,'client','client_workspace_ready','client_lease',?3,?4,?5)",params![format!("lease:{}:ready",l.id),l.email,l.id,json!({"clientLabel":l.label}).to_string(),now*1000]).market()?;
    if l.buyer != l.seller
        && let Err(error) = notify_seller(c, id, l, contract.as_deref(), &at)
    {
        tracing::warn!(%error, "Client sale notice failed");
    }
    Ok(())
}
fn release(c: &Connection, l: &Rental, now: i64) -> Result<(), AppError> {
    let at = iso(now)?;
    let installation: String = c
        .query_row(
            "SELECT installation_id FROM online_client_leases WHERE id=?1",
            params![l.id],
            |r| r.get(0),
        )
        .market()?;
    crate::client_market_termination::record_cleanup_confirmed_tx(c, &l.id, &installation, &at)?;
    let mut stmt = c
        .prepare("SELECT share_id FROM online_client_share_bindings WHERE lease_id=?1")
        .market()?;
    let ids = stmt
        .query_map(params![l.id], |r| r.get::<_, String>(0))
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?;
    for share in ids {
        crate::store::retire_share_tx(c, &share, &installation)?;
    }
    c.execute(
        "UPDATE online_client_leases SET state='released',released_at=?2 WHERE id=?1",
        params![l.id, now],
    )
    .market()?;
    // A seller who reclaimed the Client usually wants it back: unlist it once
    // the workspace is verified clean, instead of offering it again.
    let unlist: bool = c
        .query_row(
            "SELECT reclaim_unlist_after=1 AND reclaim_effective_at IS NOT NULL AND reclaim_cancelled_at IS NULL
               FROM online_client_leases WHERE id=?1",
            params![l.id],
            |r| r.get(0),
        )
        .market()?;
    if unlist {
        lifecycle::request_unlist(c, &installation, now)?;
    }
    lifecycle::schedule_unlist(c, &installation)?;
    Ok(())
}

fn queue_handback(
    c: &Connection,
    installation: &str,
    rental: &Rental,
    status: &ClientStatus,
) -> Result<bool, AppError> {
    if let Some(pending) = status.awaiting_return.as_deref() {
        if pending != rental.id {
            return Err(conflict("unexpected lease waiting for handback"));
        }
        let returned:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_operations WHERE installation_id=?1 AND sequence=?2 AND json_extract(request_json,'$.action.operation')='return' AND json_extract(request_json,'$.action.leaseId')=?3)",params![installation,status.sequence,pending],|row|row.get(0)).market()?;
        if returned {
            // The Client confirmed clean handback and still holds its local lock.
            // Probe immediately after commit to acknowledge release on the Client.
            c.execute(
                "UPDATE online_client_listings SET next_probe=0 WHERE installation_id=?1",
                params![installation],
            )
            .market()?;
            return Ok(false);
        }
        let seq = advance(c, installation)?;
        c.execute(
            "UPDATE online_client_leases SET state='cleaning',sequence=?2 WHERE id=?1",
            params![rental.id, seq],
        )
        .market()?;
        queue(
            c,
            installation,
            seq,
            json!({"operation":"return","leaseId":pending}),
        )?;
        return Ok(true);
    }
    if rental.management_version >= 2 && !status.exclusive_management {
        return Err(conflict("exclusive Client required for handback"));
    }
    Ok(false)
}

fn apply_status(
    c: &Connection,
    id: &str,
    seq: i64,
    st: &ClientStatus,
    now: i64,
) -> Result<bool, AppError> {
    let (seller, mode): (String, String) = c
        .query_row(
            "SELECT owner_email,state FROM online_client_listings WHERE installation_id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .market()?;
    if !st.owner_email.eq_ignore_ascii_case(&seller) {
        return Err(conflict("installation ownership changed"));
    }
    if let Some(hardware) = &st.hardware {
        hardware.validate()?;
        c.execute("UPDATE online_client_listings SET check_json=json_set(?2, '$.aiReach',
            json_extract(CASE WHEN json_valid(check_json) THEN check_json END, '$.aiReach'),
            '$.consoleUnreachableSince',json_extract(CASE WHEN json_valid(check_json) THEN check_json END, '$.consoleUnreachableSince')),
            hardware_at=?3 WHERE installation_id=?1",
            params![id,json!({"exclusiveManagement":st.exclusive_management,"ownerRental":st.owner_rental,"physicalHostLease":st.physical_host_lease,"hardware":hardware,"version":st.version.chars().take(80).collect::<String>()}).to_string(),now]).market()?;
    } else {
        c.execute(
            "UPDATE online_client_listings SET check_json=json_patch(
                 CASE WHEN json_valid(check_json) THEN check_json ELSE '{}' END,
                 json_object('ownerRental',json(?2),'exclusiveManagement',json(?3),'physicalHostLease',json(?4)))
             WHERE installation_id=?1 AND CASE WHEN json_valid(check_json) THEN
                 json_type(check_json,'$.ownerRental') IS NOT ?2 OR
                 json_type(check_json,'$.exclusiveManagement') IS NOT ?3 OR
                 json_type(check_json,'$.physicalHostLease') IS NOT ?4 ELSE 1 END",
            params![
                id,
                st.owner_rental.to_string(),
                st.exclusive_management.to_string(),
                st.physical_host_lease.to_string()
            ],
        )
        .market()?;
    }
    let rental = current(c, id)?;
    let running = st.running_lease.as_deref();
    let grant = st.grant.as_ref();
    if let Some(l) = &rental {
        if grant.is_some_and(|g| g.lease_id == l.id) {
            record(c, l, &st.events)?;
        }
    }
    if st.sequence != seq || st.switching {
        return Ok(false);
    }
    if st.awaiting_return.is_some()
        && rental
            .as_ref()
            .is_none_or(|lease| matches!(lease.state.as_str(), "starting" | "active"))
    {
        return Ok(false);
    }
    if mode == "locking"
        && rental.is_none()
        && st.listed_owner.as_deref() == Some(&seller)
        && running.is_none()
        && grant.is_none()
    {
        c.execute(
            "UPDATE online_client_listings SET state='listed' WHERE installation_id=?1",
            params![id],
        )
        .market()?;
    } else if mode == "unlisted"
        && rental.is_none()
        && st.listed_owner.is_none()
        && grant.is_none()
        && running.is_none()
    {
        c.execute(
            "UPDATE online_client_listings SET unlist_pending=0 WHERE installation_id=?1 AND state='unlisted'",
            params![id],
        )
        .market()?;
    } else if let Some(l) = rental {
        if st.listed_owner.as_deref() != Some(&seller) {
            return Ok(false);
        }
        let same = grant.is_some_and(|g| {
            g.lease_id == l.id
                && g.alias.eq_ignore_ascii_case(&l.label)
                && g.tenant_email == l.email
                && g.buyer_id.as_ref().is_none_or(|id| id == &l.buyer)
        });
        let management_ready = st.exclusive_management || l.management_version == 1;
        match l.state.as_str() {
            "starting"
                if management_ready
                    && same
                    && running == Some(&l.id)
                    && !st.fenced
                    && grant.unwrap().expires_at == l.until
                    && now < l.until =>
            {
                activate(c, id, &l, now)?
            }
            "ending"
                if (same && st.fenced && running == Some(&l.id))
                    || grant.is_none() && running.is_none() =>
            {
                let cutoff = iso(l.cutoff.unwrap_or(now))?;
                // Receipts can only be acknowledged while the Client still holds
                // this lease's grant. Once it is gone they cannot block release.
                if !children_finished(c, &l.id, &cutoff)?
                    || !st.cleanup_safe
                    || (grant.is_some() && !st.events.is_empty())
                {
                    return Ok(false);
                }
                automatic_exit_tx(c, &l.id, l.cutoff.unwrap_or(now))?;
                if grant.is_none() {
                    if queue_handback(c, id, &l, st)? {
                        return Ok(false);
                    }
                    release(c, &l, now)?;
                } else {
                    let next = advance(c, id)?;
                    c.execute(
                        "UPDATE online_client_leases SET state='cleaning',sequence=?2 WHERE id=?1",
                        params![l.id, next],
                    )
                    .market()?;
                    queue(c, id, next, json!({"operation":"clean","leaseId":l.id}))?;
                }
            }
            "cleaning" if running.is_none() && grant.is_none() => {
                if queue_handback(c, id, &l, st)? {
                    return Ok(false);
                }
                release(c, &l, now)?;
            }
            "active" if management_ready && same && running == Some(&l.id) && !st.fenced => {
                if st.move_accounts > Some(0) || st.move_providers > Some(0) {
                    idle::observe_account_tx(c, &l.id, &l.buyer, now)?;
                }
                if st.move_shares > Some(0) {
                    idle::observe_share_tx(c, &l.id, &l.buyer, now)?;
                }
                let expected:Option<i64>=c.query_row("SELECT json_extract(request_json,'$.action.expiresAt') FROM online_client_operations WHERE installation_id=?1 AND sequence=?2",params![id,seq],|r|r.get(0)).optional().market()?.flatten();
                let expires = grant.unwrap().expires_at;
                if expires != expected.unwrap_or(l.until) {
                    return Ok(false);
                }
                if expires != l.until {
                    c.execute(
                        "UPDATE online_client_leases SET grant_until=?2 WHERE id=?1",
                        params![l.id, expires],
                    )
                    .market()?;
                }
            }
            // An empty receipt cannot distinguish suspension from expiry.
            // Only the cycle below may time out an unacknowledged grant.
            _ => return Ok(false),
        }
        // An invalid or fenced receipt must not promote a legacy buyer's permissions.
        if l.management_version == 1 && st.exclusive_management {
            c.execute(
                "UPDATE online_client_leases SET management_version=2
                 WHERE id=?1 AND state='active' AND grant_until>?2",
                params![l.id, now],
            )
            .market()?;
        }
    } else if mode != "listed"
        || st.listed_owner.as_deref() != Some(&seller)
        || running.is_some()
        || grant.is_some()
    {
        return Ok(false);
    }
    c.execute(
        "DELETE FROM online_client_operations WHERE installation_id=?1 AND sequence=?2",
        params![id, seq],
    )
    .market()?;
    Ok(true)
}
/// Only a newly recorded healthy lease sample can carry entry evidence.
fn sample(c: &Connection, id: &str, healthy: bool, now: i64) -> Result<Option<String>, AppError> {
    let rental = current(c, id)?;
    let scope = rental.as_ref().map(|r| r.id.as_str()).unwrap_or("");
    let available = healthy
        && rental
            .as_ref()
            .is_none_or(|r| r.state == "active" && r.until > now);
    c.execute(
        "UPDATE online_client_listings SET healthy=?2,observed_at=?3 WHERE installation_id=?1",
        params![id, available, now],
    )
    .market()?;
    let written = c.execute("INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id) SELECT ?1,?2,?3,?4,?5,seller_id FROM online_client_listings WHERE installation_id=?1
        ON CONFLICT(installation_id,lease_id,bucket) DO UPDATE SET healthy=excluded.healthy,checked_at=excluded.checked_at,seller_id=excluded.seller_id
        WHERE online_client_probes.healthy=0",params![id,scope,now/300,now,available]).market()?;
    if written > 0
        && let Some(l) = rental.filter(|l| l.state == "active")
    {
        outage::notify_tx(c, &l.id, &l.buyer, &l.label, now)?;
        if available {
            return Ok(Some(l.id));
        }
    }
    Ok(None)
}

// Apply the console verdict only after reconciling the control receipt. It
// affects supply and service samples, never the delivery of an operation.
fn record_probe(
    c: &Connection,
    id: &str,
    seq: i64,
    previous: Option<&str>,
    reason: Option<&str>,
    available: bool,
    now: i64,
) -> Result<Option<String>, AppError> {
    let mut down = available && reason.is_none() && console::unreachable(c, id, previous, now);
    let platform = down
        && current(c, id)?.is_some_and(|l| l.state == "active" && l.until > now)
        && console::widespread(c, now).unwrap_or_else(|error| {
            tracing::warn!(installation_id=id, %error, "could not verify shared Client console outage");
            down = false;
            false
        });
    save_probe_error(
        c,
        id,
        seq,
        previous,
        if down { Some(console::ERROR) } else { reason },
        now,
    )?;
    let lease = sample(c, id, available && (!down || platform), now)?;
    if platform {
        if let Some(lease) = lease {
            entry::record_tx(c, &lease, now)?;
        }
        return Ok(None);
    }
    Ok(lease)
}

async fn probe(s: &ServerState, id: String) -> Result<bool, AppError> {
    if s.proxy
        .active_client_route_for_installation(&id)
        .await
        .is_none()
    {
        let c = s.store.conn.lock().await;
        let tx = c.transaction().market()?;
        tx.execute("UPDATE online_client_operations SET waiting_reconnect=1,next_attempt=unixepoch()+300,last_error='tunnel_offline' WHERE installation_id=?1",params![id]).market()?;
        tx.execute("UPDATE online_client_listings SET next_probe=unixepoch()+300,probe_error='tunnel_offline' WHERE installation_id=?1",params![id]).market()?;
        let monitored:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM online_client_listings WHERE installation_id=?1 AND state!='unlisted') OR EXISTS(SELECT 1 FROM online_client_leases WHERE installation_id=?1 AND released_at IS NULL)",params![id],|r|r.get(0)).market()?;
        if monitored {
            sample(&tx, &id, false, stamp())?;
        }
        tx.commit().market()?;
        return Ok(true);
    }
    let (seq, p, ack) = {
        let c = s.store.conn.lock().await;
        let tx = c.transaction().market()?;
        lifecycle::schedule_unlist(&tx, &id)?;
        let w = take_work(&tx, &id)?;
        tx.commit().market()?;
        w
    };
    // Always reconcile the recorded intent against local durable state first. A
    // lost reply or reboot never turns into another charge or a new operation.
    let mut st = rpc(s, &id, "/_ctl/market/status", ack).await;
    // Unlock only after durable settlement. Also recover a previous Router’s released
    // journal without consuming the sequence of a later pending Begin.
    if let Ok(status) = &st {
        if let Some(lease) = status.awaiting_return.as_deref().filter(|_| {
            status.exclusive_management
                && !status.switching
                && status.grant.is_none()
                && status.running_lease.is_none()
        }) {
            let released:bool = s.store.conn.lock().await.query_row(
                "SELECT EXISTS(SELECT 1 FROM online_client_leases WHERE installation_id=?1 AND id=?2 AND released_at IS NOT NULL)",
                params![id,lease], |row| row.get(0)).market()?;
            if released {
                st = rpc(
                    s,
                    &id,
                    "/_ctl/market/status",
                    json!({"releasedLeaseId":lease}),
                )
                .await;
            }
        }
    }
    if let (Ok(current), Some(p)) = (&st, &p) {
        if current.sequence < p.seq && !current.switching {
            let mut command = p.command.clone();
            if command["action"]["operation"] == "fence"
                && current.grant.is_none()
                && current.running_lease.is_none()
            {
                // Reserve this sequence on the Client even when a delayed Begin
                // never arrived. Its replay is subsequently stale.
                command["action"] =
                    json!({"operation":"cancel","leaseId":command["action"]["leaseId"]});
            }
            {
                let c = s.store.conn.lock().await;
                c.execute("UPDATE online_client_operations SET delivery_attempts=delivery_attempts+1,last_attempt_at=unixepoch(),waiting_reconnect=0 WHERE installation_id=?1 AND sequence=?2",params![id,p.seq]).market()?;
            }
            st = rpc(s, &id, "/_ctl/market/command", command).await;
        }
    }
    let tunnel_offline = st.is_err()
        && s.proxy
            .active_client_route_for_installation(&id)
            .await
            .is_none();
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    let (latest, previous_error): (i64, Option<String>) = tx
        .query_row(
            "SELECT sequence,probe_error FROM online_client_listings WHERE installation_id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .market()?;
    if latest != seq {
        return Ok(false);
    }
    let now = stamp();
    let dashboard_permissions = |conn: &Connection| {
        conn.query_row(
        "SELECT r.state,r.management_version,l.exclusive_management FROM online_client_leases r
         JOIN online_client_listings l USING(installation_id) WHERE r.installation_id=?1 AND r.released_at IS NULL",
        params![id],|row| Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?,row.get::<_,Option<bool>>(2)?))).optional().market()
    };
    let before = dashboard_permissions(&tx)?;
    tx.execute_batch("SAVEPOINT online_probe_result").market()?;
    let (applied, reason) = match st {
        Ok(ref status) => match apply_status(&tx, &id, seq, status, now) {
            Ok(true) if status.grant.is_none() && status.upgrade_busy => (true, Some("upgrading")),
            Ok(true) => (true, None),
            Ok(false) if status.switching => (false, Some("switching")),
            Ok(false) => (false, Some("awaiting_receipt")),
            Err(AppError::Conflict(_)) => {
                tx.execute_batch("ROLLBACK TO online_probe_result")
                    .market()?;
                (false, Some("status_mismatch"))
            }
            Err(e) => return Err(e),
        },
        Err(_) if tunnel_offline => (false, Some("tunnel_offline")),
        Err(_) => (false, Some("control_unavailable")),
    };
    tx.execute_batch("RELEASE online_probe_result").market()?;
    tx.execute("UPDATE online_client_operations SET last_error=?2 WHERE installation_id=?1 AND sequence=?3",params![id,reason,seq]).market()?;
    let available = applied
        && st.as_ref().is_ok_and(|status| {
            status.grant.is_some() || !status.upgrade_busy && status.awaiting_return.is_none()
        });
    if let Some(lease) = record_probe(
        &tx,
        &id,
        seq,
        previous_error.as_deref(),
        reason,
        available,
        now,
    )? && !entry::mark_tx(&tx, &s.store, &s.proxy, &id, &lease, now)?
    {
        seller::lease_event_tx(
            &tx,
            &lease,
            &format!("probe_skipped:{}", now / 300),
            "probe_skipped",
            now,
        )?;
    }
    let changed = before != dashboard_permissions(&tx)?;
    tx.commit().market()?;
    if changed {
        s.dashboard_cache.invalidate();
    }
    Ok(true)
}

/// Shortest time between two checks of an idle Client that just reconnected.
const RECHECK_SECS: i64 = 30;

fn save_probe_error(
    c: &Connection,
    id: &str,
    seq: i64,
    previous: Option<&str>,
    reason: Option<&str>,
    now: i64,
) -> Result<(), AppError> {
    // Recording control_unavailable consumes the one retry after reconnect.
    let retry = previous == Some("tunnel_offline") && reason == Some("control_unavailable");
    c.execute(
        "UPDATE online_client_listings SET probe_error=?2,
             check_json=CASE WHEN ?2='console_unreachable' AND probe_error IS NOT ?2 AND json_valid(check_json)
                 THEN json_set(check_json,'$.consoleUnreachableSince',?6) ELSE check_json END,
             next_probe=CASE WHEN ?4 AND state='listed' AND paused_at IS NULL
                 AND NOT EXISTS (SELECT 1 FROM online_client_leases r
                     WHERE r.installation_id=online_client_listings.installation_id AND r.released_at IS NULL)
                 THEN ?5 ELSE next_probe END
         WHERE installation_id=?1 AND sequence=?3",
        params![id, reason, seq, retry, now + RECHECK_SECS, now],
    )
    .market()?;
    Ok(())
}

fn wake_reconnected(c: &Connection, connected: &[String]) -> Result<(), AppError> {
    if connected.is_empty() {
        return Ok(());
    }
    let tx = c.transaction().market()?;
    // Only a waiting operation may advance a leased Client's billing probe.
    // The pause keeps a tunnel that drops again and again from being checked every tick.
    let mut candidates = tx
        .prepare(
            "SELECT l.installation_id, o.waiting_reconnect IS 1
             FROM online_client_listings l LEFT JOIN online_client_operations o USING(installation_id)
             WHERE o.waiting_reconnect=1 OR (
                 l.state='listed' AND l.paused_at IS NULL
                 AND l.probe_error='tunnel_offline' AND l.next_probe>unixepoch()
                 AND coalesce(l.observed_at,0)<=unixepoch()-?1
                 AND NOT EXISTS (SELECT 1 FROM online_client_leases r
                     WHERE r.installation_id=l.installation_id AND r.released_at IS NULL))",
        )
        .market()?
        .query_map(params![RECHECK_SECS], |r| Ok((r.get(0)?, r.get(1)?)))
        .market()?
        .collect::<crate::db::Result<HashMap<String, bool>>>()
        .market()?;
    for id in connected {
        let Some(waiting) = candidates.remove(id) else {
            continue;
        };
        if waiting {
            tx.execute(
                "UPDATE online_client_operations SET waiting_reconnect=0,next_attempt=0 WHERE installation_id=?1",
                params![id],
            )
            .market()?;
        }
        tx.execute(
            "UPDATE online_client_listings SET next_probe=0 WHERE installation_id=?1",
            params![id],
        )
        .market()?;
    }
    tx.commit().market()
}

pub(crate) async fn run(s: ServerState) -> anyhow::Result<()> {
    let mut tick = tokio::time::interval(Delay::from_secs(3));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next_prune = tokio::time::Instant::now();
    let mut ending_cursor = String::new();
    loop {
        let now = tick.tick().await;
        // Observe route activation without coupling SSH registration to SQL.
        let connected = s.proxy.active_client_installation_ids().await;
        {
            let c = s.store.conn.lock().await;
            if let Err(error) = wake_reconnected(&c, &connected) {
                tracing::warn!(%error,"Client reconnect wakeup deferred");
            }
        }
        moves::resume_due(&s).await;
        let prune = now >= next_prune;
        match cycle(&s, prune, &mut ending_cursor, &connected).await {
            Ok(()) if prune => next_prune = now + Delay::from_secs(900),
            Ok(()) => {}
            Err(e) => tracing::warn!(error=%e,"online Client market reconciliation delayed"),
        }
    }
}
#[cfg(test)]
pub(super) fn lease_cycle_tx(tx: &Connection, now: i64) -> Result<bool, AppError> {
    lease_cycle_with_routes_tx(tx, now, &[])
}

pub(super) fn lease_cycle_with_routes_tx(
    tx: &Connection,
    now: i64,
    connected: &[String],
) -> Result<bool, AppError> {
    let extensions = {
        // A late suspension can begin near the end of the original grant.
        // Cover it with a full offline margin, independent of the wallet timeout.
        let mut stmt=tx.prepare(&format!("SELECT r.installation_id,r.id,
                CASE WHEN c.id IS NULL AND q.cycle_price_minor=0 AND q.free_days IS NULL
                           AND r.grant_until<?1+604800 THEN ?1+2592000
                     WHEN c.status='trialing' AND r.grant_until<?1+?3-43200
                         THEN ?1+max(?3,c.trial_seconds_remaining)
                     WHEN c.status='suspended' AND c.paid_started_at IS NOT NULL AND c.renewal_policy='automatic'
                         THEN unixepoch(c.suspended_at)+?2
                     WHEN c.status='active' AND p.status='open' THEN
                         unixepoch(p.period_end)+CASE WHEN c.renewal_policy='automatic' THEN ?2 ELSE 0 END
                END AS desired_until
                FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
                {LEASE_TERM_JOINS}
                WHERE r.state='active' AND desired_until>r.grant_until
                AND NOT EXISTS(SELECT 1 FROM online_client_operations o WHERE o.installation_id=r.installation_id)
                LIMIT 100")).market()?;
        stmt.query_map(params![now, RENEWAL_GRACE_SECS, TRIAL_GRANT_SECS], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?
    };
    for (inst, id, until) in extensions {
        let seq = advance(tx, &inst)?;
        tx.execute(
            "UPDATE online_client_leases SET sequence=?2 WHERE id=?1",
            params![id, seq],
        )
        .market()?;
        queue(
            tx,
            &inst,
            seq,
            json!({"operation":"extend","leaseId":id,"expiresAt":until}),
        )?;
    }
    let reclaims = {
        let mut stmt = tx
                .prepare(
                    "SELECT installation_id,id,reclaim_reason IS 'idle' OR reclaim_mode IS 'idle' FROM online_client_leases
                     WHERE reclaim_effective_at<=?1 AND reclaim_cancelled_at IS NULL AND released_at IS NULL
                       AND state IN ('starting','active') AND cutoff_at IS NULL LIMIT 100",
                )
                .market()?;
        stmt.query_map(params![now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?
    };
    let mut reclaimed = false;
    for (installation, id, is_idle) in reclaims {
        if is_idle {
            match idle::check_tx(tx, &id, now, connected, true) {
                Ok(true) => (),
                Ok(false) => continue,
                Err(error) => {
                    tracing::warn!(lease_id=id,%error,"idle release check deferred");
                    continue;
                }
            }
        } else {
            super::seller::deny_buyer_if_requested_tx(tx, &id)?;
        }
        reclaimed = true;
        super::seller::lease_event_tx(
            tx,
            &id,
            &format!("reclaim:{now}:executed"),
            if is_idle {
                "idle_released"
            } else {
                "reclaim_executed"
            },
            now,
        )?;
        fence(tx, &installation, &id, now)?;
    }
    let expired = {
        let mut stmt = tx
            .prepare(&format!(
                "SELECT r.installation_id,r.id,
                    CASE WHEN c.renewal_policy='manual' AND unixepoch(p.period_end)<=?1
                         THEN unixepoch(p.period_end) ELSE min(r.grant_until,?1) END
                FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
                {LEASE_TERM_JOINS}
                WHERE r.state IN ('starting','active') AND c.status IS NOT 'suspended'
                AND (r.grant_until<=?1-300
                    OR (r.grant_until<=?1 AND c.id IS NULL AND q.free_days IS NOT NULL)
                    OR (c.renewal_policy='manual' AND unixepoch(p.period_end)<=?1)
                    OR c.status IN ('ending','review_required')
                    OR r.state='starting' AND r.created_at<?1-600)
                -- A paid month can end within a second. Let the seller's reclaim close it.
                AND r.reclaim_effective_at IS NOT ?1+1 LIMIT 100"
            ))
            .market()?;
        stmt.query_map(params![now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?
    };
    let fenced = reclaimed || !expired.is_empty();
    for (installation, id, cutoff) in expired {
        // A fixed free term can run out while an idle notice is deferred.
        tx.execute(
            "UPDATE online_client_leases SET reclaim_cancelled_at=?2 WHERE id=?1
            AND state='active' AND reclaim_mode='idle' AND reclaim_cancelled_at IS NULL",
            params![id, now],
        )
        .market()?;
        fence(tx, &installation, &id, cutoff)?;
    }
    Ok(fenced)
}

async fn cycle(
    s: &ServerState,
    prune: bool,
    ending_cursor: &mut String,
    connected: &[String],
) -> Result<(), AppError> {
    let ids = {
        let c = s.store.conn.lock().await;
        let now = stamp();
        let due: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM online_client_leases
            WHERE reclaim_effective_at<=?1 AND reclaim_cancelled_at IS NULL AND released_at IS NULL
              AND state='active' AND reclaim_mode='idle')",
                params![now],
                |r| r.get(0),
            )
            .market()?;
        let busy = if due {
            Some(s.proxy.inflight_by_share().await)
        } else {
            None
        };
        let tx = c
            .transaction_with_behavior(crate::db::TransactionBehavior::Immediate)
            .market()?;
        if let Some(busy) = busy {
            idle::defer_busy_tx(&tx, now, &busy)?;
        }
        tx.execute("UPDATE online_client_listings SET state='unlisted',challenge=NULL WHERE state='locking' AND check_json IS NULL AND challenge_until<unixepoch()-30",[]).market()?;
        if prune {
            tx.execute("DELETE FROM online_client_quotes WHERE expires_at<unixepoch() AND NOT EXISTS(SELECT 1 FROM online_client_leases r WHERE r.quote_id=online_client_quotes.id)",[]).market()?;
            tx.execute(
                "DELETE FROM online_client_probes WHERE bucket<(unixepoch()/300)-18144",
                [],
            )
            .market()?;
            tx.execute_batch("SAVEPOINT idle_scan").market()?;
            if let Err(error) = idle::scan_tx(&tx, now, connected) {
                tx.execute_batch("ROLLBACK TO idle_scan").market()?;
                tracing::warn!(%error,"idle release scan deferred");
            }
            tx.execute_batch("RELEASE idle_scan").market()?;
        }
        let fenced = lease_cycle_with_routes_tx(&tx, now, connected)?;
        let endings = next_exiting_batch(&tx, ending_cursor)?;
        // A disconnected Client must not keep a third-party listing on sale.
        // A disputed child cannot roll back an already-committed parent fence.
        tx.commit().market()?;
        if fenced {
            s.dashboard_cache.invalidate();
        }
        for (id, cutoff) in endings {
            let child = c.transaction().market()?;
            match children_finished(&child, &id, &iso(cutoff)?) {
                Ok(done) => {
                    // A verified waiver already qualifies for the full refund.
                    // As with the timeout, cleanup still gates relisting.
                    if done
                        && (cutoff <= now - OFFLINE_SETTLEMENT_SECS
                            || child
                                .query_row(
                                    "SELECT EXISTS(SELECT 1 FROM client_market_terminations
                         WHERE installation_id=?1 AND (reason=?2 OR change_waiver_json IS NOT NULL)
                           AND status='cleanup_pending')",
                                    params![id, crate::client_market_termination::OUTAGE_REASON],
                                    |r| r.get::<_, bool>(0),
                                )
                                .market()?)
                    {
                        settle_offline(&child, &id, cutoff, now)?;
                    }
                    child.commit().market()?
                }
                Err(e) => tracing::debug!(lease_id=id,error=%e,"waiting for child settlement"),
            }
        }
        let tx = c.transaction().market()?;
        let ids = {
            let mut stmt=tx.prepare("SELECT l.installation_id FROM online_client_listings l LEFT JOIN online_client_operations o USING(installation_id)
            WHERE (l.state!='unlisted' OR l.unlist_pending=1 OR EXISTS(SELECT 1 FROM online_client_leases r WHERE r.installation_id=l.installation_id AND r.released_at IS NULL)) AND (l.state!='locking' OR l.check_json IS NOT NULL) AND (l.next_probe<=unixepoch() OR o.next_attempt<=unixepoch())
            ORDER BY min(l.next_probe,coalesce(o.next_attempt,l.next_probe)),l.installation_id LIMIT 96").market()?;
            stmt.query_map([], |r| r.get::<_, String>(0))
                .market()?
                .collect::<crate::db::Result<Vec<_>>>()
                .market()?
        };
        tx.commit().market()?;
        ids
    };
    stream::iter(ids)
        .for_each_concurrent(12, |id| async move {
            let at = stamp();
            let result = probe(s, id.clone()).await;
            if (!matches!(result, Ok(true)) || stamp() / 300 != at / 300)
                && let Err(e) = crate::market_platform_contracts::client_cover::skipped_probe(
                    &*s.store.conn.lock().await,
                    &id,
                    at,
                )
            {
                tracing::warn!(installation_id=id,error=%e,"recording skipped Client probe failed");
            }
            if let Err(e) = result {
                tracing::warn!(installation_id=id,error=%e,"online Client probe deferred");
            }
        })
        .await;
    let due = {
        let c = s.store.conn.lock().await;
        let mut stmt = c
            .prepare(
                "SELECT installation_id FROM online_client_listings
                 WHERE state='listed' AND coalesce(egress_checked_at,0)<=unixepoch()-?1
                 ORDER BY coalesce(egress_checked_at,0),installation_id LIMIT 8",
            )
            .market()?;
        stmt.query_map(params![EGRESS_RECHECK_SECS], |r| r.get::<_, String>(0))
            .market()?
            .collect::<crate::db::Result<Vec<_>>>()
            .market()?
    };
    stream::iter(due)
        .for_each_concurrent(4, |id| async move {
            if let Err(e) = recheck_egress(s, &id).await {
                tracing::debug!(installation_id=id,error=%e,"Client egress re-check deferred");
            }
        })
        .await;
    Ok(())
}

/// Tenants evaluate the egress IP themselves, so the real outbound path is
/// re-measured about hourly and a change is reported to the current tenant.
pub(super) const EGRESS_RECHECK_SECS: i64 = 3_600;
/// A failed re-check is retried after about ten minutes.
const EGRESS_RETRY_SECS: i64 = 600;

async fn recheck_egress(s: &ServerState, id: &str) -> Result<(), AppError> {
    let challenge = Uuid::new_v4().simple().to_string();
    {
        let c = s.store.conn.lock().await;
        c.execute(
            "UPDATE online_client_listings SET egress_checked_at=unixepoch()-?2 WHERE installation_id=?1",
            params![id, EGRESS_RECHECK_SECS - EGRESS_RETRY_SECS],
        )
        .market()?;
        c.execute(
            "INSERT INTO online_client_preflight(challenge,installation_id,expires_at) VALUES(?1,?2,unixepoch()+30)",
            params![challenge, id],
        )
        .market()?;
    }
    let checked = super::probe_listing(s, id, &challenge).await;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    let measured: Option<(Option<String>, Option<String>)> = tx
        .query_row(
            "DELETE FROM online_client_preflight WHERE challenge=?1 RETURNING egress_ip,country_code",
            params![challenge],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .market()?;
    if let (Ok(st), Some((Some(ip), country))) = (checked, measured) {
        apply_egress(&tx, id, &ip, country, &st.ai_reach, stamp())?;
    } else if let Some(l) = current(&tx, id)? {
        changes::interrupt_tx(&tx, &l.id, stamp())?;
    }
    tx.commit().market()
}

pub(crate) fn apply_egress(
    tx: &Connection,
    id: &str,
    ip: &str,
    country: Option<String>,
    report: &Value,
    now: i64,
) -> Result<(), AppError> {
    let Some((old_ip, old_country, check)) = tx
        .query_row(
            "SELECT egress_ip,country_code,check_json FROM online_client_listings WHERE installation_id=?1 AND state='listed'",
            params![id],
            |r| Ok((r.get::<_,Option<String>>(0)?, r.get::<_,Option<String>>(1)?, r.get::<_,Option<String>>(2)?)),
        )
        .optional()
        .market()? else { return Ok(()) };
    let previous = ai_reach::stored(check.filter(|_| old_ip.as_deref() == Some(ip)));
    let reach = ai_reach::update(&previous, report, now);
    tx.execute(
        "UPDATE online_client_listings SET egress_ip=?2,country_code=?3,egress_checked_at=?4,
            check_json=json_set(CASE WHEN json_valid(check_json) THEN check_json ELSE '{}' END,'$.aiReach',json(?5))
         WHERE installation_id=?1 AND state='listed'",
        params![id, ip, country, now, reach.to_string()],
    )
    .market()?;
    let changed = old_ip.as_deref().is_some_and(|old| old != ip);
    let services = ai_reach::blocked_since(&reach, now, now);
    if let Some(rental) = current(tx, id)?
        && matches!(rental.state.as_str(), "starting" | "active")
        && rental.cutoff.is_none()
    {
        let lease = rental.id;
        changes::observe_tx(tx, &lease, ip, country.as_deref(), report, now)?;
        if changed {
            super::seller::lease_event_tx(
                tx,
                &lease,
                &format!("egress:{now}"),
                "egress_changed",
                now,
            )?;
            super::seller::notify_tenant_tx(
                tx,
                &lease,
                &format!("egress:{now}"),
                "client_egress_changed",
                // Only the tenant receives this, and the tenant already sees
                // the full IP; a change within the same /24 must stay visible.
                json!({
                    "fromIp": old_ip, "toIp": ip,
                    "fromCountry": old_country, "toCountry": country,
                    "countryChanged": country.is_some() && old_country.is_some() && old_country != country,
                }),
                now * 1000,
            )?;
        } else if !services.is_empty() && rental.until > now {
            // The outbox also supplies the in-app inbox.
            crate::market_notifications::enqueue_user_notification_tx(
                tx,
                "buyer",
                &rental.buyer,
                "client_ai_unreachable",
                "client_lease",
                &lease,
                &format!("lease:{lease}:ai:{now}"),
                json!({"clientLabel":rental.label, "services":services}),
                &iso(now)?,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONTH_START: &str = "2026-01-01T00:00:00+00:00";
    const MONTH_END: &str = "2026-02-01T00:00:00+00:00";

    fn confirmed_probe(c: &Connection, host: &str, now: i64) {
        let (seq, previous): (i64, Option<String>) = c
            .query_row(
                "SELECT sequence,probe_error FROM online_client_listings WHERE installation_id=?1",
                params![host],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        record_probe(c, host, seq, previous.as_deref(), None, true, now).unwrap();
    }

    #[test]
    fn good_control_cannot_clear_a_failed_console_until_public_success() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        let now = stamp();
        let supply = || {
            c.query_row(
                "SELECT availability,probe_error FROM online_client_supply",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .unwrap()
        };
        assert!(apply_status(&c, "physical", 1, &status(1, None), now).unwrap());
        console::failures(&c, "physical", now);
        confirmed_probe(&c, "physical", now);
        assert_single_probe(&c, "", now, false);
        assert_eq!(
            supply(),
            ("unavailable".into(), Some("console_unreachable".into()))
        );
        c.execute("DELETE FROM installation_health_checks", [])
            .unwrap();
        confirmed_probe(&c, "physical", now);
        assert_eq!(supply().0, "unavailable");
        c.execute(
            "INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,reason)
                   VALUES('physical',?1,1,'probe_succeeded')",
            params![now],
        )
        .unwrap();
        confirmed_probe(&c, "physical", now);
        assert_eq!(supply(), ("available".into(), None));
        assert_single_probe(&c, "", now, true);
        console::failures(&c, "physical", now);
        c.execute(
            "DELETE FROM installation_health_checks WHERE is_healthy=1",
            [],
        )
        .unwrap();
        record_probe(&c, "physical", 1, None, Some("upgrading"), false, now).unwrap();
        assert_eq!(supply().0, "upgrading");
    }

    #[test]
    fn failed_console_uses_existing_hourly_refund_notices_exit_and_recovery() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        paid_listing(&tx, 0);
        let buyer = actor("alpha");
        commit_quote(&tx, &offer(&tx, &buyer), &buyer, false).unwrap();
        let l = current(&tx, "physical").unwrap().unwrap();
        let start = (stamp() / 3600 + 1) * 3600;
        assert!(apply_status(&tx, "physical", 2, &status(2, Some(&l)), start).unwrap());
        console::failures(&tx, "physical", start);
        confirmed_probe(&tx, "physical", start);
        assert_single_probe(&tx, &l.id, start, false);
        for n in 1..12 {
            confirmed_probe(&tx, "physical", start + n * 300);
        }
        let contract = wallet::contract_for_product_tx(&tx, "client_host", &l.id)
            .unwrap()
            .unwrap();
        wallet::settle_client_termination_tail_tx(&tx, &contract, &iso(start + 3600).unwrap())
            .unwrap();
        let (units, seconds, _) = outage::refunded_tx(&tx, &l.id, start, start + 3600).unwrap();
        assert!(units > 0);
        assert_eq!(seconds, 3600);
        let at = start + outage::EXIT;
        tx.execute("WITH RECURSIVE slots(t) AS (VALUES(?1) UNION ALL SELECT t+300 FROM slots WHERE t+300<?2)
            INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id)
            SELECT 'physical',?3,t/300,t,0,'owner' FROM slots",params![start+3600,at,l.id]).unwrap();
        confirmed_probe(&tx, "physical", at);
        assert!(
            outage::status_tx(&tx, &l.id, at)
                .unwrap()
                .unwrap()
                .exit_free
        );
        tx.execute(
            "INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,reason)
                   VALUES('physical',?1,1,'probe_succeeded')",
            params![at + 300],
        )
        .unwrap();
        for n in 1..=4 {
            confirmed_probe(&tx, "physical", at + n * 300);
        }
        let recovered = outage::status_tx(&tx, &l.id, at + 1200).unwrap().unwrap();
        assert_eq!(
            (recovered.started_at, recovered.week_seconds),
            (None, outage::EXIT + 300)
        );
        for event in [
            "client_lease_down",
            "client_lease_exit_free",
            "client_lease_back",
        ] {
            assert_eq!(
                tx.query_row(
                    "SELECT count(*) FROM market_notification_outbox
                WHERE recipient_user_id='alpha' AND event_kind=?1 AND object_id=?2",
                    params![event, l.id],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                1
            );
        }
    }

    #[test]
    fn simultaneous_console_failures_cover_active_rent_only_and_never_sell_idle_hosts() {
        for (online, failed, platform) in [(2, 2, true), (5, 1, false)] {
            let c = crate::test_support::database().unwrap();
            let tx = c.transaction().unwrap();
            crate::market_commission::freeze_quote_tx(&tx, "quote-1", "provider", MONTH_START)
                .unwrap();
            let contract = wallet::tests::client_monthly_fixture(&tx, MONTH_START, 0);
            let start = chrono::DateTime::parse_from_rfc3339(MONTH_START)
                .unwrap()
                .timestamp();
            for n in 1..=online {
                let id = format!("host-{n}");
                if n > 1 {
                    crate::test_support::online_listing(
                        &tx,
                        &id,
                        "provider",
                        "provider@example.test",
                    );
                }
                tx.execute(
                    "INSERT INTO installation_notification_state
                    (installation_id,monitoring_enabled,presence_state,created_at,updated_at)
                    VALUES(?1,1,'online','now','now')",
                    params![id],
                )
                .unwrap();
                if n <= failed {
                    console::failures(&tx, &id, start);
                }
            }
            if platform {
                confirmed_probe(&tx, "host-2", start);
                assert_single_probe(&tx, "", start, false);
            }
            for n in 0..12 {
                confirmed_probe(&tx, "host-1", start + n * 300);
            }
            confirmed_probe(&tx, "host-1", start + 3301);
            let (healthy, marks): (i64, i64) = tx
                .query_row(
                    "SELECT sum(healthy),
                (SELECT count(*) FROM online_client_events WHERE kind='entry_down')
                FROM online_client_probes WHERE lease_id='installation-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((healthy, marks), if platform { (12, 12) } else { (0, 0) });
            wallet::settle_client_termination_tail_tx(&tx, &contract, &iso(start + 3600).unwrap())
                .unwrap();
            let posted = |id| {
                crate::market_wallet::wallet_snapshot_tx(&tx, id)
                    .unwrap()
                    .posted_units
            };
            assert!(posted("buyer") > 0);
            assert_eq!(posted("provider") > 0, platform);
            assert_eq!(
                outage::status_tx(&tx, "installation-1", start + 3600)
                    .unwrap()
                    .unwrap()
                    .week_seconds,
                if platform { 0 } else { 3600 }
            );
        }
    }

    #[test]
    fn console_failing_after_quote_rejects_checkout_before_touching_the_wallet() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        paid_listing(&tx, 0);
        let buyer = actor("alpha");
        let q = offer(&tx, &buyer);
        let wallet = || json!(crate::market_wallet::wallet_snapshot_tx(&tx, "alpha").unwrap());
        let before = wallet();
        let now = stamp();
        console::failures(&tx, "physical", now);
        let quote = || {
            create_quote(
                &tx,
                "physical",
                &buyer,
                &Quote {
                    revision: 1,
                    auto_renew: false,
                },
            )
        };
        let rejected = |result: Result<Value, AppError>| {
            assert_eq!(
                result.unwrap_err().code(),
                Some("CLIENT_CONSOLE_UNREACHABLE")
            );
            assert_eq!(wallet(), before);
            assert!(current(&tx, "physical").unwrap().is_none());
        };
        rejected(quote());
        rejected(commit_quote(&tx, &q, &buyer, false));
        confirmed_probe(&tx, "physical", now);
        tx.execute("DELETE FROM installation_health_checks", [])
            .unwrap();
        rejected(commit_quote(&tx, &q, &buyer, false));
        tx.execute(
            "INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,reason)
                    VALUES('physical',?1,1,'probe_succeeded')",
            params![now],
        )
        .unwrap();
        assert!(quote().is_err()); // The supply view must also have recovered.
        confirmed_probe(&tx, "physical", now);
        assert!(quote().is_ok());
    }

    #[test]
    fn missing_public_checks_do_not_block_otherwise_valid_orders() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        listed(&tx);
        tx.execute("CREATE TEMP TABLE installation_health_checks(broken)", [])
            .unwrap();
        let buyer = actor("alpha");
        commit_quote(&tx, &offer(&tx, &buyer), &buyer, false).unwrap();
    }

    #[test]
    fn console_failure_does_not_block_an_existing_monthly_renewal() {
        let (c, id, end) = grant_fixture(0, 72 * 3600);
        wallet::settle_monthly_segment_tx(
            &c,
            &id,
            "served",
            MONTH_START,
            MONTH_END,
            true,
            MONTH_END,
        )
        .unwrap();
        crate::market_wallet::credit_verified_topup_tx(
            &c, "buyer", "renewal", 1000, "paid", MONTH_END,
        )
        .unwrap();
        console::failures(&c, "host-1", end);
        confirmed_probe(&c, "host-1", end);
        assert!(wallet::renew_monthly_contract_tx(&c, &id, MONTH_END).unwrap());
        lease_cycle_tx(&c, end + 3600).unwrap();
        assert!(extension(&c).1 > end + 72 * 3600);
    }

    #[test]
    fn listing_checks_block_a_failed_console_even_before_the_first_listing() {
        let c = crate::test_support::database().unwrap();
        console::failures(&c, "new", stamp());
        assert!(matches!(
            console_blocker(&c, "new").unwrap(),
            Some(ListingBlocker::ConsoleUnreachable)
        ));
        assert!(console_blocker(&c, "other").unwrap().is_none());
    }

    #[test]
    fn tenant_sees_the_console_problem_only_during_the_active_rental() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        let (lease, now) = active_for_cleanup(&tx, None);
        let config = crate::store::tests::test_config("console-down");
        let rows = || {
            buyer_leases(
                &tx,
                &config,
                "alpha",
                &LeaseListQuery {
                    current: true,
                    focus: None,
                    lease_id: None,
                },
            )
            .unwrap()
        };
        console::failures(&tx, "physical", now);
        confirmed_probe(&tx, "physical", now);
        assert_eq!(rows()[0]["consoleUnreachable"], true);
        fence(&tx, "physical", &lease, now + 1).unwrap();
        assert_ne!(rows()[0]["consoleUnreachable"], true);
    }

    #[tokio::test]
    async fn public_catalog_only_gets_a_console_flag_and_owner_gets_first_confirmation() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        let s = proxy_test_state(&proxy_test_config("console-catalog"), Default::default());
        let first = stamp() - 300;
        {
            let c = s.store.conn.lock().await;
            inventory_tests::paid_client_fixture(&c, "machine", "seller");
            console::failures(&c, "machine", first);
            confirmed_probe(&c, "machine", first);
            let mut st = status(1, None);
            st.owner_email = "seller@example.test".into();
            st.listed_owner = Some(st.owner_email.clone());
            st.hardware = Some(Hardware {
                arch: "x86_64".into(),
                cpu: Some(2.0),
                memory_bytes: None,
                disk_bytes: None,
            });
            assert!(apply_status(&c, "machine", 1, &st, first + 300).unwrap());
            confirmed_probe(&c, "machine", first + 300);
        }
        let public = public_listings_value(&s).await.unwrap();
        let card = &public["listings"][0];
        assert_eq!(card["availability"], "unavailable");
        assert_eq!(card["consoleUnreachable"], true);
        assert!(card["lastError"].is_null() && card.get("consoleUnreachableSince").is_none());
        let owner = listings_value_for_viewer(
            &s,
            ListingViewer {
                user_id: "seller".into(),
                email: "seller@example.test".into(),
            },
        )
        .await
        .unwrap();
        let card = &owner["listings"][0];
        assert_eq!(card["lastError"], "console_unreachable");
        assert_eq!(card["consoleUnreachableSince"], first);
    }

    #[test]
    fn console_failure_does_not_block_cleanup_handback_or_unlisting() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        let (lease, now) = active_for_cleanup(&tx, None);
        console::failures(&tx, "physical", now);
        confirmed_probe(&tx, "physical", now);
        let command = || {
            take_work(&tx, "physical").unwrap().1.unwrap().command["action"]["operation"].clone()
        };
        lifecycle::request_unlist(&tx, "physical", now).unwrap();
        fence(&tx, "physical", &lease, now + 1).unwrap();
        assert_eq!(command(), "fence");
        let mut st = status(3, current(&tx, "physical").unwrap().as_ref());
        st.fenced = true;
        assert!(apply_status(&tx, "physical", 3, &st, now + 2).unwrap());
        assert_eq!(command(), "clean");
        let mut clean = status(4, None);
        clean.awaiting_return = Some(lease);
        assert!(!apply_status(&tx, "physical", 4, &clean, now + 3).unwrap());
        assert_eq!(command(), "return");
        clean.sequence = 5;
        assert!(apply_status(&tx, "physical", 5, &clean, now + 4).unwrap());
        assert_eq!(command(), "unlist");
    }

    #[tokio::test]
    async fn entry_marks_follow_healthy_active_samples_and_never_rewrite_seller_health() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let proxy = crate::proxy::ProxyRegistry::default();
        let c = store.conn.lock().await;
        let tx = c.transaction().unwrap();
        wallet::tests::client_monthly_fixture(&tx, MONTH_START, 0);
        let start = chrono::DateTime::parse_from_rfc3339(MONTH_START)
            .unwrap()
            .timestamp()
            + 3600;
        let marks = || {
            tx.query_row(
                "SELECT count(*) FROM online_client_events WHERE kind='entry_down'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        let record =
            |at| entry::mark_tx(&tx, &store, &proxy, "host-1", "installation-1", at).unwrap();
        let fail = |at| {
            for offset in [60, 30] {
                tx.execute("INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,status,reason)
                            VALUES('host-1',?1,0,'unknown',?2)", params![at-offset, crate::client_web_probe::ENTRY_FAILURE]).unwrap();
            }
        };
        tx.execute("INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,status,reason)
                    VALUES('host-1',?1,1,'healthy','probe_succeeded')", params![start-86_400]).unwrap();
        for slot in 0..3 {
            let at = start + slot * 300;
            fail(at);
            assert_eq!(
                sample(&tx, "host-1", true, at).unwrap().as_deref(),
                Some("installation-1")
            );
            record(at);
            record(at);
            assert_eq!(marks(), slot + 1); // Only the previous mark survives after slot zero.
        }
        let status = outage::status_tx(&tx, "installation-1", start + 600)
            .unwrap()
            .unwrap();
        assert_eq!(status.week_seconds, 0);
        assert!(!status.exit_free);
        assert_eq!(
            tx.query_row(
                "SELECT sum(healthy) FROM online_client_probes WHERE seller_id='provider'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            3
        );
        assert_eq!(tx.query_row("SELECT count(*) FROM market_notification_outbox WHERE event_kind IN ('client_lease_down','client_lease_back')", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
        fail(start + 900);
        assert!(sample(&tx, "host-1", false, start + 900).unwrap().is_none());
        fail(start + 1200);
        assert!(sample(&tx, "host-1", true, start + 1200).unwrap().is_some());
        record(start + 1200);
        assert_eq!(marks(), 3); // A missing previous mark breaks continuity.
        tx.execute("UPDATE online_client_leases SET state='ending'", [])
            .unwrap();
        assert!(sample(&tx, "host-1", true, start + 1500).unwrap().is_none());
        tx.execute(
            "UPDATE online_client_leases SET state='released',released_at=?1",
            params![start + 1800],
        )
        .unwrap();
        assert!(sample(&tx, "host-1", true, start + 1800).unwrap().is_none());
        drop(tx);
        assert_eq!(
            c.query_row("SELECT count(*) FROM online_client_events", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    fn grant_fixture(trial: i64, grace: i64) -> (Connection, String, i64) {
        let c = crate::test_support::database().unwrap();
        let id = wallet::tests::client_monthly_fixture(&c, MONTH_START, trial);
        let end =
            chrono::DateTime::parse_from_rfc3339(if trial > 0 { MONTH_START } else { MONTH_END })
                .unwrap()
                .timestamp()
                + trial;
        c.execute(
            "UPDATE online_client_leases SET grant_until=?1",
            params![end + grace],
        )
        .unwrap();
        (c, id, end)
    }

    fn extension(c: &Connection) -> (i64, i64) {
        c.query_row("SELECT sequence,json_extract(request_json,'$.action.expiresAt') FROM online_client_operations
            WHERE json_extract(request_json,'$.action.operation')='extend'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap()
    }

    #[test]
    fn long_grant_never_extends_a_manual_month_or_a_cancelled_renewal() {
        for switched in [false, true] {
            let (c, id, end) = grant_fixture(0, 72 * 3600);
            if switched {
                assert!(
                    wallet::cancel_at_period_end_tx(&c, &id, "buyer", &iso(end - 60).unwrap())
                        .unwrap()
                );
            } else {
                c.execute(
                    "UPDATE market_platform_contracts SET renewal_policy='manual'",
                    [],
                )
                .unwrap();
            }
            let last = iso(end - 3600).unwrap();
            wallet::settle_monthly_segment_tx(&c, &id, "served", MONTH_START, &last, true, &last)
                .unwrap();
            c.execute(
                "UPDATE market_platform_contracts SET last_evaluated_at=?1",
                params![last],
            )
            .unwrap();
            assert!(!lease_cycle_tx(&c, end - 1).unwrap());
            assert!(lease_cycle_tx(&c, end).unwrap());
            assert_eq!(current(&c, "host-1").unwrap().unwrap().cutoff, Some(end));
            assert_eq!(
                c.query_row("SELECT reason FROM client_market_terminations", [], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap(),
                "workspace_expired"
            );
        }
    }

    #[test]
    fn worker_extends_old_grants_trials_and_late_suspensions() {
        let (c, _, end) = grant_fixture(0, 7200);
        assert!(!lease_cycle_tx(&c, end - 1).unwrap());
        assert_eq!(extension(&c).1, end + 72 * 3600);
        let (c, _, end) = grant_fixture(3600, 12 * 3600);
        assert!(!lease_cycle_tx(&c, end - 60).unwrap());
        assert!(extension(&c).1 >= end - 60 + 72 * 3600);
        let (c, id, end) = grant_fixture(0, 72 * 3600);
        wallet::settle_monthly_segment_tx(
            &c,
            &id,
            "served",
            MONTH_START,
            MONTH_END,
            true,
            MONTH_END,
        )
        .unwrap();
        let pause = end + 60 * 3600;
        assert!(!wallet::renew_monthly_contract_tx(&c, &id, &iso(pause).unwrap()).unwrap());
        assert!(!lease_cycle_tx(&c, pause).unwrap());
        assert!(extension(&c).1 >= pause + 24 * 3600);
        let mut empty = status(extension(&c).0, None);
        empty.owner_email = "provider@example.test".into();
        empty.listed_owner = Some(empty.owner_email.clone());
        assert!(!apply_status(&c, "host-1", empty.sequence, &empty, end + 72 * 3600).unwrap());
        assert!(!lease_cycle_tx(&c, end + 72 * 3600 + 300).unwrap());
        assert!(current(&c, "host-1").unwrap().unwrap().cutoff.is_none());
    }

    #[test]
    fn paid_renewal_survives_restart_and_reconnect_or_refunds_an_unreachable_client() {
        for reconnect in [true, false] {
            let (c, id, end) = grant_fixture(0, 72 * 3600);
            wallet::settle_monthly_segment_tx(
                &c,
                &id,
                "served",
                MONTH_START,
                MONTH_END,
                true,
                MONTH_END,
            )
            .unwrap();
            crate::market_wallet::credit_verified_topup_tx(
                &c, "buyer", "renewal", 1000, "paid", MONTH_END,
            )
            .unwrap();
            assert!(wallet::renew_monthly_contract_tx(&c, &id, MONTH_END).unwrap());
            assert!(!lease_cycle_tx(&c, end + 3 * 3600).unwrap());
            assert!(!lease_cycle_tx(&c, end + 71 * 3600).unwrap());
            let (seq, until) = extension(&c);
            let rental = current(&c, "host-1").unwrap().unwrap();
            assert!(until > rental.until);
            if reconnect {
                let mut receipt = status(seq, Some(&rental));
                receipt.owner_email = "provider@example.test".into();
                receipt.listed_owner = Some(receipt.owner_email.clone());
                receipt.grant.as_mut().unwrap().expires_at = until;
                assert!(apply_status(&c, "host-1", seq, &receipt, end + 71 * 3600).unwrap());
                assert_eq!(current(&c, "host-1").unwrap().unwrap().until, until);
                assert!(!lease_cycle_tx(&c, rental.until + 300).unwrap());
            } else {
                assert!(!lease_cycle_tx(&c, rental.until + 299).unwrap());
                assert!(lease_cycle_tx(&c, rental.until + 300).unwrap());
                let reason:String=c.query_row("SELECT reason FROM client_market_terminations WHERE compensation_cap_units=0",[],|r|r.get(0)).unwrap();
                assert_eq!(reason, "client_unreachable");
                settle_offline(
                    &c,
                    &rental.id,
                    rental.until,
                    rental.until + OFFLINE_SETTLEMENT_SECS,
                )
                .unwrap();
                assert_eq!(
                    crate::market_wallet::wallet_snapshot_tx(&c, "buyer")
                        .unwrap()
                        .available_units,
                    crate::market_wallet::units_from_minor(1000).unwrap()
                );
                crate::market_wallet::reconcile_wallet_tx(&c, "buyer").unwrap();
            }
        }
    }

    #[test]
    fn offline_ending_leases_cannot_starve_later_child_settlements() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE online_client_leases(id TEXT PRIMARY KEY, state TEXT, cutoff_at INTEGER);
             WITH RECURSIVE leases(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM leases WHERE n<101)
             INSERT INTO online_client_leases SELECT printf('lease-%03d',n),'ending',n FROM leases;
             INSERT INTO online_client_leases VALUES('already-released','released',0);",
        )
        .unwrap();
        let mut cursor = String::new();
        assert_eq!(next_exiting_batch(&c, &mut cursor).unwrap().len(), 100);
        // All 100 earlier parents are still waiting on disconnected Clients.
        assert_eq!(
            next_exiting_batch(&c, &mut cursor).unwrap(),
            [("lease-101".into(), 101)]
        );
        assert!(cursor.is_empty());
        assert_eq!(
            next_exiting_batch(&c, &mut cursor).unwrap()[0].0,
            "lease-001"
        );
    }

    #[test]
    fn offline_settlement_also_walks_leases_waiting_for_cleanup() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE online_client_leases(id TEXT PRIMARY KEY, state TEXT, cutoff_at INTEGER);
             INSERT INTO online_client_leases VALUES('a','ending',1),('b','cleaning',2),('c','active',NULL),('d','released',3);",
        )
        .unwrap();
        let mut cursor = String::new();
        assert_eq!(
            next_exiting_batch(&c, &mut cursor).unwrap(),
            [("a".into(), 1), ("b".into(), 2)]
        );
    }

    fn actor(id: &str) -> AuthSession {
        let now = Utc::now();
        AuthSession {
            financial_proof_id: None,
            session_id: format!("session-{id}"),
            user_id: id.into(),
            email: format!("{id}@example.org"),
            auth_source_kind: "browser".into(),
            auth_source_id: id.into(),
            access_token_hash: String::new(),
            refresh_token_hash: String::new(),
            access_expires_at: now + Duration::days(1),
            refresh_expires_at: now + Duration::days(10),
            created_at: now,
            last_used_at: now,
        }
    }
    fn listed(c: &Connection) {
        c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,owner_email,owner_verified_at,client_activated_at,market_lease_v1)
            VALUES('physical','key','linux','1','now','now','local','owner@example.org','now','now',1)",[]).unwrap();
        c.execute("INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at,healthy,observed_at,check_json)
            VALUES('physical','owner','owner@example.org','listed',1,1,0,unixepoch(),1,unixepoch(),json_object('exclusiveManagement',json('true')))",[]).unwrap();
    }
    fn offer(tx: &Transaction<'_>, buyer: &AuthSession) -> String {
        let quote = create_quote(
            tx,
            "physical",
            buyer,
            &Quote {
                revision: 1,
                auto_renew: false,
            },
        )
        .unwrap();
        quote["id"].as_str().unwrap().to_owned()
    }
    #[test]
    fn idle_release_is_frozen_and_a_switch_change_invalidates_the_quote() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        listed(&tx);
        let buyer = actor("buyer");
        let quote = offer(&tx, &buyer);
        assert!(tx.query_row("SELECT idle_release AND json_extract(projection_json,'$.idleRelease') FROM online_client_quotes WHERE id=?1",params![quote],|r| r.get::<_,bool>(0)).unwrap());
        tx.execute("UPDATE online_client_listings SET idle_release=0", [])
            .unwrap();
        assert!(commit_quote(&tx, &quote, &buyer, false).is_err());
        let off = offer(&tx, &buyer);
        assert!(
            !tx.query_row(
                "SELECT idle_release FROM online_client_quotes WHERE id=?1",
                params![off],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
    }

    #[test]
    fn seller_receipts_do_not_refresh_a_tenants_idle_clock() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        crate::test_support::online_lease(
            &c,
            "lease",
            "physical",
            "owner",
            "buyer",
            "2026-01-01T00:00:00Z",
        );
        c.execute("UPDATE online_client_quotes SET idle_release=1", [])
            .unwrap();
        let l = current(&c, "physical").unwrap().unwrap();
        for kind in ["restart", "tenant_restart"] {
            record(
                &c,
                &l,
                &[AccessEvent {
                    id: Uuid::new_v4().simple().to_string(),
                    kind: kind.into(),
                    at: stamp(),
                    occurrences: None,
                }],
            )
            .unwrap();
            let used: bool = c
                .query_row(
                    "SELECT last_used_at IS NOT NULL FROM online_client_leases",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(used, kind == "tenant_restart");
        }
    }

    #[test]
    fn live_account_or_wrong_workspace_blocks_immediate_unused_reclaim() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        crate::test_support::online_lease(
            &c,
            "lease",
            "physical",
            "owner",
            "buyer",
            "2026-01-01T00:00:00Z",
        );
        let l = current(&c, "physical").unwrap().unwrap();
        let mut st = status(2, Some(&l));
        assert!(idle::verify_empty(&st, "lease").is_ok());
        assert!(idle::verify_empty(&st, "another").is_err());
        st.move_providers = None;
        assert!(idle::verify_empty(&st, "lease").is_err());
        st.move_providers = Some(1);
        assert!(idle::verify_empty(&st, "lease").is_err());
    }

    #[test]
    fn positive_workspace_share_count_protects_a_share_before_sync() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        listed(&tx);
        let buyer = actor("buyer");
        let quote = offer(&tx, &buyer);
        commit_quote(&tx, &quote, &buyer, false).unwrap();
        let l = current(&tx, "physical").unwrap().unwrap();
        let now = stamp();
        let mut st = status(2, Some(&l));
        assert!(apply_status(&tx, "physical", 2, &st, now).unwrap());
        st.move_shares = Some(1);
        for at in [now + 1, now + 2] {
            assert!(apply_status(&tx, "physical", 2, &st, at).unwrap());
        }
        let mut data = json!({});
        idle::attach_tx(&tx, &l.id, now + 2, &mut data);
        assert_eq!(data["idle"]["days"], 7);
        assert_eq!(
            tx.query_row("SELECT last_used_at FROM online_client_leases", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            now + 1
        );
        assert!(idle::require_unused_tx(&tx, &l.id, now + 86400).is_err());
    }

    #[test]
    fn idle_release_waits_for_cleanup_then_notifies_both_and_allows_rebooking() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        listed(&tx);
        let buyer = actor("buyer");
        let quote = offer(&tx, &buyer);
        commit_quote(&tx, &quote, &buyer, false).unwrap();
        let l = current(&tx, "physical").unwrap().unwrap();
        let now = stamp();
        let mut st = status(2, Some(&l));
        assert!(apply_status(&tx, "physical", 2, &st, now).unwrap());
        let due = now + 3 * 86400;
        for at in [due - 86400, due] {
            tx.execute("WITH RECURSIVE slots(b) AS (SELECT ?1/300 UNION ALL SELECT b+1 FROM slots WHERE b<?2/300)
                INSERT OR IGNORE INTO online_client_probes SELECT 'physical',?3,b,b*300,1,'owner' FROM slots",params![now,at,l.id]).unwrap();
            tx.execute(
                "UPDATE online_client_listings SET healthy=1,observed_at=?1",
                params![at],
            )
            .unwrap();
            tx.execute("INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,status,reason)
                VALUES('physical',?1,1,'healthy','probe_succeeded')",params![at]).unwrap();
            if at < due {
                idle::scan_tx(&tx, at, &["physical".into()]).unwrap();
                tx.execute("INSERT INTO market_notification_deliveries
                    (id,event_id,recipient_user_id,channel,purpose,semantic_key,status,envelope_json,idempotency_key,next_attempt_at,created_at,sent_at)
                    SELECT id,id,recipient_user_id,'email',event_kind,dedupe_key,'sent','{}',id,created_at,created_at,created_at
                    FROM market_notification_outbox WHERE event_kind='client_lease_expiring'",[]).unwrap();
            }
        }
        assert!(lease_cycle_with_routes_tx(&tx, due, &["physical".into()]).unwrap());
        assert!(!record::reclaimed_early_tx(&tx, &l.id).unwrap());
        st.fenced = true;
        st.sequence = 3;
        assert!(apply_status(&tx, "physical", 3, &st, due + 1).unwrap());
        let receipts = || {
            tx.query_row("SELECT count(*) FROM market_notification_outbox
            WHERE event_kind='client_termination_settled' AND json_extract(payload_json,'$.reason')='idle'
              AND json_extract(payload_json,'$.idleDays')=3",[],|r|r.get::<_,i64>(0)).unwrap()
        };
        assert_eq!(receipts(), 0);
        assert!(apply_status(&tx, "physical", 4, &status(4, None), due + 2).unwrap());
        crate::client_market_termination::record_cleanup_confirmed_tx(
            &tx,
            &l.id,
            "physical",
            &iso(due + 3).unwrap(),
        )
        .unwrap();
        assert_eq!(receipts(), 2);
        assert!(current(&tx, "physical").unwrap().is_none());
        sample(&tx, "physical", true, stamp()).unwrap();
        let again = offer(&tx, &buyer);
        assert!(commit_quote(&tx, &again, &buyer, false).is_ok());
    }

    fn active_for_cleanup(tx: &Transaction<'_>, trial_hours: Option<u32>) -> (String, i64) {
        match trial_hours {
            None => listed(tx),
            Some(hours) => paid_listing(tx, hours),
        }
        let buyer = actor("alpha");
        commit_quote(tx, &offer(tx, &buyer), &buyer, false).unwrap();
        let rental = current(tx, "physical").unwrap().unwrap();
        let now = stamp();
        assert!(apply_status(tx, "physical", 2, &status(2, Some(&rental)), now).unwrap());
        (rental.id, now)
    }

    fn pause_wallet(c: &Connection, user: &str, now: i64) {
        crate::market_reconcile::case_tx(
            c,
            "wallet_projection_mismatch",
            "wallet",
            user,
            &iso(now).unwrap(),
        )
        .unwrap();
        assert!(
            crate::market_reconcile::finance_hold_tx(c, user)
                .unwrap()
                .is_some()
        );
    }

    fn money_rows(c: &Connection) -> [i64; 9] {
        [
            "market_wallet_accounts",
            "market_wallet_holds",
            "market_journal_transactions",
            "market_journal_postings",
            "market_journal_seals",
            "market_provider_earning_holds",
            "market_provider_earning_lots",
            "client_termination_compensations",
            "client_reclaim_compensations",
        ]
        .map(|table| {
            c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        })
    }

    fn assert_cleanup_result(c: &Connection, lease: &str, expected: &str) {
        let (state, availability, occupied): (String, String, bool) = c
            .query_row(
                "SELECT t.status,s.availability,s.occupied FROM client_market_terminations t
             JOIN online_client_supply s ON s.installation_id=t.host_id
             JOIN online_client_leases r ON r.id=t.installation_id
             JOIN client_cleanup_receipts e ON e.installation_id=r.id AND e.host_id=t.host_id
             WHERE r.id=?1 AND r.released_at IS NOT NULL AND t.cleanup_confirmed_at IS NOT NULL",
                params![lease],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, expected);
        let completed = expected == "completed";
        assert_eq!(occupied, !completed);
        assert_eq!(
            availability,
            if completed { "available" } else { "occupied" }
        );
        let notices: (i64, i64, i64) = c
            .query_row(
                "SELECT count(*),
                count(*) FILTER (WHERE audience='buyer' AND recipient_user_id=t.buyer_user_id),
                count(*) FILTER (WHERE audience='provider' AND recipient_user_id=t.provider_user_id)
             FROM market_notification_outbox n JOIN client_market_terminations t ON t.id=n.object_id
             WHERE t.installation_id=?1 AND n.event_kind='client_termination_settled'",
                params![lease],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(notices, if completed { (2, 1, 1) } else { (0, 0, 0) });
    }

    #[test]
    fn free_unused_and_idle_reclaims_complete_during_either_partys_wallet_hold() {
        for user in ["alpha", "owner"] {
            for reason in ["unused", "idle"] {
                let c = crate::test_support::database().unwrap();
                let tx = c.transaction().unwrap();
                let (lease, start) = active_for_cleanup(&tx, None);
                let due = start + 3 * 86400;
                pause_wallet(&tx, user, due);
                let before = money_rows(&tx);
                if reason == "unused" {
                    let request =
                        serde_json::from_value(json!({"reason":"idle","mode":"immediate"}))
                            .unwrap();
                    let _ = seller::schedule_tx(&tx, &lease, "owner", &request, due).unwrap();
                } else {
                    tx.execute("UPDATE online_client_leases SET reclaim_mode='idle',reclaim_reason='idle',
                        idle_days=3,reclaim_requested_at=?2-86400,reclaim_effective_at=?2 WHERE id=?1",
                        params![lease,due]).unwrap();
                    fence(&tx, "physical", &lease, due).unwrap();
                }
                assert!(apply_status(&tx, "physical", 3, &status(3, None), due + 1).unwrap());
                assert_cleanup_result(&tx, &lease, "completed");
                assert_eq!(
                    tx.query_row(
                        "SELECT reason FROM client_market_terminations WHERE installation_id=?1",
                        params![lease],
                        |r| r.get::<_, String>(0)
                    )
                    .unwrap(),
                    reason
                );
                assert_eq!(money_rows(&tx), before);
                assert!(
                    crate::market_reconcile::finance_hold_tx(&tx, user)
                        .unwrap()
                        .is_some()
                );
            }
        }
    }

    #[test]
    fn paid_and_trial_contracts_still_wait_for_either_partys_wallet_hold() {
        for user in ["alpha", "owner"] {
            for trial in [0, 24] {
                let c = crate::test_support::database().unwrap();
                let tx = c.transaction().unwrap();
                let (lease, start) = active_for_cleanup(&tx, Some(trial));
                fence(&tx, "physical", &lease, start).unwrap();
                pause_wallet(&tx, user, start);
                assert!(apply_status(&tx, "physical", 3, &status(3, None), start + 1).unwrap());
                assert_cleanup_result(&tx, &lease, "finance_pending");
            }
        }
    }

    #[test]
    fn retry_completes_a_released_free_lease_once_while_the_wallet_is_still_paused() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        let (lease, start) = active_for_cleanup(&tx, None);
        let due = start + 86400;
        pause_wallet(&tx, "alpha", due);
        let request = serde_json::from_value(json!({"reason":"idle","mode":"immediate"})).unwrap();
        let _ = seller::schedule_tx(&tx, &lease, "owner", &request, due).unwrap();
        // Reproduce the old saved receipt and open cleanup case without sending notices.
        tx.execute_batch("CREATE TEMP TRIGGER defer_free_cleanup BEFORE UPDATE OF status ON client_market_terminations
            WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'defer settlement'); END;").unwrap();
        assert!(apply_status(&tx, "physical", 3, &status(3, None), due + 1).unwrap());
        tx.execute_batch("DROP TRIGGER defer_free_cleanup").unwrap();
        tx.commit().unwrap();
        assert_cleanup_result(&c, &lease, "finance_pending");
        let before = money_rows(&c);
        for (offset, count) in [(30, 1), (60, 0)] {
            let at = iso(due + offset).unwrap();
            assert_eq!(
                crate::client_market_termination::recover_cleanup_isolated(&c, &at).unwrap(),
                count
            );
            assert_cleanup_result(&c, &lease, "completed");
        }
        assert!(
            crate::market_reconcile::finance_hold_tx(&c, "alpha")
                .unwrap()
                .is_some()
        );
        assert_eq!(money_rows(&c), before);
    }

    #[test]
    fn free_cleanup_still_requires_valid_termination_evidence() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        let (lease, start) = active_for_cleanup(&tx, None);
        // A policy version without matching period terms fails the evidence check.
        tx.execute("INSERT INTO client_market_terminations (id,installation_id,host_id,buyer_user_id,
            provider_user_id,policy_version,rate_bps,period_amount_units,remaining_units,compensation_cap_units,
            reason,responsibility,status,cutoff_at,updated_at)
            VALUES ('invalid',?1,'physical','alpha','owner',1,0,0,0,0,'workspace_expired','none','cleanup_pending',?2,?2)",
            params![lease,iso(start).unwrap()]).unwrap();
        assert!(!crate::client_market_termination::evidence_valid_tx(&tx, "invalid").unwrap());
        fence(&tx, "physical", &lease, start).unwrap();
        assert!(apply_status(&tx, "physical", 3, &status(3, None), start + 1).unwrap());
        assert_cleanup_result(&tx, &lease, "finance_pending");
    }

    fn status(seq: i64, rental: Option<&Rental>) -> ClientStatus {
        ClientStatus {
            move_accounts: Some(0),
            move_providers: Some(0),
            move_shares: Some(0),
            exclusive_management: true,
            upgrade_busy: false,
            awaiting_return: None,
            capability: "marketLeaseV1".into(),
            owner_rental: true,
            owner_email: "owner@example.org".into(),
            listed_owner: Some("owner@example.org".into()),
            sequence: seq,
            grant: rental.map(|r| Grant {
                buyer_id: Some(r.buyer.clone()),
                lease_id: r.id.clone(),
                tenant_email: r.email.clone(),
                alias: r.label.clone(),
                expires_at: r.until,
            }),
            running_lease: rental.map(|r| r.id.clone()),
            switching: false,
            fenced: false,
            cleanup_safe: true,
            hardware: None,
            ai_reach: Value::Null,
            events: vec![],
            version: "test".into(),
            physical_host_lease: false,
        }
    }

    fn mark_offline(c: &Connection, next: i64) {
        c.execute(
            "UPDATE online_client_listings SET probe_error='tunnel_offline',next_probe=?1,observed_at=unixepoch()-?2",
            params![next, RECHECK_SECS],
        )
        .unwrap();
    }

    fn next_probe(c: &Connection, id: &str) -> i64 {
        c.query_row(
            "SELECT next_probe FROM online_client_listings WHERE installation_id=?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn total_changes(c: &Connection) -> i64 {
        c.query_row("SELECT total_changes()", [], |r| r.get(0))
            .unwrap()
    }

    fn assert_single_probe(c: &Connection, lease: &str, at: i64, healthy: bool) {
        let probe = c
            .query_row(
                "SELECT count(*),checked_at,healthy FROM online_client_probes WHERE lease_id=?1",
                params![lease],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(probe, (1, at, healthy));
    }

    #[test]
    fn unreleased_reconnect_only_wakes_a_waiting_operation() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        // Old enough that only the lease holds the check back.
        let now = stamp() - 60;
        let start = iso(now).unwrap();
        crate::test_support::online_lease(&c, "lease", "physical", "owner", "buyer", &start);
        mark_offline(&c, now + 300);
        sample(&c, "physical", false, now).unwrap();
        let seq = advance(&c, "physical").unwrap();
        let command = json!({"operation":"extend","leaseId":"lease","expiresAt":now+3600});
        queue(&c, "physical", seq, command).unwrap();
        c.execute_batch(
            "UPDATE online_client_operations SET next_attempt=unixepoch()+300,attempts=3",
        )
        .unwrap();
        let connected = ["physical".to_owned()];
        for state in ["starting", "active", "ending", "cleaning"] {
            c.execute("UPDATE online_client_leases SET state=?1", params![state])
                .unwrap();
            let before = total_changes(&c);
            wake_reconnected(&c, &connected).unwrap();
            assert_eq!(total_changes(&c), before, "{state}");
            assert_eq!(next_probe(&c, "physical"), now + 300);
        }

        c.execute_batch("UPDATE online_client_operations SET waiting_reconnect=1")
            .unwrap();
        wake_reconnected(&c, &connected).unwrap();
        assert_eq!(next_probe(&c, "physical"), 0);
        let operation = c.query_row("SELECT waiting_reconnect,next_attempt,attempts,delivery_attempts FROM online_client_operations", [],
            |r| Ok([r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?])).unwrap();
        assert_eq!(operation, [0, 0, 3, 0]);
        assert_single_probe(&c, "lease", now, false);
    }

    #[test]
    fn reconnect_wakes_only_connected_idle_offline_listings_once() {
        let c = crate::test_support::database().unwrap();
        let connected = [
            "back",
            "online",
            "paused",
            "upgrading",
            "control_unavailable",
            "due",
            "unlisted",
            "flapping",
        ]
        .map(String::from);
        for id in connected.iter().map(String::as_str).chain(["away"]) {
            crate::test_support::online_listing(&c, id, "owner", "owner@example.org");
        }
        let later = stamp() + 300;
        mark_offline(&c, later);
        c.execute_batch(
            "UPDATE online_client_listings SET probe_error=NULL WHERE installation_id='online';
             UPDATE online_client_listings SET paused_at=unixepoch() WHERE installation_id='paused';
             UPDATE online_client_listings SET probe_error=installation_id WHERE installation_id IN ('upgrading','control_unavailable');
             UPDATE online_client_listings SET next_probe=1 WHERE installation_id='due';
             UPDATE online_client_listings SET state='unlisted' WHERE installation_id='unlisted';
             UPDATE online_client_listings SET observed_at=unixepoch() WHERE installation_id='flapping';",
        ).unwrap();

        let before = total_changes(&c);
        wake_reconnected(&c, &connected).unwrap();
        assert_eq!(next_probe(&c, "back"), 0);
        assert_eq!(next_probe(&c, "away"), later);
        assert_eq!(next_probe(&c, "flapping"), later);
        assert_eq!(total_changes(&c), before + 1);
        // Even an UPDATE matching zero rows would fail on the second pass.
        c.execute_batch("PRAGMA query_only=ON").unwrap();
        wake_reconnected(&c, &connected).unwrap();
    }

    #[test]
    fn reconnect_success_replaces_the_failed_slot_and_restores_supply() {
        let c = crate::test_support::database().unwrap();
        crate::market_provider_rank::tests::insert_profile(&c, "mp_client", Some("owner"));
        listed(&c);
        let start = (stamp() - RECHECK_SECS) / 300 * 300;
        mark_offline(&c, stamp() + 300);
        sample(&c, "physical", false, start).unwrap();
        let availability = || {
            c.query_row("SELECT availability FROM online_client_supply", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
        };
        assert_eq!(availability(), "offline");
        wake_reconnected(&c, &["physical".into()]).unwrap();
        assert_eq!(next_probe(&c, "physical"), 0);
        let (seq, _, _) = take_work(&c, "physical").unwrap();
        let now = start + 10;
        assert!(apply_status(&c, "physical", seq, &status(seq, None), now).unwrap());
        save_probe_error(&c, "physical", seq, Some("tunnel_offline"), None, now).unwrap();
        sample(&c, "physical", true, now).unwrap();
        assert_single_probe(&c, "", now, true);
        assert_eq!(availability(), "available");
        let supply =
            crate::market_providers::live_supply(&c, Some("mp_client"), now * 1000, None).unwrap();
        assert_eq!(supply["mp_client"].inventory.idle_host_total, 1);
    }

    #[test]
    fn control_unavailable_gets_one_short_retry_only_while_idle() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        let now = stamp();
        let fail = |at| {
            let (seq, _, _) = take_work(&c, "physical").unwrap();
            let scheduled = next_probe(&c, "physical");
            let previous: Option<String> = c
                .query_row("SELECT probe_error FROM online_client_listings", [], |r| {
                    r.get(0)
                })
                .unwrap();
            save_probe_error(
                &c,
                "physical",
                seq,
                previous.as_deref(),
                Some("control_unavailable"),
                at,
            )
            .unwrap();
            scheduled
        };
        mark_offline(&c, now + 300);
        fail(now);
        assert_eq!(next_probe(&c, "physical"), now + 30);
        let normal = fail(now + 30);
        assert_eq!(next_probe(&c, "physical"), normal);

        let start = iso(now).unwrap();
        crate::test_support::online_lease(&c, "lease", "physical", "owner", "buyer", &start);
        mark_offline(&c, now + 300);
        let leased = fail(now);
        assert_eq!(next_probe(&c, "physical"), leased);
    }

    #[test]
    fn only_egress_checks_change_ai_results_and_a_new_ip_starts_over() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        let read = || {
            ai_reach::stored(c.query_row(
            "SELECT check_json FROM online_client_listings WHERE installation_id='physical'", [], |r| r.get(0),
        ).unwrap())
        };
        let probe = |ip, report, now| apply_egress(&c, "physical", ip, None, &report, now).unwrap();
        probe("192.0.2.1", json!({"openai":"ok","claude":"blocked"}), 100);
        probe("192.0.2.1", json!({"openai":"blocked"}), 200);
        let expected = read();
        assert_eq!(expected["openai"]["blockedCount"], 1);
        let mut st = status(1, None);
        st.ai_reach = json!({"openai":"blocked","claude":"ok"});
        st.hardware = Some(Hardware {
            arch: "aarch64".into(),
            cpu: Some(2.0),
            memory_bytes: None,
            disk_bytes: None,
        });
        assert!(apply_status(&c, "physical", 1, &st, 300).unwrap());
        assert_eq!(read(), expected);
        st.hardware = None;
        st.owner_rental = false;
        assert!(apply_status(&c, "physical", 1, &st, 400).unwrap());
        assert_eq!(read(), expected);
        probe("192.0.2.2", json!({"claude":"ok"}), 500);
        assert_eq!(
            ai_reach::public(&read(), 500),
            json!({
                "openai":{"state":"unknown","checkedAt":null},"claude":{"state":"ok","checkedAt":500}
            })
        );
    }

    #[test]
    fn two_consecutive_refusals_notify_the_current_tenant_once() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        let now = stamp();
        crate::test_support::online_lease(
            &c,
            "lease",
            "physical",
            "owner",
            "buyer",
            &iso(now).unwrap(),
        );
        let probe = |state: &str, hour: i64| {
            apply_egress(
                &c,
                "physical",
                "192.0.2.1",
                None,
                &json!({"openai":state,"claude":state}),
                now + hour * EGRESS_RECHECK_SECS,
            )
            .unwrap()
        };
        let count = || {
            c.query_row("SELECT count(*) FROM market_notification_outbox
            WHERE event_kind='client_ai_unreachable' AND recipient_user_id='buyer' AND object_id='lease'",
            [], |r| r.get::<_, i64>(0)).unwrap()
        };
        probe("ok", 0);
        probe("blocked", 1);
        assert_eq!(count(), 0);
        probe("blocked", 2);
        assert_eq!(count(), 1);
        probe("blocked", 3);
        probe("unknown", 4);
        probe("blocked", 5);
        assert_eq!(count(), 1);
        let services: String = c
            .query_row(
                "SELECT json_extract(payload_json,'$.services') FROM market_notification_outbox
            WHERE event_kind='client_ai_unreachable'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(services, "Claude / OpenAI");
    }

    #[test]
    fn offline_expiry_serializes_with_quotes_and_rolls_back_with_cleanup() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        let buyer = actor("buyer");
        let now = stamp();
        let last_seen = iso(now - 21_601).unwrap();
        c.execute(
            "UPDATE installations SET last_seen_at=?1 WHERE id='physical'",
            params![last_seen],
        )
        .unwrap();
        let tx = c.transaction().unwrap();
        let quote = offer(&tx, &buyer);
        tx.commit().unwrap();
        let expire = |tx: &Transaction<'_>, cutoff: &str| {
            lifecycle::unlist_offline_tx(tx, cutoff, &Default::default(), now).unwrap()
        };
        let cutoff = iso(now - 21_600).unwrap();
        {
            let tx = c.transaction().unwrap();
            assert_eq!(expire(&tx, &last_seen), 0);
            assert_eq!(expire(&tx, &cutoff), 1);
            assert!(commit_quote(&tx, &quote, &buyer, false).is_err());
            // Drop the transaction as a later cleanup error would.
        }
        let tx = c.transaction().unwrap();
        assert!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM online_client_operations)",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        commit_quote(&tx, &quote, &buyer, false).unwrap();
        assert_eq!(expire(&tx, &cutoff), 1);
        assert_eq!(expire(&tx, &cutoff), 0);
        assert!(current(&tx, "physical").unwrap().is_some());
        assert!(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM client_runtime_gc_protection WHERE installation_id='physical')",
            [], |r| r.get::<_, bool>(0)
        ).unwrap());
    }

    #[test]
    fn offline_unlisting_is_immediate_idempotent_and_invalidates_quotes() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        let tx = c.transaction().unwrap();
        let buyer = actor("buyer");
        let quote = offer(&tx, &buyer);
        lifecycle::request_unlist(&tx, "physical", stamp()).unwrap();
        let state:(String,bool,i64)=tx.query_row("SELECT state,unlist_pending,sequence FROM online_client_listings WHERE installation_id='physical'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(state, ("unlisted".into(), true, 2));
        assert!(commit_quote(&tx, &quote, &buyer, false).is_err());
        lifecycle::request_unlist(&tx, "physical", stamp()).unwrap();
        assert_eq!(
            tx.query_row(
                "SELECT sequence FROM online_client_listings WHERE installation_id='physical'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        let mut stale = status(1, None);
        stale.listed_owner = None;
        assert!(!apply_status(&tx, "physical", 2, &stale, stamp()).unwrap());
        assert!(tx.query_row("SELECT unlist_pending FROM online_client_listings WHERE installation_id='physical'",[],|r|r.get::<_,bool>(0)).unwrap());
        let mut confirmed = status(2, None);
        confirmed.listed_owner = None;
        assert!(apply_status(&tx, "physical", 2, &confirmed, stamp()).unwrap());
        assert!(!tx.query_row("SELECT unlist_pending FROM online_client_listings WHERE installation_id='physical'",[],|r|r.get::<_,bool>(0)).unwrap());
    }

    #[test]
    fn unlisting_an_active_rental_preserves_its_command_and_identity_protection() {
        let c = crate::test_support::database().unwrap();
        listed(&c);
        crate::test_support::online_lease(
            &c,
            "active-lease",
            "physical",
            "owner",
            "buyer",
            &iso(stamp()).unwrap(),
        );
        c.execute(
            "UPDATE online_client_listings SET sequence=2 WHERE installation_id='physical'",
            [],
        )
        .unwrap();
        queue(
            &c,
            "physical",
            2,
            json!({"operation":"extend","leaseId":"active-lease","expiresAt":stamp()+3600}),
        )
        .unwrap();
        let before:String=c.query_row("SELECT request_json FROM online_client_operations WHERE installation_id='physical'",[],|r|r.get(0)).unwrap();
        lifecycle::request_unlist(&c, "physical", stamp()).unwrap();
        let after:String=c.query_row("SELECT request_json FROM online_client_operations WHERE installation_id='physical'",[],|r|r.get(0)).unwrap();
        assert_eq!(before, after);
        assert!(current(&c, "physical").unwrap().is_some());
        assert!(
            c.execute(
                "UPDATE installations SET owner_email='intruder@example.org' WHERE id='physical'",
                []
            )
            .is_err()
        );
        assert!(
            c.execute("DELETE FROM installations WHERE id='physical'", [])
                .is_err()
        );
    }
    #[test]
    fn legacy_management_promotes_only_after_the_current_grant_is_reconciled() {
        let conn = crate::test_support::database().unwrap();
        listed(&conn);
        let now = stamp();
        crate::test_support::online_lease(
            &conn,
            "old-lease",
            "physical",
            "owner",
            "buyer",
            &iso(now).unwrap(),
        );
        conn.execute("UPDATE online_client_listings SET sequence=2,check_json='invalid' WHERE installation_id='physical'", []).unwrap();
        let lease = current(&conn, "physical").unwrap().unwrap();
        let mut receipt = status(2, Some(&lease));
        receipt.grant.as_mut().unwrap().expires_at -= 1;
        assert!(!apply_status(&conn, "physical", 2, &receipt, now).unwrap());
        assert_eq!(
            current(&conn, "physical")
                .unwrap()
                .unwrap()
                .management_version,
            1
        );
        receipt.grant.as_mut().unwrap().expires_at = lease.until;
        receipt.fenced = true;
        assert!(!apply_status(&conn, "physical", 2, &receipt, now).unwrap());
        receipt.fenced = false;
        receipt.awaiting_return = Some(lease.id.clone());
        assert!(!apply_status(&conn, "physical", 2, &receipt, now).unwrap());
        receipt.awaiting_return = None;
        apply_status(&conn, "physical", 2, &receipt, lease.until).unwrap();
        assert_eq!(
            current(&conn, "physical")
                .unwrap()
                .unwrap()
                .management_version,
            1
        );
        assert!(apply_status(&conn, "physical", 2, &receipt, now).unwrap());
        let migrated = current(&conn, "physical").unwrap().unwrap();
        assert_eq!(migrated.id, lease.id);
        assert_eq!(migrated.management_version, 2);
    }

    #[test]
    fn finite_free_quotes_reserve_supplier_allowance_until_activation() {
        let conn = crate::test_support::database().unwrap();
        let tx = conn.transaction().unwrap();
        listed(&tx);
        crate::test_support::online_listing(&tx, "second", "owner", "owner@example.org");
        tx.execute(
            "UPDATE online_client_listings SET free_days=CASE installation_id WHEN 'physical' THEN 1 ELSE 2 END",
            [],
        )
        .unwrap();

        let buyer = actor("alpha");
        let quote = |id| {
            create_quote(
                &tx,
                id,
                &buyer,
                &Quote {
                    revision: 1,
                    auto_renew: false,
                },
            )
            .unwrap()
        };
        let first = quote("physical");
        let stale = quote("second");
        assert_eq!(first["terms"]["freeSecondsRemaining"], 86_400);
        assert_eq!(stale["terms"]["freeSecondsRemaining"], 172_800);
        commit_quote(&tx, first["id"].as_str().unwrap(), &buyer, false).unwrap();
        assert!(matches!(
            commit_quote(&tx, stale["id"].as_str().unwrap(), &buyer, false),
            Err(AppError::Conflict(_))
        ));

        let second = quote("second");
        assert_eq!(second["terms"]["freeSecondsRemaining"], 86_400);
        commit_quote(&tx, second["id"].as_str().unwrap(), &buyer, false).unwrap();
        let granted = || {
            tx.query_row(
            "SELECT granted_seconds FROM market_free_usage_ledgers WHERE scope_kind='supplier' AND buyer_user_id='alpha' AND supplier_user_id='owner'",
            [],
            |row| row.get::<_, i64>(0),
        ).unwrap()
        };
        for (id, total) in [("second", 86_400), ("physical", 172_800)] {
            let rental = current(&tx, id).unwrap().unwrap();
            activate(&tx, id, &rental, stamp()).unwrap();
            assert_eq!(current(&tx, id).unwrap().unwrap().state, "active");
            assert_eq!(granted(), total);
        }
    }

    #[test]
    fn first_call_is_scoped_to_the_active_tenant_and_cached_with_or_without_copy() {
        for copied in [false, true] {
            let c = crate::test_support::database().unwrap();
            let tx = c.transaction().unwrap();
            listed(&tx);
            let buyer = actor("alpha");
            commit_quote(&tx, &offer(&tx, &buyer), &buyer, false).unwrap();
            let rental = current(&tx, "physical").unwrap().unwrap();
            let config = crate::store::tests::test_config("first-call");
            let query = LeaseListQuery {
                current: true,
                focus: None,
                lease_id: None,
            };
            let card = || {
                buyer_leases(&tx, &config, "alpha", &query)
                    .unwrap()
                    .remove(0)
            };
            let check = |account: bool, connected: bool, called: bool, pending: bool| {
                assert_eq!(
                    card()["setup"],
                    json!({ "account": account, "connected": connected,
                    "called": called, "pending": pending })
                );
            };
            let record = |who, event| record_onboarding(&tx, who, &rental.id, event).unwrap();
            assert!(card().get("setup").is_none());
            let start = stamp();
            assert!(apply_status(&tx, "physical", 2, &status(2, Some(&rental)), start).unwrap());
            record("alpha", "connected"); // No binding yet.
            record("beta", "provider");
            check(false, false, false, false);
            if copied {
                record("alpha", "provider");
                check(false, false, false, true);
            }
            tx.execute(
                "INSERT INTO online_client_share_bindings VALUES('mine',?1),('second',?1)",
                params![rental.id],
            )
            .unwrap();
            record("beta", "connected");
            assert!(record_onboarding(&tx, "alpha", &rental.id, "called").is_err());
            check(true, false, false, false);
            if copied {
                record("alpha", "connected");
                check(true, true, false, false);
            }

            let log = |share: &str, email: &str, code: i64, health: i64, at: i64| {
                tx.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,
                    provider_id,provider_name,app_type,model,request_model,user_email,status_code,is_health_check,
                    created_at,latency_ms,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,is_streaming)
                    VALUES(?1,'physical',?2,'test','p','test','codex','m','m',?3,?4,?5,?6,1,0,0,0,0,0)",
                    params![Uuid::new_v4().to_string(), share, email, code, health, at]).unwrap();
            };
            log("other", &buyer.email, 200, 0, start + 1);
            log("mine", "beta@example.org", 200, 0, start + 1);
            log("mine", &buyer.email, 200, 1, start + 1);
            log("mine", &buyer.email, 200, 0, start - 1);
            log("mine", &buyer.email, 403, 0, start + 1);
            check(true, copied, false, false);
            log("second", &buyer.email, 201, 0, start + 2);
            check(true, true, true, false);
            // A read of any log status now errors. Cached calls must skip the subquery.
            tx.execute_batch("CREATE TEMP VIEW share_request_logs AS SELECT share_id,user_email,
                created_at,is_health_check,json('invalid') AS status_code FROM main.share_request_logs;").unwrap();
            check(true, true, true, false);
            tx.execute(
                "UPDATE online_client_leases SET state='ending',cutoff_at=unixepoch()",
                [],
            )
            .unwrap();
            record("alpha", "load_failed");
            assert!(card().get("setup").is_none());
            assert_eq!(
                tx.query_row(
                    "SELECT count(*) FROM client_rental_onboarding
                WHERE event IN ('called','load_failed')",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                1
            );
        }
    }

    #[test]
    fn checkout_replay_and_fencing_preserve_workspace_identity_until_cleanup() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        listed(&tx);
        let a = actor("alpha");
        let b = actor("beta");
        let alpha_quote = offer(&tx, &a);
        let beta_quote = offer(&tx, &b);
        let now = stamp();
        let started = commit_quote(&tx, &alpha_quote, &a, false).unwrap();
        assert_eq!(commit_quote(&tx, &alpha_quote, &a, false).unwrap(), started);
        assert!(commit_quote(&tx, &alpha_quote, &b, false).is_err());
        assert!(commit_quote(&tx, &beta_quote, &b, false).is_err());
        let rental = current(&tx, "physical").unwrap().unwrap();
        let config = crate::store::tests::test_config("workspace-access");
        let cards = |buyer: &str| {
            buyer_leases(
                &tx,
                &config,
                buyer,
                &LeaseListQuery {
                    current: true,
                    focus: Some(rental.id.clone()),
                    lease_id: Some(rental.id.clone()),
                },
            )
            .unwrap()
        };
        assert!(cards("beta").is_empty());
        assert_eq!(cards("alpha")[0]["canOpen"], false);
        let nonce = format!("lease_{}_{}", rental.id, Uuid::new_v4().simple());
        check_nonce(&tx, "physical", "client_tunnel_lease", &nonce).unwrap();
        check_nonce(&tx, "physical", "share_edit_ack", &nonce).unwrap();
        let mut first = status(2, Some(&rental));
        first.switching = true;
        assert!(!apply_status(&tx, "physical", 2, &first, now).unwrap());
        first.switching = false;
        assert!(apply_status(&tx, "physical", 2, &first, now).unwrap());
        let lifecycle = || {
            crate::public_hosts::get_by_label(&tx, &rental.alias)
                .unwrap()
                .unwrap()
                .lifecycle
        };
        assert_eq!(
            lifecycle(),
            crate::public_hosts::PublicHostLifecycle::Active
        );
        tx.execute(
            "INSERT INTO online_client_share_bindings VALUES('alpha-share',?1)",
            params![rental.id],
        )
        .unwrap();
        tx.execute_batch("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,subdomain,app_type,
                token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
            VALUES('alpha-share','pool','physical','alpha','alpha@example.org','alpha-share','codex',-1,0,0,'active','2026-01-01','2099-01-01','2026-01-01');
            INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
            VALUES('sale','alpha-share','physical','alpha@example.org','alpha','market','pool','[]',1,2),
                  ('draft','alpha-share','physical','alpha@example.org','alpha','market','pool','[]',3,NULL)").unwrap();
        assert_eq!(cards("alpha")[0]["tokenShareIds"], json!(["alpha-share"]));
        assert!(check_nonce(&tx, "physical", "get_installation_market_sales", "owner").is_err());
        check_nonce(&tx, "physical", "get_installation_market_sales", &nonce).unwrap();
        assert_eq!(cards("alpha")[0]["canOpen"], true);
        assert!(record_onboarding(&tx, "alpha", &rental.id, "bogus").is_err());
        record_onboarding(&tx, "beta", &rental.id, "provider").unwrap();
        for _ in 0..2 {
            record_onboarding(&tx, "alpha", &rental.id, "ready").unwrap();
        }
        assert_eq!(
            tx.query_row("SELECT count(*) FROM client_rental_onboarding", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row(
                include_str!("../../scripts/ops/client-onboarding.sql"),
                [],
                |r| r.get::<_, i64>(3)
            )
            .unwrap(),
            1
        );
        assert!(share_owner(&tx, "physical", "owner@example.org").unwrap() == "alpha@example.org");
        assert!(!allow_traffic(&tx, "physical", "owner-share").unwrap());
        assert!(allow_traffic(&tx, "physical", "alpha-share").unwrap());
        assert!(check_nonce(&tx, "physical", "share_sync", "stale-owner").is_err());
        first.events.push(AccessEvent {
            occurrences: Some(3),
            id: "1".repeat(32),
            kind: "assistance".into(),
            at: now,
        });
        for _ in 0..2 {
            assert!(apply_status(&tx, "physical", 2, &first, now).unwrap());
        }
        let (_, _, ack) = take_work(&tx, "physical").unwrap();
        assert_eq!(ack["received"], json!(["1".repeat(32)]));
        assert_eq!(ack["leaseId"], rental.id);
        assert_eq!(
            tx.query_row(
                "SELECT sum(occurrences) FROM online_client_events WHERE lease_id=?1",
                params![rental.id],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            3
        );
        assert_eq!(
            tx.query_row("SELECT count(*) FROM user_notification_events WHERE event_kind='client_workspace_access'", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            1
        );
        fence(&tx, "physical", &rental.id, now + 1).unwrap();
        assert_eq!(
            lifecycle(),
            crate::public_hosts::PublicHostLifecycle::Tombstoned
        );
        assert!(!allow_traffic(&tx, "physical", "alpha-share").unwrap());
        assert_eq!(cards("alpha")[0]["canOpen"], false);
        assert_eq!(cards("alpha")[0]["tokenShareIds"], json!([]));
        first.sequence = 3;
        first.fenced = true;
        assert_eq!(tx.query_row("SELECT count(*) FROM user_notification_events WHERE event_kind='client_workspace_ready'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        first.events.clear();
        first.cleanup_safe = false;
        assert!(!apply_status(&tx, "physical", 3, &first, now + 2).unwrap());
        assert!(commit_quote(&tx, &beta_quote, &b, false).is_err());
        first.cleanup_safe = true;
        assert!(apply_status(&tx, "physical", 3, &first, now + 2).unwrap());
        assert_eq!(current(&tx, "physical").unwrap().unwrap().state, "cleaning");
        assert!(!apply_status(&tx, "physical", 4, &first, now + 2).unwrap());
        assert!(apply_status(&tx, "physical", 4, &status(4, None), now + 3).unwrap());
        assert_eq!(tx.query_row("SELECT count(*) FROM token_market_listings WHERE share_id='alpha-share' AND retired_ms IS NOT NULL", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert!(allow_traffic(&tx, "physical", "owner-share").unwrap());
        let next = commit_quote(&tx, &beta_quote, &b, false).unwrap();
        assert_ne!(next["leaseId"], started["leaseId"]);
        assert!(!allow_traffic(&tx, "physical", "alpha-share").unwrap());
        assert!(check_share_id(&tx, "physical", "alpha-share").is_err());
        assert!(check_nonce(&tx, "physical", "share_edit_ack", &nonce).is_err());
        assert!(!apply_status(&tx, "physical", 5, &status(4, None), now + 4).unwrap());
        assert_eq!(
            lifecycle(),
            crate::public_hosts::PublicHostLifecycle::Tombstoned
        );
        tx.commit().unwrap();
    }

    #[test]
    fn cancel_before_begin_requires_a_durable_client_sequence() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        listed(&tx);
        let buyer = actor("alpha");
        let quote = offer(&tx, &buyer);
        let receipt = commit_quote(&tx, &quote, &buyer, false).unwrap();
        let now = stamp();
        fence(&tx, "physical", receipt["leaseId"].as_str().unwrap(), now).unwrap();
        assert!(!apply_status(&tx, "physical", 3, &status(1, None), now).unwrap());
        assert!(current(&tx, "physical").unwrap().is_some());
        assert!(apply_status(&tx, "physical", 3, &status(3, None), now).unwrap());
        assert!(current(&tx, "physical").unwrap().is_none());
        assert_eq!(
            commit_quote(&tx, &quote, &buyer, false).unwrap()["state"],
            "released"
        );
    }
    fn paid_listing(tx: &Transaction<'_>, trial_hours: u32) {
        listed(tx);
        let at = Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE market_finance_control SET mode='enabled',cutover_approved_at=?1",
            params![at],
        )
        .unwrap();
        for id in ["owner", "alpha"] {
            tx.execute("INSERT INTO users(id,email_normalized,email_verified_at,created_at,last_login_at) VALUES(?1,?2,?3,?3,?3)",
                params![id,format!("{id}@example.org"),at]).unwrap();
        }
        crate::market_access::configure_open_test_policy(tx, &actor("owner"), "USD", 1000, &at);
        tx.execute(
            "UPDATE online_client_listings SET cycle_price_minor=1000,trial_hours=?1 WHERE installation_id='physical'",
            params![trial_hours],
        )
        .unwrap();
        crate::market_wallet::credit_verified_topup_tx(
            tx,
            "alpha",
            "topup",
            1000,
            "local-fixture",
            &at,
        )
        .unwrap();
    }

    #[test]
    fn activation_tells_only_the_seller_once_without_tenant_identity() {
        for trial in [None, Some(0), Some(24)] {
            let c = crate::test_support::database().unwrap();
            let tx = c.transaction().unwrap();
            match trial {
                Some(hours) => paid_listing(&tx, hours),
                None => listed(&tx),
            }
            let buyer = actor("alpha");
            commit_quote(&tx, &offer(&tx, &buyer), &buyer, false).unwrap();
            let rental = current(&tx, "physical").unwrap().unwrap();
            let now = stamp();
            activate(&tx, "physical", &rental, now).unwrap();
            let active = current(&tx, "physical").unwrap().unwrap();
            activate(&tx, "physical", &active, now + 1).unwrap();
            let (count, recipient, raw): (i64, String, String) = tx
                .query_row(
                    "SELECT count(*),recipient_user_id,payload_json FROM market_notification_outbox
                 WHERE event_kind='market_sold'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(count, 1);
            assert_eq!(recipient, rental.seller);
            assert!(!raw.contains(&buyer.user_id) && !raw.contains(&buyer.email));
            let p: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(p["clientLabel"], rental.label);
            assert_eq!(p["installationId"], "physical");
            assert_eq!(p["priceMinor"], if trial.is_some() { 1000 } else { 0 });
            assert_eq!(p["paidUntil"].is_string(), trial == Some(0));
            assert_eq!(p["trialUntil"].is_string(), trial == Some(24));
            if trial == Some(24) {
                assert_eq!(
                    p["trialUntil"]
                        .as_str()
                        .unwrap()
                        .parse::<chrono::DateTime<Utc>>()
                        .unwrap()
                        .timestamp(),
                    now + 86400
                );
            }
        }
    }

    #[test]
    fn self_rental_freezes_zero_terms_and_remains_exclusive_through_cleanup() {
        for paid in [true, false] {
            let c = crate::test_support::database().unwrap();
            let tx = c.transaction().unwrap();
            if paid {
                paid_listing(&tx, 7 * 24);
            } else {
                listed(&tx);
                tx.execute("UPDATE online_client_listings SET free_days=2", [])
                    .unwrap();
            }
            let owner = actor("owner");
            let other = actor("alpha");
            let request = Quote {
                revision: 1,
                auto_renew: true,
            };
            let now = stamp();
            // Independent self-rental capability is also checked at commit.
            let external = offer(&tx, &other);
            assert!(create_quote(&tx, "physical", &owner, &request).is_err());
            let mut st = status(1, None);
            apply_status(&tx, "physical", 1, &st, now).unwrap();
            let quote = create_quote(&tx, "physical", &owner, &request).unwrap();
            let q = quote["id"].as_str().unwrap();
            let terms = &quote["terms"];
            assert_eq!(terms["listingPriceMinor"], if paid { 1000 } else { 0 });
            assert_eq!(terms["cyclePriceMinor"], 0);
            assert_eq!(terms["selfRental"], true);
            assert_eq!(terms["trialSeconds"], 0);
            assert_eq!(terms["autoRenew"], false);
            assert!(terms["freeDays"].is_null() && quote["walletFunding"].is_null());
            st.owner_rental = false;
            apply_status(&tx, "physical", 1, &st, now).unwrap();
            assert!(commit_quote(&tx, q, &owner, false).is_err());
            st.owner_rental = true;
            apply_status(&tx, "physical", 1, &st, now).unwrap();
            let receipt = commit_quote(&tx, q, &owner, false).unwrap();
            assert_eq!(commit_quote(&tx, q, &owner, false).unwrap(), receipt);
            assert!(commit_quote(&tx, &external, &other, false).is_err());
            let rental = current(&tx, "physical").unwrap().unwrap();
            assert!(rental.until >= now + 30 * 86400);
            apply_status(&tx, "physical", 2, &status(2, Some(&rental)), now).unwrap();
            assert_eq!(current(&tx, "physical").unwrap().unwrap().state, "active");
            assert!(
                wallet::contract_for_product_tx(&tx, "client_host", &rental.id)
                    .unwrap()
                    .is_none()
            );
            let traces: bool = tx
                .query_row(
                    "SELECT
                EXISTS(SELECT 1 FROM market_commission_quote_terms WHERE quote_id=?1) OR
                EXISTS(SELECT 1 FROM market_free_usage_ledgers WHERE buyer_user_id='owner') OR
                EXISTS(SELECT 1 FROM client_market_trial_scopes WHERE buyer_user_id='owner') OR
                EXISTS(SELECT 1 FROM market_wallet_holds WHERE user_id='owner')",
                    params![q],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!traces);
            fence(&tx, "physical", &rental.id, now + 1).unwrap();
            assert!(commit_quote(&tx, &external, &other, false).is_err());
            let mut stopped = status(3, Some(&rental));
            stopped.fenced = true;
            apply_status(&tx, "physical", 3, &stopped, now + 2).unwrap();
            assert!(commit_quote(&tx, &external, &other, false).is_err());
            let mut clean = status(4, None);
            clean.awaiting_return = Some(rental.id.clone());
            assert!(!apply_status(&tx, "physical", 4, &clean, now + 3).unwrap());
            assert!(current(&tx, "physical").unwrap().is_some());
            clean.sequence = 5;
            assert!(apply_status(&tx, "physical", 5, &clean, now + 4).unwrap());
            assert_ne!(
                commit_quote(&tx, &external, &other, false).unwrap()["leaseId"],
                receipt["leaseId"]
            );
        }
    }

    #[test]
    fn observed_installation_minutes_count_each_sampled_minute_once() {
        let conn = crate::test_support::database().unwrap();
        assert!(
            crate::store::installation_health_minutes_24h(&conn)
                .unwrap()
                .is_empty()
        );
        let minute = stamp() / 60 * 60 - 2 * 60;
        for (offset, status) in [
            (0, "healthy"),
            (5, "unhealthy"),
            (60, "unhealthy"),
            (-60, "unknown"),
            (-86400, "healthy"),
        ] {
            conn.execute("INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,status)
                VALUES('observed',?1,?2,?3)", params![minute+offset,status=="healthy",status]).unwrap();
        }
        assert_eq!(
            crate::store::installation_health_minutes_24h(&conn).unwrap()["observed"],
            (1, 2)
        );
    }

    #[test]
    fn checkout_after_trial_reset_requires_a_fresh_quote_even_with_the_same_remaining_time() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        paid_listing(&tx, 24);
        let buyer = actor("alpha");
        let quote = offer(&tx, &buyer);
        let balance = crate::market_wallet::wallet_snapshot_tx(&tx, "alpha").unwrap();
        tx.execute(
            "INSERT INTO client_market_trial_scopes(buyer_user_id,provider_user_id,host_id,current_epoch)
             VALUES ('alpha','owner','physical',1)", [],
        ).unwrap();
        let fresh_quote = offer(&tx, &buyer);
        let frozen = |id: &str| {
            tx.query_row(
            "SELECT trial_epoch, json_extract(projection_json,'$.trialSeconds') FROM online_client_quotes WHERE id=?1",
            params![id], |r| Ok((r.get::<_, i64>(0)?,r.get::<_, i64>(1)?)),
        ).unwrap()
        };
        assert_eq!(frozen(&quote), (0, 86_400));
        assert_eq!(frozen(&fresh_quote), (1, 86_400));
        assert!(matches!(
            commit_quote(&tx, &quote, &buyer, false),
            Err(AppError::Conflict(_))
        ));
        let after = crate::market_wallet::wallet_snapshot_tx(&tx, "alpha").unwrap();
        assert_eq!(after.available_units, balance.available_units);
        assert_eq!(after.held_units, balance.held_units);
        assert!(!tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_platform_contracts) OR EXISTS(SELECT 1 FROM online_client_leases)
                 OR EXISTS(SELECT 1 FROM online_client_operations)", [], |r| r.get::<_, bool>(0),
        ).unwrap());
        assert_eq!(
            commit_quote(&tx, &fresh_quote, &buyer, false).unwrap()["state"],
            "starting"
        );
    }

    #[test]
    fn maintenance_changes_lease_alerts_only_and_never_replays_recovery() {
        let run = |minutes: i64| {
            let c = crate::test_support::database().unwrap();
            let tx = c.transaction().unwrap();
            paid_listing(&tx, 0);
            let buyer = actor("alpha");
            commit_quote(&tx, &offer(&tx, &buyer), &buyer, false).unwrap();
            let l = current(&tx, "physical").unwrap().unwrap();
            let start = (stamp() / 3600 + 1) * 3600;
            assert!(apply_status(&tx, "physical", 2, &status(2, Some(&l)), start).unwrap());
            if minutes > 0 {
                tx.execute("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
                    VALUES('work','physical','owner','planned-restart',?1,?2,'upgrade','open',?1,?1)",
                    params![start*1000,(start+60*minutes)*1000]).unwrap();
            }
            let count = |kind: &str| {
                tx.query_row(
                    "SELECT count(*) FROM market_notification_outbox WHERE event_kind=?1",
                    params![kind],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
            };
            for slot in 0..12 {
                sample(&tx, "physical", false, start + slot * 300).unwrap();
                assert_eq!(
                    count("client_lease_down"),
                    i64::from(slot * 5 >= minutes + 10)
                );
            }
            let contract = wallet::contract_for_product_tx(&tx, "client_host", &l.id)
                .unwrap()
                .unwrap();
            wallet::settle_client_termination_tail_tx(&tx, &contract, &iso(start + 3600).unwrap())
                .unwrap();
            for slot in 12..=26 {
                sample(&tx, "physical", true, start + slot * 300).unwrap();
            }
            assert_eq!(count("client_lease_back"), i64::from(minutes < 60));
            if minutes == 30 {
                let p:String=tx.query_row("SELECT payload_json FROM market_notification_outbox WHERE event_kind='client_lease_down'",[],|r|r.get(0)).unwrap();
                let notice: Value = serde_json::from_str(&p).unwrap();
                assert_eq!(notice["startedAt"], start);
                assert!(
                    crate::market_notifications::localized_copy("client_lease_down", &notice)
                        .unwrap()
                        .zh
                        .contains("超过了计划的维护时间")
                );
            }
            let refund = outage::refunded_tx(&tx, &l.id, start, start + 3600).unwrap();
            assert!(refund.0 > 0);
            refund
        };
        let baseline = run(0);
        assert_eq!(baseline, run(30));
        assert_eq!(baseline, run(120));
    }

    #[test]
    fn outage_notices_follow_active_lease_samples_and_actual_refunds_once() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        paid_listing(&tx, 0);
        let buyer = actor("alpha");
        commit_quote(&tx, &offer(&tx, &buyer), &buyer, false).unwrap();
        let l = current(&tx, "physical").unwrap().unwrap();
        let start = (stamp() / 3600 + 1) * 3600;
        assert!(apply_status(&tx, "physical", 2, &status(2, Some(&l)), start).unwrap());
        let count = |event: &str| {
            tx.query_row(
            "SELECT count(*) FROM market_notification_outbox WHERE event_kind=?1 AND recipient_user_id='alpha' AND object_id=?2",
            params![event,l.id], |r| r.get::<_,i64>(0)).unwrap()
        };
        for slot in 0..12 {
            sample(&tx, "physical", (1..4).contains(&slot), start + slot * 300).unwrap();
            assert_eq!(count("client_lease_down"), i64::from(slot >= 6));
        }
        let contract = wallet::contract_for_product_tx(&tx, "client_host", &l.id)
            .unwrap()
            .unwrap();
        wallet::settle_client_termination_tail_tx(&tx, &contract, &iso(start + 3600).unwrap())
            .unwrap();
        for slot in 12..=15 {
            sample(&tx, "physical", true, start + slot * 300).unwrap();
            assert_eq!(count("client_lease_back"), i64::from(slot >= 14));
        }
        let (amount,seconds,pending):(String,i64,bool) = tx.query_row(
            "SELECT payload_json->>'refundUnits',payload_json->>'seconds',payload_json->>'pending'
             FROM market_notification_outbox WHERE event_kind='client_lease_back'",
             [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        let refund: i64 = tx
            .query_row(
                "SELECT refunded_units FROM market_platform_periods WHERE contract_id=?1",
                params![contract],
                |r| r.get(0),
            )
            .unwrap();
        assert!(refund > 0 && !pending);
        assert_eq!((amount, seconds), (refund.to_string(), 2400));
        tx.execute(
            "INSERT INTO market_notification_preferences VALUES ('alpha','client_lease_down',0,?1)",
            params![iso(start).unwrap()],
        )
        .unwrap();
        for slot in 16..=21 {
            sample(&tx, "physical", slot >= 19, start + slot * 300).unwrap();
        }
        assert_eq!(
            (count("client_lease_down"), count("client_lease_back")),
            (1, 1)
        );
        // The worker starts in the middle of a long outage. Replaying the
        // observation must not re-send the waiver or revive an old recovery.
        tx.execute(
            "UPDATE market_notification_preferences SET enabled=1 WHERE user_id='alpha'",
            [],
        )
        .unwrap();
        let since = start + 22 * 300;
        tx.execute("WITH RECURSIVE slots(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM slots WHERE n<575)
             INSERT INTO online_client_probes(installation_id,lease_id,bucket,checked_at,healthy,seller_id)
             SELECT 'physical',?1,?2/300+n,?2+n*300,0,'owner' FROM slots",params![l.id,since]).unwrap();
        let now = since + 48 * 3600;
        for _ in 0..2 {
            sample(&tx, "physical", false, now).unwrap();
        }
        assert_eq!(
            (count("client_lease_down"), count("client_lease_exit_free")),
            (2, 1)
        );
        let payload = json!({"leaseId":l.id,"startedAt":since});
        let live =
            || outage::current_tx(&tx, "alpha", "client_lease_exit_free", &payload, now).unwrap();
        assert!(live());
        fence(&tx, "physical", &l.id, now).unwrap();
        assert!(!live());
    }

    #[test]
    fn online_month_charges_only_confirmed_ten_of_twelve_hours() {
        let c = crate::test_support::database().unwrap();
        let tx = c.transaction().unwrap();
        paid_listing(&tx, 0);
        let buyer = actor("alpha");
        let quote = offer(&tx, &buyer);
        // A new policy takes effect while the buyer is reviewing the quote.
        let at = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO market_commission_policies VALUES (2,500,?1,'owner',?1)",
            params![at],
        )
        .unwrap();
        let start = (stamp() / 3600 + 1) * 3600;
        commit_quote(&tx, &quote, &buyer, false).unwrap();
        assert!(
            crate::market_wallet::wallet_snapshot_tx(&tx, "alpha")
                .unwrap()
                .held_units
                > 0
        );
        let l = current(&tx, "physical").unwrap().unwrap();
        let contract = wallet::contract_for_product_tx(&tx, "client_host", &l.id)
            .unwrap()
            .unwrap();
        assert!(apply_status(&tx, "physical", 2, &status(2, Some(&l)), start).unwrap());
        let commission = tx.query_row(
            "SELECT q.policy_version,q.rate_bps,c.policy_version,c.rate_bps,p.policy_version,p.rate_bps
             FROM market_commission_quote_terms q JOIN market_commission_contract_terms c ON c.quote_id=q.quote_id
             JOIN market_commission_periods p ON p.contract_id=c.contract_id
             WHERE q.quote_id=?1 AND q.provider_user_id='owner' AND c.contract_id=?2 AND p.source_kind='monthly_period'",
            params![quote, contract],
            |r| Ok([r.get::<_,i64>(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?]),
        ).unwrap();
        assert_eq!(commission, [1, 1000, 1, 1000, 1, 1000]);
        assert_eq!(
            commit_quote(&tx, &quote, &buyer, false).unwrap()["leaseId"],
            l.id
        );
        for (hour, success) in [(0, 10), (1, 9)] {
            for slot in 0..12 {
                sample(
                    &tx,
                    "physical",
                    slot < success,
                    start + hour * 3600 + slot * 300 + 1,
                )
                .unwrap();
            }
        }
        // A retry in an already successful slot cannot erase the observation
        // used for billing. The listing still reflects the most recent probe.
        sample(&tx, "physical", false, start + 9 * 300 + 2).unwrap();
        let cutoff = iso(start + 7200).unwrap();
        wallet::settle_client_termination_tail_tx(&tx, &contract, &cutoff).unwrap();
        wallet::settle_client_termination_tail_tx(&tx, &contract, &cutoff).unwrap();
        let verdicts=tx.prepare("SELECT service_available FROM market_platform_service_evidence WHERE contract_id=?1 ORDER BY started_at").unwrap()
            .query_map(params![contract],|r|r.get::<_,bool>(0)).unwrap().collect::<crate::db::Result<Vec<_>>>().unwrap();
        assert_eq!(verdicts, vec![true, false]);
        let (earned,refunded):(i64,i64)=tx.query_row("SELECT fulfilled_units,refunded_units FROM market_platform_periods WHERE contract_id=?1",params![contract],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert!(earned > 0 && refunded > 0 && (earned - refunded).abs() <= 1);
        tx.execute_batch(
            "CREATE TEMP TRIGGER hold_exit_snapshot BEFORE INSERT ON client_market_terminations
            BEGIN SELECT RAISE(ABORT,'temporarily unavailable'); END;",
        )
        .unwrap();
        fence(&tx, "physical", &l.id, start + 7200).unwrap();
        assert_eq!(
            current(&tx, "physical").unwrap().unwrap().cutoff,
            Some(start + 7200)
        );
        assert_eq!(
            crate::public_hosts::get_by_label(&tx, &l.alias)
                .unwrap()
                .unwrap()
                .lifecycle,
            crate::public_hosts::PublicHostLifecycle::Tombstoned
        );
        tx.execute_batch("DROP TRIGGER hold_exit_snapshot").unwrap();
        let mut sealed = status(3, Some(&l));
        sealed.fenced = true;
        assert!(apply_status(&tx, "physical", 3, &sealed, start + 7201).unwrap());
        tx.execute_batch("CREATE TEMP TRIGGER hold_exit_finance BEFORE UPDATE OF status ON client_market_terminations
            WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'temporarily unavailable'); END;").unwrap();
        assert!(apply_status(&tx, "physical", 4, &status(4, None), start + 7210).unwrap());
        assert!(
            tx.query_row(
                "SELECT occupied FROM online_client_supply WHERE installation_id='physical'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        tx.execute_batch("DROP TRIGGER hold_exit_finance").unwrap();
        tx.commit().unwrap();
        crate::client_market_termination::recover_cleanup_isolated(&c, &iso(start + 7220).unwrap())
            .unwrap();
        let tx = c.transaction().unwrap();
        let (result,receipt):(String,bool)=tx.query_row("SELECT t.status,EXISTS(SELECT 1 FROM client_cleanup_receipts e WHERE e.installation_id=t.installation_id AND e.host_id=t.host_id)
            FROM client_market_terminations t WHERE t.installation_id=?1",params![l.id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(result, "completed");
        assert!(receipt);
        assert!(
            !tx.query_row(
                "SELECT occupied FROM online_client_supply WHERE installation_id='physical'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap()
        );
        crate::market_wallet::reconcile_wallet_tx(&tx, "alpha").unwrap();
    }
}
