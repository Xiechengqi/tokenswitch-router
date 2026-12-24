use super::*;
use crate::{ServerState, share_value_pricing::ValueTokens};
use billing::Outcome;
use std::time::Duration;

/// Read only a signed Client log attributed to the actual attempt, never
/// an unrelated successful request by another buyer on the same grant.
pub(super) fn receipt_tx(c: &Connection, id: &str, ts: i64) -> Result<bool> {
    let row=c.query_row("SELECT a.id,l.usage_revision,l.input_tokens,l.output_tokens,l.cache_read_tokens,l.cache_creation_tokens,
        l.cache_creation_5m_tokens,l.cache_creation_1h_tokens,l.usage_state,l.usage_estimated,l.status_code,
        CASE WHEN json_valid(l.service_terminal_json) THEN json_extract(l.service_terminal_json,'$.outcome') END,l.stream_status,l.is_streaming,coalesce(a.result='truncated',0)
        FROM token_market_orders o JOIN token_market_attempts a ON o.attempt_id=a.id AND a.order_id=o.id
        JOIN share_request_logs l ON l.request_id=a.id AND l.share_id=a.share_id
        AND l.installation_id=json_extract(a.binding,'$.installation') AND l.provider_id=json_extract(a.binding,'$.provider')
        AND l.user_email=json_extract(a.binding,'$.email') AND l.app_type=json_extract(a.binding,'$.app') AND coalesce(json_extract(a.binding,'$.api'),'responses')=o.api AND l.is_health_check=0
 AND (json_extract(a.binding,'$.api') IS NULL OR (l.request_model=a.model AND l.operation=CASE o.api WHEN 'chat' THEN 'chat_completions' WHEN 'gemini' THEN 'gemini_generate_content' ELSE o.api END))
        WHERE o.id=?1 AND o.status='awaiting_usage' AND o.deadline_ms>?2",params![id,ts],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,u64>(2)?,r.get::<_,u64>(3)?,
            r.get::<_,u64>(4)?,r.get::<_,u64>(5)?,r.get::<_,Option<u64>>(6)?,r.get::<_,Option<u64>>(7)?,
            r.get::<_,String>(8)?,r.get::<_,bool>(9)?,r.get::<_,i64>(10)?,r.get::<_,Option<String>>(11)?,
            r.get::<_,Option<String>>(12)?,r.get::<_,bool>(13)?,r.get::<_,bool>(14)?))).optional()?;
    let Some((
        a,
        rev,
        fresh_input,
        output,
        cache_read,
        total,
        five,
        hour,
        state,
        estimated,
        status,
        terminal,
        stream,
        streaming,
        truncated,
    )) = row
    else {
        return Ok(false);
    };
    if state == "pending" {
        return Ok(false);
    }
    if !(200..300).contains(&status)
        // The Client logs an output limit as an interruption. The Router saw
        // the terminal itself, so only that label is excused.
        || terminal.is_some_and(|s| s != "success" && !(truncated && s == "interrupted"))
        || state == "interrupted"
        || (streaming
            && stream.is_some()
            && !matches!(
                stream.as_deref(),
                Some("completed" | "success" | "response.completed")
            )
            && !(truncated && stream.as_deref() == Some("incomplete")))
    {
        billing::settle_tx(c, id, Outcome::Interrupted("conflicting_receipt"), ts)?;
        return Ok(true);
    }
    if estimated || state != "observed" || (streaming && stream.is_none()) {
        return Ok(false);
    }
    let (cache_write5m, cache_write1h) = (five.unwrap_or(0), hour.unwrap_or(0));
    let Some(cache_write_unknown) = total
        .checked_sub(cache_write5m)
        .and_then(|n| n.checked_sub(cache_write1h))
    else {
        return Ok(false);
    };
    let usage = ValueTokens {
        fresh_input,
        output,
        cache_read,
        cache_write5m,
        cache_write1h,
        cache_write_unknown,
    };
    c.execute(
        "UPDATE token_market_attempts SET usage_revision=?2 WHERE id=?1",
        params![a, rev],
    )?;
    complete_tx(c, id, usage, ts)?;
    Ok(true)
}

pub(super) fn complete_tx(c: &Connection, id: &str, usage: ValueTokens, ts: i64) -> Result<()> {
    match billing::settle_tx(c, id, Outcome::Complete(usage), ts) {
        Err(AppError::Coded {
            code: "market_price_unavailable",
            ..
        }) => billing::settle_tx(c, id, Outcome::Interrupted("unpriced_usage"), ts),
        result => result,
    }
}

#[derive(Clone, Copy, Debug)]
enum Task {
    Evidence,
    Expire,
    Receipt,
    Credit,
    Verify,
}

