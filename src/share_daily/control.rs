//! Access on the Client: what is asked for, and what a reply does to money.
//!
//! An operation carries a purpose. When its fate is known it is handled once.
//! A refusal never waits in the per-Share queue, because every other buyer of
//! the Share stands behind it; `heal` queues a fresh operation instead.
use super::*;
use crate::share_capabilities::ShareOperation;
use crate::share_value_pricing::{TARIFF_POLICY, ValueQuota};

/// A refused resize, restore or revocation is tried again after this long.
const HEAL_MS: i64 = 10 * MINUTE_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Start a paid period that is not running yet.
    Activate,
    Expand,
    Trial,
    /// Put the current terms back after a failed expansion.
    Restore,
    /// Move to the quota of a period that is already paid for.
    Resize,
    Revoke,
}
impl Purpose {
    fn name(self) -> &'static str {
        match self {
            Self::Activate => "activate",
            Self::Expand => "expand",
            Self::Trial => "trial",
            Self::Restore => "restore",
            Self::Resize => "resize",
            Self::Revoke => "revoke",
        }
    }
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "activate" => Self::Activate,
            "expand" => Self::Expand,
            "trial" => Self::Trial,
            "restore" => Self::Restore,
            "resize" => Self::Resize,
            "revoke" => Self::Revoke,
            _ => return Err(AppError::Internal("unknown daily grant purpose".into())),
        })
    }
}

fn terms(c: &Connection, s: &Sub, daily: i64) -> Result<ShareUserPolicy> {
    let policy = policy(c)?;
    let share =
        crate::share_market::daily::share_tx(c, &s.share)?.ok_or_else(|| missing("Share"))?;
    let allowed_operations = if s.allow_web_search && search::negotiated(c, &s.installation)? {
        Some(vec![ShareOperation::WebSearch])
    } else {
        share.adopted.then(Vec::new)
    };
    if s.whole {
        // No quota at all: the provider's limits and the Share's own ceiling
        // on concurrent requests apply, and any model works.
        return Ok(ShareUserPolicy {
            token_period: ShareTokenPeriod::Lifetime,
            allowed_apps: crate::share_market::daily::daily_apps(),
            allowed_operations,
            ..ShareUserPolicy::default()
        });
    }
    let (micros, period) = if s.trial {
        (policy.trial_usd_micros, ShareTokenPeriod::Lifetime)
    } else {
        (daily * 1_000_000, ShareTokenPeriod::Day)
    };
    Ok(ShareUserPolicy {
        parallel_limit: u32::try_from(parallel(daily, policy.max_parallel, share.parallel_limit))
            .ok(),
        value_quota: Some(ValueQuota {
            limit_usd_micros: micros.to_string(),
            tariff_policy_id: crate::share_market::daily::tariff_tx(c, &s.share)?
                .unwrap_or(TARIFF_POLICY)
                .into(),
            unpriced_usage: Default::default(),
        }),
        token_period: period,
        allowed_apps: crate::share_market::daily::daily_apps(),
        allowed_operations,
        expires_at: s.trial_ends,
        daily_quota: true,
        ..ShareUserPolicy::default()
    })
}

/// `daily` is the whole quota the buyer should have afterwards.
pub(super) fn queue(
    c: &Connection,
    s: &Sub,
    purpose: Purpose,
    daily: i64,
    lot: Option<&str>,
    ts: i64,
) -> Result<String> {
    let grant = match purpose {
        Purpose::Revoke => None,
        _ => Some(terms(c, s, daily)?),
    };
    enqueue(c, s, purpose, lot, grant, ts)
}

