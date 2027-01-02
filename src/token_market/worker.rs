use super::*;
use crate::{ServerState, share_value_pricing::ValueTokens};
use billing::Outcome;
use std::time::Duration;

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
    Credit,
    Verify,
}

fn due(c: &Connection, kind: Task, ts: i64) -> Result<Vec<String>> {
    let sql=match kind{
        Task::Evidence=>"SELECT t.order_id FROM token_market_contracts t JOIN token_market_orders o ON o.id=t.order_id WHERE t.due_ms<=?1 AND t.version=2 AND (o.retry_ms IS NULL OR o.retry_ms<=?1) ORDER BY t.due_ms LIMIT 100",
        Task::Expire=>"SELECT id FROM token_market_orders WHERE status IN ('active','awaiting_usage')
            AND (status='active' OR NOT EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=token_market_orders.id AND version=2))
            AND deadline_ms<=?1 AND (retry_ms IS NULL OR retry_ms<=?1) ORDER BY deadline_ms LIMIT 100",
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
    for kind in [Task::Evidence, Task::Expire, Task::Credit, Task::Verify] {
        let start = std::time::Instant::now();
        loop {
            // Keep the global connection available for inference between orders.
            let ids = due(&*state.store.conn.lock().await, kind, now())?;
            if ids.is_empty() {
                break;
            }
            for id in ids {
                let c = state.store.conn.lock().await;
                crate::db::blocking(|| {
                    if let Err(e) = atomic(&c, |c| process(c, kind, &id, now())) {
                        tracing::error!(order=%id,?kind,error=%e,"token order maintenance deferred");
                        if let Err(e) = atomic(&c, |c| defer(c, kind, &id, now())) {
                            tracing::error!(order=%id,error=%e,"token order retry scheduling failed")
                        }
                    }
                });
            }
            if start.elapsed() > Duration::from_millis(300) {
                break;
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

/// Accounts the Client saw refused, on whoever's request.
pub(super) fn health_signals(
    s: &crate::models::ShareDescriptor,
) -> Vec<crate::metrics::market_accounts::Signal> {
    let mut seen = std::collections::BTreeSet::new();
    routes::Api::ALL
        .iter()
        .filter_map(|api| api.provider(s))
        .filter(|v| !s.capacity_pool_id.is_empty() && seen.insert(v.id.as_str()))
        .filter_map(|v| {
            let health = v.health.as_ref()?;
            if !crate::share_market::provider_auth_failed(Some(health)) {
                return None;
            }
            let http = health.last_status_code;
            Some(crate::metrics::market_accounts::Signal {
                // Without a time it cannot be told from the previous report.
                at_ms: i64::try_from(health.last_request_at_ms?).ok()?,
                pool: s.capacity_pool_id.clone(),
                share: s.share_id.clone(),
                supplier: v.provider_type.clone(),
                kind: if http == Some(403) {
                    "denied"
                } else {
                    "login_lost"
                },
                source: "health",
                http: http.map(i64::from),
                ..Default::default()
            })
        })
        .collect()
}

async fn spend_notices(
    state: &ServerState,
    cursor: &mut Option<i64>,
    pending: &mut spend::Pending,
) -> Result<()> {
    spend::collect_rejections(pending, state.store.token_market_rejections.drain());
    let network = if spend::needs_prices(pending) {
        Some(supply::Snapshot::new(state).await)
    } else {
        None
    };
    let mut remaining = pending.clone();
    let c = state.store.conn.lock().await;
    let next = atomic(&c, |c| {
        let ts = now();
        let start = match cursor {
            Some(start) => *start,
            None => spend::initial_cursor_tx(c, ts)?,
        };
        spend::scan_tx(c, start, &mut remaining, ts, |models| {
            supply::price_book(
                c,
                &state.store,
                network.as_ref().ok_or_else(inactive)?,
                ts,
                |m| models.contains(m),
            )
        })
    })?;
    *pending = remaining;
    *cursor = Some(next);
    Ok(())
}

async fn maintain(state: &ServerState, ends: &mut Option<i64>) -> Result<()> {
    let claims = Token.due(&*state.store.conn.lock().await, now())?;
    for id in claims {
        let c = state.store.conn.lock().await;
        if let Err(error) = atomic(&c, |c| Token.tick(c, &id, now())) {
            tracing::error!(order=%id,%error,"Token claim deferred");
        }
    }
    // Slow tunnel snapshots must not delay payouts, order timeouts or
    // reminders. No connection guard is held while awaiting a snapshot.
    {
        let c = state.store.conn.lock().await;
        crate::db::blocking(|| {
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
                params![ts / 60000 - 2880],
            )?;
            Ok::<_, AppError>(())
        })?;
    }
    let network = supply::Snapshot::new(state).await;
    let ts = now();
    let mut skip_notices = std::collections::HashSet::new();
    let snapshot = {
        let c = state.store.conn.lock().await;
        crate::db::blocking(|| {
            if !network.open(&c, &state.store)? {
                return Ok(None);
            }
            listing_notices::ended_tx(&c, &state.store.market_email, ts, ends)?;
            Ok::<_, AppError>(Some((
                crate::store::sampled_shares(
                    &c,
                    &state.store.market_email,
                    None,
                    &mut skip_notices,
                )?,
                supply::products(&c)?,
            )))
        })?
    };
    let Some((mut shares, products)) = snapshot else {
        state
            .store
            .token_market_readiness
            .replace(ts, Default::default());
        return Ok(());
    };
    for signal in shares.iter().flat_map(|(_, s)| health_signals(s)) {
        state.metrics.record_account(signal);
    }
    let mut samples = listing_notices::Samples::default();
    for (supplier, p) in products
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.endpoints())
    {
        let c = state.store.conn.lock().await;
        let sample = crate::db::blocking(|| {
            let s = supply::evaluate(
                &c,
                &state.store,
                &network,
                &shares,
                &p,
                ts,
                supply::View::Sample,
            )?;
            // Nobody sells this offer. An empty sample would say nothing more.
            if s.authorized == 0 {
                return Ok(None);
            }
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
            Ok::<_, AppError>(Some(s.samples))
        })?;
        drop(c);
        if let Some(sample) = sample {
            samples.merge(sample);
        }
    }
    state
        .store
        .token_market_readiness
        .replace(ts, samples.take_ready());
    shares.retain(|(_, s)| !skip_notices.contains(&s.share_id));
    samples
        .observe(state, network, &shares, &products, ts)
        .await
}

#[cfg(test)]
#[tokio::test]
async fn failed_sampling_preserves_the_last_set_and_a_pause_clears_it() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("token-sampling"), Default::default());
    let readiness = &state.store.token_market_readiness;
    readiness.sample(now(), vec![("previous".into(), "ready")]);
    // Valid JSON, but the coefficient cannot be decoded during sampling.
    state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            r#"
        UPDATE token_market_settings SET enabled=1;
        UPDATE market_finance_control SET new_orders_paused=0;
        INSERT INTO token_market_products(model,price_key,enabled,sources_json,revision)
        VALUES('bad-sample','bad-sample',1,'{"codex_oauth":"bad"}',1);"#,
        )
        .unwrap();
    let mut ends = None;
    assert!(maintain(&state, &mut ends).await.is_err());
    assert!(readiness.snapshot(now()).unwrap().contains("previous"));
    state
        .store
        .conn
        .lock()
        .await
        .execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    assert!(maintain(&state, &mut ends).await.is_err());
    assert!(readiness.snapshot(now()).unwrap().contains("previous"));
    state
        .store
        .conn
        .lock()
        .await
        .execute("UPDATE token_market_settings SET enabled=0", [])
        .unwrap();
    maintain(&state, &mut ends).await.unwrap();
    assert!(readiness.snapshot(now()).unwrap().is_empty());
}

