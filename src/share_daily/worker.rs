//! Everything that happens because time passes. Each item runs in its own
//! transaction, so one broken subscription never holds up the others.
use super::*;
use crate::ServerState;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Pool,
    Unhandled,
    Begin,
    WaitStart,
    TimeOut,
    RetryExpired,
    Trial,
    Heal,
    Content,
    Price,
    Short,
    Turn,
    Resume,
    Outage,
    Exit,
    Settle,
    Refund,
    Claim,
}
const JOBS: [Job; 18] = [
    Job::Pool,
    Job::Unhandled,
    Job::Begin,
    Job::WaitStart,
    Job::TimeOut,
    Job::RetryExpired,
    Job::Trial,
    Job::Heal,
    Job::Content,
    Job::Price,
    Job::Short,
    Job::Turn,
    Job::Resume,
    Job::Outage,
    Job::Exit,
    Job::Settle,
    Job::Refund,
    Job::Claim,
];

fn ids(c: &Connection, sql: &str, at: i64) -> Result<Vec<String>> {
    rows(c, sql, params![at], |r| r.get(0))
}

fn due(c: &Connection, job: Job, ts: i64) -> Result<Vec<String>> {
    match job {
        Job::Pool => pools::due(c, ts),
        Job::Unhandled => control::unhandled(c),
        Job::RetryExpired => control::expired_retries(c, ts),
        Job::Begin => ids(
            c,
            "SELECT s.id FROM share_daily_lots l INDEXED BY idx_share_daily_lot_work
             CROSS JOIN share_daily_subscriptions s ON s.id=l.subscription_id
             WHERE l.status='scheduled' AND l.first_day<=?1 AND l.kind='base' AND l.period_seq=1
               AND s.kind='paid' AND s.status='pending' AND NOT EXISTS (
                 SELECT 1 FROM share_daily_outages o WHERE o.share_id=s.share_id AND o.ended_ms IS NULL)
             LIMIT 200",
            day_of(ts),
        ),
        Job::WaitStart => starts::due(c, ts),
        Job::TimeOut => ids(
            c,
            "SELECT id FROM share_daily_lots WHERE status='pending' AND deadline_ms<=?1 LIMIT 200",
            ts,
        ),
        Job::Trial => ids(
            c,
            "SELECT id FROM share_daily_subscriptions WHERE kind='trial' AND status IN ('pending','active') AND ?1>0",
            ts,
        ),
        Job::Heal => control::unhealed(c, ts),
        Job::Content => ids(
            c,
            "SELECT DISTINCT share_id FROM share_daily_subscriptions
             WHERE kind='paid' AND status='active' AND period_first_day+period_days>?1",
            day_of(ts),
        ),
        Job::Price => ids(
            c,
            "SELECT s.id FROM share_daily_subscriptions s JOIN share_daily_offers o ON o.id=s.offer_id
             WHERE s.kind='paid' AND s.status='active' AND s.period_first_day+s.period_days<=?1
             AND s.seller_declined=0 AND o.status!='closed' AND coalesce(s.next_daily_usd,s.current_daily_usd)>0
             AND (s.renewal_rate_milli IS NULL OR (s.next_period_days=7 AND o.allow_seven_days=0
               AND NOT EXISTS (SELECT 1 FROM market_notification_outbox m WHERE m.recipient_user_id=s.buyer_user_id
                 AND m.event_kind='share_daily_renewal' AND m.object_id=s.id
                 AND m.payload_json->>'periodSeq'=s.period_seq AND m.payload_json->>'termChanged'=1)))
             LIMIT 500",
            day_of(ts + renewal::LOCK_MS),
        ),
        Job::Short => renewal_plan::short_buyers(c, ts),
        Job::Turn => ids(
            c,
            "SELECT id FROM share_daily_subscriptions WHERE kind='paid' AND status='active' AND period_first_day+period_days<=?1
             ORDER BY period_first_day+period_days,id LIMIT 500",
            day_of(ts),
        ),
        Job::Resume => ids(
            c,
            "SELECT id FROM share_daily_subscriptions WHERE status='renewing' AND ?1>0 ORDER BY period_first_day+period_days,id LIMIT 500",
            ts,
        ),
        Job::Outage => outage_notices::due(c, ts, None),
        // Only Shares with recent trouble, a notice to take back, or a renter
        // who may leave for other reasons as well.
        Job::Exit => ids(
            c,
            "SELECT id FROM share_daily_subscriptions s WHERE kind='paid' AND status='active'
             AND (exit_notice_ms IS NOT NULL OR whole=1 OR EXISTS(SELECT 1 FROM share_daily_outages o WHERE o.share_id=s.share_id
                AND (o.ended_ms IS NULL OR o.ended_ms>?1))) LIMIT 500",
            ts - WEEK_MS,
        ),
        Job::Settle => {
            refund_notices::start(c, ts)?;
            settle::due(c, ts)
        }
        Job::Claim => Share.due(c,ts),
        Job::Refund => refund_notices::due(c, ts),
    }
}