/// Change only the operations on the last applied grant. In particular a
/// second upsert must never restart a trial or undo a concurrent expansion.
pub(super) fn refresh_search(c: &Connection, s: &Sub, ts: i64) -> Result<()> {
    if s.status != "active"
        || s.trial_ends.is_some_and(|end| end <= ts)
        || exists(
            c,
            "SELECT EXISTS(SELECT 1 FROM share_daily_operations WHERE subscription_id=?1 AND handled=0)",
            params![s.id],
        )?
    {
        return Ok(());
    }
    let raw: Option<String> = c
        .query_row(
            "SELECT policy_json FROM share_control_operations
        WHERE subscription_id=?1 AND action='upsert' AND status='applied'
        ORDER BY share_sequence DESC LIMIT 1",
            params![s.id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(()) };
    let mut grant: ShareUserPolicy =
        serde_json::from_str(&raw).map_err(|e| AppError::Internal(e.to_string()))?;
    let enabled = s.allow_web_search && search::negotiated(c, &s.installation)?;
    if grant
        .allowed_operations
        .as_ref()
        .is_some_and(|ops| ops.contains(&ShareOperation::WebSearch))
        == enabled
    {
        return Ok(());
    }
    grant.allowed_operations = Some(if enabled {
        vec![ShareOperation::WebSearch]
    } else {
        vec![]
    });
    grant.expires_at = s.trial_ends;
    if enabled && let Some(quota) = &mut grant.value_quota {
        quota.tariff_policy_id = crate::share_value_pricing::RESOURCE_TARIFF_POLICY.into();
    }
    enqueue(c, s, Purpose::Resize, None, Some(grant), ts).map(drop)
}

fn enqueue(
    c: &Connection,
    s: &Sub,
    purpose: Purpose,
    lot: Option<&str>,
    grant: Option<ShareUserPolicy>,
    ts: i64,
) -> Result<String> {
    let operation = crate::share_market::daily::enqueue_tx(
        c,
        &s.share,
        &s.id,
        &s.entitlement,
        &s.email,
        grant.as_ref(),
        &time(ts)?,
    )?;
    let duration = match purpose {
        Purpose::Trial => Some(policy(c)?.trial_hours * 3600),
        _ => None,
    };
    c.execute(
        "INSERT INTO share_daily_operations(operation_id,subscription_id,purpose,lot_id,duration_seconds,created_ms)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![operation, s.id, purpose.name(), lot, duration, ts],
    )?;
    Ok(operation)
}

/// Drops everything this subscription still has queued. True when a grant may
/// already be on the Client.
pub(super) fn withdraw(c: &Connection, s: &Sub, reason: &str, ts: i64) -> Result<bool> {
    let reached = crate::share_market::daily::withdraw_tx(c, &s.id, reason, &time(ts)?)?;
    c.execute(
        "UPDATE share_daily_operations SET handled=1 WHERE subscription_id=?1 AND handled=0
         AND operation_id IN (SELECT id FROM share_control_operations WHERE subscription_id=?1 AND status='rejected')",
        params![s.id],
    )?;
    Ok(reached)
}

/// Ends the access. The subscription is over once the Client has confirmed.
pub(super) fn revoke(c: &Connection, s: &Sub, ts: i64) -> Result<()> {
    concurrency::REVOKED.send_replace(());
    if withdraw(c, s, "access withdrawn", ts)? {
        queue(c, s, Purpose::Revoke, 0, None, ts)?;
    } else if s.status == "closing" {
        ended(c, s, ts)?;
    }
    Ok(())
}

fn ended(c: &Connection, s: &Sub, ts: i64) -> Result<()> {
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?2,revision=revision+1,updated_ms=?2
         WHERE id=?1 AND status='closing'",
        params![s.id, ts],
    )?;
    Ok(())
}