fn due(c: &Connection, kind: Task, ts: i64) -> Result<Vec<String>> {
    let sql=match kind{
        Task::Evidence=>"SELECT t.order_id FROM token_market_contracts t JOIN token_market_orders o ON o.id=t.order_id WHERE t.due_ms<=?1 AND (t.version=2 OR o.settlement_seq IS NOT NULL) AND (o.retry_ms IS NULL OR o.retry_ms<=?1) ORDER BY t.due_ms LIMIT 100",
        Task::Expire=>"SELECT id FROM token_market_orders WHERE status IN ('active','awaiting_usage')
            AND (status='active' OR NOT EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=token_market_orders.id AND version=2))
            AND deadline_ms<=?1 AND (retry_ms IS NULL OR retry_ms<=?1) ORDER BY deadline_ms LIMIT 100",
        Task::Receipt=>"SELECT o.id FROM token_market_orders o JOIN share_request_logs l ON l.request_id=o.attempt_id
            WHERE o.status='awaiting_usage' AND NOT EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=o.id AND version=2) AND o.deadline_ms>?1 AND (o.retry_ms IS NULL OR o.retry_ms<=?1)
            AND l.usage_state!='pending' AND (l.usage_state IN ('interrupted','observed') OR l.status_code NOT BETWEEN 200 AND 299
                OR (json_valid(l.service_terminal_json) AND json_extract(l.service_terminal_json,'$.outcome')!='success'))
            ORDER BY o.deadline_ms LIMIT 100",
        Task::Verify=>"SELECT order_id FROM token_market_reviews WHERE valid IS NULL AND check_seq>0 AND ?1>0 ORDER BY check_seq LIMIT 100",
        Task::Credit=>"SELECT o.id FROM token_market_orders o WHERE o.payout='pending' AND o.unlock_ms<=?1
            AND (o.retry_ms IS NULL OR o.retry_ms<=?1) ORDER BY o.unlock_ms LIMIT 50",
    };
    Ok(c.prepare(sql)?
        .query_map(params![ts], |r| r.get(0))?
        .collect::<crate::db::Result<Vec<_>>>()?)
}