fn run(c: &Connection, job: Job, id: &str, ts: i64) -> Result<()> {
    match job {
        Job::Pool => pools::expire(c, id, ts),
        Job::Unhandled => control::finished_tx(c, id, ts),
        Job::Begin => starts::begin(c, id, ts),
        Job::WaitStart => starts::wait(c, id, ts),
        Job::TimeOut => {
            let lot = lot(c, id)?;
            if lot.status != "pending" || lot.deadline.is_none_or(|deadline| deadline > ts) {
                return Ok(());
            }
            let reason = control::timeout_reason(c, &lot)?;
            orders::fail(c, &sub(c, &lot.sub)?, &lot, reason, ts)
        }
        Job::RetryExpired => crate::share_market::daily::expire_retry_tx(c, id, &time(ts)?),
        Job::Trial => renewal::trial(c, id, ts),
        Job::Heal => control::heal(c, id, ts),
        Job::Content => content_notices::scan(c, id, ts),
        Job::Price => renewal::lock_price(c, id, ts),
        Job::Short => renewal_plan::remind(c, id, ts),
        Job::Turn => renewal::turn(c, id, ts),
        Job::Resume => renewal::resume(c, id, ts),
        Job::Outage => outage_notices::sweep(c, id, ts),
        Job::Exit => outage::notice(c, id, ts),
        Job::Settle => settle::lot_days(c, id, ts),
        Job::Claim => Share.tick(c, id, ts),
        Job::Refund => refund_notices::send(c, id, ts),
    }
}

/// A failed day is reported to the ledger audit when the ledger disagrees,
/// and is otherwise simply tried again on the next pass.
fn report(c: &Connection, job: Job, id: &str, error: &AppError, ts: i64) {
    tracing::error!(id, ?job, %error, "daily quota maintenance deferred");
    if job == Job::Settle && crate::market_reconcile::is_finance_hold(error) {
        let at = time(ts).unwrap_or_default();
        let _ =
            crate::market_reconcile::case_tx(c, "share_daily_mismatch", "share_daily_lot", id, &at);
    }
}

/// One whole pass at `ts`, on one connection.
#[cfg(test)]
fn sweep(c: &Connection, ts: i64) -> Result<()> {
    for share in outage::refresh(c)? {
        if let Err(error) = atomic(c, |c| outage::evaluate(c, &share, ts)) {
            tracing::error!(share, %error, "daily Share availability deferred");
        }
    }
    for job in JOBS {
        for id in due(c, job, ts)? {
            if let Err(error) = atomic(c, |c| run(c, job, &id, ts)) {
                report(c, job, &id, &error, ts);
            }
        }
    }
    let mut after = String::new();
    while let Some(key) = control::reconcile::page(c, ts, &after)? {
        after = key;
    }
    listing_notices::scan(c, ts)?;
    ending::scan(c, ts)?;
    pay(c, ts)
}

fn pay(c: &Connection, ts: i64) -> Result<()> {
    for (lot, day) in settle::unlocked(c, ts)? {
        if let Err(error) = atomic(c, |c| settle::pay(c, &lot, day, ts)) {
            report(c, Job::Settle, &lot, &error, ts);
            c.execute(
                "UPDATE share_daily_settlements SET retry_ms=?3 WHERE lot_id=?1 AND day=?2 AND payout IN ('pending','none','credited')",
                params![lot, day, ts + 5 * MINUTE_MS],
            )?;
        }
    }
    Ok(())
}