/// The streams of the previous process are gone. Give their buyers the hold
/// back and free the seller's slots now, not at each order's own deadline.
async fn recover(state: &ServerState, before: i64) -> Result<()> {
    let c = state.store.conn.lock().await;
    crate::db::blocking(|| release(&c, before))
}
pub(super) fn release(c: &Connection, before: i64) -> Result<()> {
    let ids = c
        .prepare("SELECT id FROM token_market_orders WHERE status='active' AND started_ms<?1")?
        .query_map(params![before], |r| r.get(0))?
        .collect::<crate::db::Result<Vec<String>>>()?;
    for id in ids {
        if let Err(e) = atomic(c, |c| {
            billing::settle_tx(c, &id, Outcome::Interrupted("router_restarted"), now())
        }) {
            tracing::error!(order=%id,error=%e,"interrupted order was not released");
        }
    }
    Ok(())
}

pub(crate) fn start(state: ServerState) {
    let booted = now();
    let health = state.metrics.run_health.clone();
    estimates::start(state.store.clone(), &health);
    let comparisons = state.store.clone();
    health.spawn_loop("Token usage comparison", async move {
        loop {
            let prices = comparisons.pricing_catalog();
            if let Err(e) = usage_check::refresh(&comparisons.conn, &prices, now()).await {
                tracing::warn!(error=%e,"usage comparison refresh failed");
            }
            // It reads seven days of requests, a page at a time.
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
    speed::start(state.store.clone(), &health);
    let controls = state.clone();
    health.spawn_loop("Token stop sync", async move {
        loop {
            if let Err(e) = authority::cleanup(&controls).await {
                tracing::warn!(error=%e,"market stop sync deferred")
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let metrics = state.clone();
    health.spawn_loop("Token Market maintenance", async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut spend_cursor = None;
        let mut pending = spend::Pending::default();
        let mut price_watch = None;
        let mut listing_ends = None;
        loop {
            interval.tick().await;
            {
                let c = metrics.store.conn.lock().await;
                crate::db::blocking(|| {
                    let market = metrics.store.market_email.as_str();
                    if let Err(e) = atomic(&c, |c| admission::expiry::scan_tx(c, market, now())) {
                        tracing::warn!(error=%e,"source verification reminder scan failed");
                    }
                    match atomic(&c, |c| {
                        offer_changes::scan_tx(
                            c,
                            market,
                            booted,
                            now(),
                            &metrics.store.pricing_catalog(),
                            price_watch.as_ref(),
                            || crate::store::observed_shares(c, Some(market), None),
                        )
                    }) {
                        Ok(watch) => price_watch = Some(watch),
                        Err(e) => tracing::warn!(error=%e,"market price notice scan failed"),
                    }
                });
            }
            if let Err(e) = spend_notices(&metrics, &mut spend_cursor, &mut pending).await {
                tracing::warn!(error=%e,"token spending notice scan failed");
            }
            if let Err(e) = metrics.metrics.prune_routes(now()).await {
                tracing::warn!(error=%e,"market route history was not pruned");
            }
            if let Err(e) = metrics.metrics.review_buyers(now()).await {
                tracing::warn!(error=%e,"market account evidence was not reviewed");
            }
            if let Err(e) = maintain(&metrics, &mut listing_ends).await {
                tracing::error!(error=%e,"token market sampling or review reminder failed");
            }
        }
    });
    let routes = state.metrics.clone();
    health.spawn_loop("Token route writer", async move {
        let mut interval = tokio::time::interval(Duration::from_millis(500));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            routes.flush_routes().await;
        }
    });
    health.spawn_loop("Token settlement", async move {
        if let Err(e) = recover(&state, booted).await {
            tracing::error!(error=%e,"token market recovery failed");
        }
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
    run_batch(c, Task::Credit, ts)
}

#[cfg(test)]
pub(super) fn settle_and_verify(c: &Connection, ts: i64) -> Result<(usize, usize)> {
    Ok((
        run_batch(c, Task::Evidence, ts)?,
        run_batch(c, Task::Verify, ts)?,
    ))
}

#[cfg(test)]
fn run_batch(c: &Connection, kind: Task, ts: i64) -> Result<usize> {
    let ids = due(c, kind, ts)?;
    for id in &ids {
        atomic(c, |c| process(c, kind, id, ts))?;
    }
    Ok(ids.len())
}

#[cfg(test)]
#[tokio::test]
async fn unreadable_inventory_is_not_a_stop_or_an_end_of_sale() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use crate::store::tests::{insert_installation, insert_share};
    let mut state = proxy_test_state(&proxy_test_config("sample-watch"), Default::default());
    state.store.market_email = std::sync::Arc::new("market@example.com".into());
    let store = &state.store;
    insert_installation(store, "sample").await;
    insert_share(store, "sample", "sample-watch", "sample-watch", "active").await;
    let market = store.market_email.as_str();
    {
        let c = store.conn.lock().await;
        c.execute_batch("UPDATE token_market_settings SET enabled=1; UPDATE market_finance_control SET new_orders_paused=0;").unwrap();
        let grants =
            json!({(market):{"email":market,"role":"token_market","effectiveOperations":[]}});
        c.execute("UPDATE shares SET user_grants_json=?1,share_access_policy_version=16,app_providers_json='{' WHERE share_id='sample-watch'",params![grants.to_string()]).unwrap();
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
            VALUES('sample','sample-watch','sample','owner@example.com','sample',?1,'sample-watch','[]',?2,?2)",params![market,now()]).unwrap();
        assert!(
            crate::store::observed_shares(&c, Some(market), None)
                .unwrap()
                .is_empty()
        );
    }
    maintain(&state, &mut None).await.unwrap();
    {
        let c = store.conn.lock().await;
        let mut r = crate::account_credits::sample(now());
        r.provider_type = Some("claude".into());
        c.execute("UPDATE shares SET app_providers_json='{}',app_runtimes_json=?1 WHERE share_id='sample-watch'",
            params![json!({"codex":r}).to_string()]).unwrap();
        assert_eq!(
            crate::store::matching_shares(&c, None, Some(market))
                .unwrap()
                .len(),
            1
        );
    }
    maintain(&state, &mut None).await.unwrap();
    let c = store.conn.lock().await;
    assert!(
        c.query_row(
            "SELECT retired_ms IS NULL FROM token_market_listings WHERE operation='sample'",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    for sql in [
        "SELECT count(*) FROM token_market_audit WHERE action='listing_state'",
        "SELECT count(*) FROM token_market_stops",
        "SELECT count(*) FROM market_notification_outbox",
    ] {
        assert_eq!(c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}