fn process(c: &Connection, kind: Task, id: &str, ts: i64) -> Result<()> {
    match kind {
        Task::Evidence => evidence::settle(c, id, ts)?,
        Task::Expire => {
            billing::expire_tx(c, id, ts)?;
        }
        Task::Receipt => {
            if !receipt_tx(c, id, ts)? {
                // An unusable receipt may be revised. Do not let a group
                // of them monopolize the batch or delay hold expiration.
                c.execute(
                    "UPDATE token_market_orders SET retry_ms=min(?2,deadline_ms)
                    WHERE id=?1 AND status='awaiting_usage'",
                    params![id, ts + 10000],
                )?;
            }
        }
        Task::Verify => review::check(c, id, ts)?,
        Task::Credit => {
            // An Owner may have disputed or refunded it after the scan.
            if c.query_row(
                "SELECT payout='pending' FROM token_market_orders WHERE id=?1",
                params![id],
                |r| r.get::<_, bool>(0),
            )? {
                let ready:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_orders o JOIN users u ON u.id=o.seller
                  JOIN market_provider_profiles p ON p.user_id=u.id WHERE o.id=?1 AND u.status='active' AND u.email_verified_at IS NOT NULL
                  AND p.claim_state='claimed' AND p.status!='identity_conflict')",params![id],|r|r.get(0))?;
                if ready {
                    billing::payout_tx(c, id, "router", "credited", "matured", ts)?;
                } else {
                    review::blocked(c, id, "identity", ts)?;
                    c.execute(
                        "UPDATE token_market_orders SET retry_ms=?2 WHERE id=?1",
                        params![id, ts + 60_000],
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn defer(c: &Connection, kind: Task, id: &str, ts: i64) -> Result<()> {
    let retry = match kind {
        Task::Evidence => {
            // A corrupt input must be visible and must not keep winning
            // the first page of work. Never discard a timely measurement.
            review::blocked(c, id, "verification", ts)?;
            ts + 10000
        }
        Task::Receipt => ts + 10000,
        Task::Expire => ts + 30000,
        Task::Verify => {
            c.execute(
                "UPDATE token_market_reviews SET valid=0,checked_ms=?2 WHERE order_id=?1",
                params![id, ts],
            )?;
            crate::market_reconcile::case_tx(
                c,
                "token_order_mismatch",
                "token_order",
                id,
                &time(ts)?,
            )?;
            return Ok(());
        }
        Task::Credit => {
            review::blocked(c, id, "finance", ts)?;
            ts + 300_000
        }
    };
    c.execute("UPDATE token_market_orders SET retry_ms=CASE WHEN deadline_ms>?2 AND settlement_seq IS NULL
        THEN min(?3,deadline_ms) ELSE ?3 END WHERE id=?1",params![id,ts,retry])?;
    // An in-flight order has no settlement to verify. Do not turn a
    // temporary queue failure into a finance hold for both accounts.
    let settled: bool = c.query_row(
        "SELECT settlement_seq IS NOT NULL FROM token_market_orders WHERE id=?1",
        params![id],
        |r| r.get(0),
    )?;
    if settled && !verified_tx(c, id).unwrap_or(false) {
        crate::market_reconcile::case_tx(c, "token_order_mismatch", "token_order", id, &time(ts)?)?;
    }
    Ok(())
}

async fn tick(state: &ServerState) -> Result<()> {
    for kind in [
        Task::Evidence,
        Task::Receipt,
        Task::Expire,
        Task::Credit,
        Task::Verify,
    ] {
        let start = std::time::Instant::now();
        loop {
            // Keep the global connection available for inference between orders.
            let ids = due(&*state.store.conn.lock().await, kind, now())?;
            if ids.is_empty() {
                break;
            }
            for id in ids {
                let c = state.store.conn.lock().await;
                if let Err(e) = atomic(&c, |c| process(c, kind, &id, now())) {
                    tracing::error!(order=%id,?kind,error=%e,"token order maintenance deferred");
                    if let Err(e) = atomic(&c, |c| defer(c, kind, &id, now())) {
                        tracing::error!(order=%id,error=%e,"token order retry scheduling failed")
                    }
                }
            }
            if start.elapsed() > Duration::from_millis(300) {
                break;
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

async fn maintain(state: &ServerState) -> Result<()> {
    // Slow tunnel snapshots must not delay payouts, order timeouts or
    // reminders. No connection guard is held while awaiting a snapshot.
    {
        let c = state.store.conn.lock().await;
        atomic(&c, |c| review::reminders(c, now()))?;
        let ts = now();
        c.execute(
            "DELETE FROM token_market_stopped_intents WHERE created_ms<?1",
            params![ts - 7 * 86400000],
        )?;
        c.execute(
            "DELETE FROM token_market_refusals WHERE minute<?1",
            params![ts / 60000 - 1440],
        )?;
        c.execute(
            "DELETE FROM token_market_capacity WHERE observed_ms<?1",
            params![ts - 60000],
        )?;
        c.execute("DELETE FROM token_market_circuits WHERE failures=0 AND until_ms>0 AND until_ms<=?1 AND generation=0 AND probe IS NULL AND suspects=0",params![ts])?;
        c.execute(
            "DELETE FROM token_market_sessions WHERE expires_ms<=?1",
            params![ts],
        )?;
        c.execute(
            "DELETE FROM token_market_availability WHERE minute<?1",
            params![ts / 60000 - 43200],
        )?;
    }
    let network = supply::Snapshot::new(state).await;
    let ts = now();
    let (shares, products) = {
        let c = state.store.conn.lock().await;
        if !network.open(&c, &state.store)? {
            return Ok(());
        }
        (
            crate::store::matching_shares(&c, None, Some(&state.store.market_email))?,
            supply::products(&c)?,
        )
    };
    for (supplier, p) in products
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.endpoints())
    {
        let c = state.store.conn.lock().await;
        let s = supply::evaluate(
            &c,
            &state.store,
            &network,
            &shares,
            &p,
            ts,
            supply::View::Catalog,
        )?;
        c.execute(
            "INSERT OR IGNORE INTO token_market_availability VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                ts / 60000,
                p.model,
                supplier,
                s.pools as i64,
                s.busy as i64,
                p.api.id()
            ],
        )?;
    }
    Ok(())
}
pub(crate) fn start(state: ServerState) {
    estimates::start(state.store.clone());
    let controls = state.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = authority::cleanup(&controls).await {
                tracing::warn!(error=%e,"market stop sync deferred")
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let metrics = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(e) = maintain(&metrics).await {
                tracing::error!(error=%e,"token market sampling or review reminder failed");
            }
        }
    });
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(500));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(e) = tick(&state).await {
                tracing::error!(error=%e,"token market reconciliation failed");
            }
        }
    });
}

#[cfg(test)]
pub(super) fn mature_one_batch(c: &Connection, ts: i64) -> Result<usize> {
    let ids = due(c, Task::Credit, ts)?;
    for id in &ids {
        atomic(c, |c| process(c, Task::Credit, id, ts))?;
    }
    Ok(ids.len())
}