/// The same pass, giving other requests the connection between items.
async fn tick(
    state: &ServerState,
    next_listing_scan: &mut i64,
    next_service_flush: &mut i64,
    starts: &mut restart::Tracker,
) -> Result<()> {
    let ts = now();
    let shares = {
        let c = state.store.conn.lock().await;
        if let Err(error) = maintenance::advance(&c, ts) {
            tracing::error!(%error, "Client maintenance refresh deferred");
        }
        if let Err(error) = maintenance::refresh(&c, ts) {
            tracing::error!(%error, "Client maintenance routing deferred");
        }
        concurrency::flush(&c, ts);
        if ts >= *next_service_flush {
            service_counts::flush(&c, ts);
            *next_service_flush = (ts / MINUTE_MS + 1) * MINUTE_MS;
        }
        // Do not advance any watch until the pre-start snapshot is durable.
        starts.before_evaluation(&c, ts)?;
        if !exists(
            &c,
            "SELECT EXISTS(SELECT 1 FROM share_daily_offers) OR EXISTS(SELECT 1 FROM share_daily_pools)",
            [],
        )? {
            return starts.after_evaluation(&c, ts);
        }
        outage::refresh(&c)?
    };
    for share in shares {
        let c = state.store.conn.lock().await;
        if let Err(error) = atomic(&c, |c| outage::evaluate(c, &share, ts)) {
            tracing::error!(share, %error, "daily Share availability deferred");
        }
    }
    if let Err(error) = starts.after_evaluation(&*state.store.conn.lock().await, ts) {
        tracing::error!(%error, "Router start check deferred");
    }
    for job in JOBS {
        let work = due(&*state.store.conn.lock().await, job, ts)?;
        for id in work {
            let c = state.store.conn.lock().await;
            if let Err(error) = atomic(&c, |c| run(c, job, &id, ts)) {
                report(&c, job, &id, &error, ts);
            }
        }
        tokio::task::yield_now().await;
    }
    let mut after = String::new();
    loop {
        let next = control::reconcile::page(&*state.store.conn.lock().await, ts, &after);
        match next {
            Ok(Some(key)) => after = key,
            Ok(None) => break,
            Err(error) => {
                tracing::error!(%error, "daily grant reconciliation deferred");
                break;
            }
        }
        tokio::task::yield_now().await;
    }
    if ts >= *next_listing_scan {
        *next_listing_scan = ts + HOUR_MS;
        let c = state.store.conn.lock().await;
        if let Err(error) = listing_notices::scan(&c, ts) {
            tracing::error!(%error, "idle listing notifications deferred");
        }
        if let Err(error) = ending::scan(&c, ts) {
            tracing::error!(%error, "ending account notifications deferred");
        }
    }
    loop {
        let c = state.store.conn.lock().await;
        if settle::unlocked(&c, ts)?.is_empty() {
            return Ok(());
        }
        pay(&c, ts)?;
        drop(c);
        tokio::task::yield_now().await;
    }
}

pub(crate) fn start(state: ServerState, started_ms: i64) {
    let health = state.metrics.run_health.clone();
    guidance::start(state.store.clone(), &health);
    health.spawn_loop("Daily quota maintenance", async move {
        let started = tokio::time::Instant::now();
        let mut next_expiry_scan = 0;
        let mut next_listing_scan = 0;
        let mut next_service_flush = 0;
        let mut starts = restart::Tracker::new(started_ms);
        starts.recovery = Some(state.recovery.clone());
        let mut interval = tokio::time::interval(Duration::from_secs(20));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(error) = tick(
                &state,
                &mut next_listing_scan,
                &mut next_service_flush,
                &mut starts,
            )
            .await
            {
                tracing::error!(%error, "daily quota maintenance failed");
            }
            // A Token-only seller has no daily offers or pools, so tick can
            // return early. Give reconnects their full grace before scanning.
            let ts = now();
            if ts >= next_expiry_scan && listing_expiring::ready(&state.config, started.elapsed()) {
                next_expiry_scan = ts + HOUR_MS;
                if let Err(error) = listing_expiring::run(&state, ts).await {
                    tracing::error!(%error, "offline listing reminders deferred");
                }
            }
        }
    });
}

#[cfg(test)]
pub(super) fn sweep_for_test(c: &Connection, ts: i64) {
    sweep(c, ts).unwrap()
}