/// Called once an operation is `applied` or `rejected`, by the reply itself or
/// by the worker when the queue settled it without one.
pub(crate) fn finished_tx(c: &Connection, operation: &str, ts: i64) -> Result<()> {
    let row: Option<(String, String, Option<String>, String, Option<String>)> = c
        .query_row(
            "SELECT d.subscription_id,d.purpose,d.lot_id,o.status,o.last_error FROM share_daily_operations d
             JOIN share_control_operations o ON o.id=d.operation_id
             WHERE d.operation_id=?1 AND d.handled=0 AND o.status IN ('applied','rejected')",
            params![operation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((subscription, purpose, lot_id, status, error)) = row else {
        return Ok(());
    };
    c.execute(
        "UPDATE share_daily_operations SET handled=1 WHERE operation_id=?1",
        params![operation],
    )?;
    let s = sub(c, &subscription)?;
    let purpose = Purpose::parse(&purpose)?;
    let applied = status == "applied";
    event(
        c,
        &s.id,
        "client",
        if applied {
            "grant_applied"
        } else {
            "grant_rejected"
        },
        json!({"operationId": operation, "purpose": purpose.name(), "error": error}),
        ts,
    )?;
    match (purpose, applied) {
        (Purpose::Activate | Purpose::Expand, true) => {
            let lot = lot(c, lot_id.as_deref().unwrap_or_default())?;
            if lot.status == "pending" {
                orders::activate(c, &s, &lot, ts)
            } else {
                Ok(())
            }
        }
        (Purpose::Activate | Purpose::Expand, false) => {
            let lot = lot(c, lot_id.as_deref().unwrap_or_default())?;
            if lot.status == "pending" {
                orders::fail(c, &s, &lot, "client_refused", ts)
            } else {
                Ok(())
            }
        }
        (Purpose::Trial, true) if s.status == "pending" => orders::trial_started(c, &s, ts),
        (Purpose::Trial, false) if s.status == "pending" => {
            orders::trial_failed(c, &s, "client_refused", ts)
        }
        (Purpose::Revoke, true) => {
            alert(c, &s, purpose, None, ts, true)?;
            ended(c, &s, ts)
        }
        (Purpose::Restore | Purpose::Resize | Purpose::Revoke, false) => {
            alert(c, &s, purpose, error.as_deref(), ts, false)
        }
        (Purpose::Restore | Purpose::Resize, true) => alert(c, &s, purpose, None, ts, true),
        _ => Ok(()),
    }?;
    if applied && purpose != Purpose::Revoke && s.allow_web_search {
        refresh_search(c, &sub(c, &s.id)?, ts)?;
    }
    Ok(())
}

fn alert(
    c: &Connection,
    s: &Sub,
    purpose: Purpose,
    error: Option<&str>,
    ts: i64,
    resolved: bool,
) -> Result<()> {
    // Most operations never failed, so there is nothing to clear.
    if resolved
        && !exists(
            c,
            "SELECT EXISTS(SELECT 1 FROM share_control_operations WHERE subscription_id=?1 AND status='rejected')",
            params![s.id],
        )?
    {
        return Ok(());
    }
    crate::market_notifications::owner_signal_tx(
        c,
        "share_daily_control_failed",
        "share_daily",
        &s.id,
        json!({"shareId": s.share, "purpose": purpose.name(), "error": error}),
        &time(ts)?,
        resolved,
    )
}

/// Operations the queue closed on its own: the Share disappeared, or the edit
/// was withdrawn before the Client answered.
pub(super) fn unhandled(c: &Connection) -> Result<Vec<String>> {
    rows(
        c,
        "SELECT d.operation_id FROM share_daily_operations d JOIN share_control_operations o ON o.id=d.operation_id
         WHERE d.handled=0 AND o.status IN ('applied','rejected') ORDER BY o.share_sequence LIMIT 100",
        [],
        |r| r.get(0),
    )
}

/// Subscriptions whose last word to the Client was refused.
pub(super) fn unhealed(c: &Connection, ts: i64) -> Result<Vec<String>> {
    rows(
        c,
        "SELECT s.id FROM share_daily_subscriptions s
         JOIN share_control_operations o ON o.id=(SELECT id FROM share_control_operations
            WHERE subscription_id=s.id ORDER BY share_sequence DESC LIMIT 1)
         WHERE s.status IN ('active','renewing','closing') AND o.status='rejected'
           AND julianday(o.updated_at)<=julianday(?1)
           AND NOT EXISTS(SELECT 1 FROM share_daily_lots l WHERE l.subscription_id=s.id AND l.status='pending')
         LIMIT 50",
        params![time(ts - HEAL_MS)?],
        |r| r.get(0),
    )
}

pub(super) fn heal(c: &Connection, subscription: &str, ts: i64) -> Result<()> {
    let s = sub(c, subscription)?;
    match s.status.as_str() {
        "active" if s.trial => refresh_search(c, &s, ts),
        "active" => queue(c, &s, Purpose::Restore, s.current, None, ts).map(drop),
        "closing" | "renewing" => queue(c, &s, Purpose::Revoke, 0, None, ts).map(drop),
        _ => Ok(()),
    }
}

/// The Client is gone: nothing queued for it will ever be answered.
pub(super) fn abandon(c: &Connection, s: &Sub, reason: &str, ts: i64) -> Result<()> {
    withdraw(c, s, reason, ts)?;
    c.execute(
        "UPDATE share_control_operations SET status='rejected',last_error=?2,updated_at=?3
         WHERE subscription_id=?1 AND status IN ('pending','dispatched')",
        params![s.id, reason, time(ts)?],
    )?;
    c.execute(
        "UPDATE share_daily_operations SET handled=1 WHERE subscription_id=?1 AND handled=0",
        params![s.id],
    )?;
    ended(c, s, ts)
}
