//! How much of a day's quota was used, as signed by the Share's Client.
//!
//! The Client reports a running figure while the day lasts and one final
//! statement once every request of the day is accounted for.
pub(crate) use super::limits::{Account, AccountCheck, AccountReason, unbought_limit_tx};
use super::*;
use serde::Deserialize;

const DAY_WINDOW: &str = "Day:";

// The explicit live predicate lets SQLite seek the partial buyer index.
const ROUTING_DAILY: &str = "s.buyer_user_id=?1 AND s.status!='ended' AND s.status='active'
    AND s.kind='paid' AND s.whole=0 AND s.current_daily_usd>0
    AND s.period_first_day<=?2 AND ?2<s.period_first_day+s.period_days";

/// Only the subscription and its limit can invalidate a refusal. Never use
/// the reported consumption to decide where to send a request.
pub(crate) fn routing_limits(
    c: &Connection,
    buyer: &str,
    ts: i64,
    share: Option<&str>,
) -> Result<std::collections::HashMap<String, (String, i64)>> {
    Ok(rows(
        c,
        &format!(
            "SELECT s.share_id,s.id,s.current_daily_usd
        FROM share_daily_subscriptions s INDEXED BY uq_share_daily_live
        WHERE {ROUTING_DAILY} AND (?3 IS NULL OR s.share_id=?3)"
        ),
        params![buyer, day_of(ts), share],
        |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))),
    )?
    .into_iter()
    .collect())
}

/// The viewer's daily meters, including subscriptions with no report yet.
pub(crate) fn routing_quotas(
    c: &Connection,
    buyer: &str,
    ts: i64,
) -> Result<std::collections::HashMap<String, crate::models::ModelRouteQuota>> {
    let day = day_of(ts);
    Ok(rows(
        c,
        &format!(
            "SELECT s.share_id,s.id,s.current_daily_usd,COALESCE(u.used_picos,'0')
        FROM share_daily_subscriptions s INDEXED BY uq_share_daily_live
        LEFT JOIN share_daily_usage u ON u.subscription_id=s.id AND u.day=?2
        WHERE {ROUTING_DAILY}"
        ),
        params![buyer, day],
        |r| {
            let limit_usd = r.get(2)?;
            let used_picos: String = r.get(3)?;
            Ok((
                r.get(0)?,
                crate::models::ModelRouteQuota {
                    subscription_id: r.get(1)?,
                    limit_usd,
                    exhausted: used_picos.parse::<i128>().unwrap_or(0) >= quota_picos(limit_usd),
                    used_picos,
                    resets_at_ms: (day + 1) * DAY_MS,
                },
            ))
        },
    )?
    .into_iter()
    .collect())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Quota,
    Outage,
    Account,
}

#[derive(Default)]
pub(crate) struct Continuation {
    pub subscribed: bool,
    pub grant: Option<Overflow>,
    pub account: Option<Account>,
}

/// Authenticated Share access can only authorize this Key, on this UTC day
/// and at this quota. A Client refusal can precede the next snapshot.
#[derive(Clone)]
pub(crate) struct Overflow {
    pub buyer: String,
    pub email: String,
    pub key: String,
    pub reason: Reason,
    pub exhausted: bool,
    pub reset_ms: i64,
    sub: String,
    share: String,
    quota: i64,
}

impl Overflow {
    pub(crate) fn verify(&self, c: &Connection, ts: i64) -> Result<()> {
        let s = sub(c, &self.sub)?;
        if ts < self.reset_ms - DAY_MS
            || ts >= self.reset_ms
            || !s.can_continue(ts)
            || s.share != self.share
            || match self.reason {
                // A signed Client refusal may precede the usage snapshot.
                Reason::Quota => s.current != self.quota,
                Reason::Outage => !s.overflow_outage,
                // Recovery after admission must not invalidate the purchase.
                Reason::Account => !s.overflow_account,
            }
            || s.buyer != self.buyer
            || s.email != self.email
            || s.overflow_key.as_ref() != Some(&self.key)
            || !crate::token_market::overflow::live(
                c,
                &self.buyer,
                &self.sub,
                &self.key,
                &self.email,
            )?
        {
            return Err(AppError::Unauthorized("Share continuation expired".into()));
        }
        Ok(())
    }
}

pub(crate) fn overflow_tx(
    c: &Connection,
    share: &str,
    buyer: &str,
    email: &str,
    reason: Reason,
    ts: i64,
) -> Result<Continuation> {
    continuation_tx(c, share, buyer, email, reason, AccountCheck::Current, ts)
}

pub(crate) fn continuation_tx(
    c: &Connection,
    share: &str,
    buyer: &str,
    email: &str,
    reason: Reason,
    check: AccountCheck,
    ts: i64,
) -> Result<Continuation> {
    let Some(s) = c
        .query_row(
            &format!(
                "SELECT {SUB} FROM share_daily_subscriptions
        WHERE buyer_user_id=?1 AND share_id=?2 AND (kind='paid' OR ?5) AND status='active'
        AND buyer_email=?3 AND (?4 OR overflow_key_id IS NOT NULL)"
            ),
            params![
                buyer,
                share,
                email,
                reason != Reason::Quota,
                reason == Reason::Account
            ],
            sub_row,
        )
        .optional()?
    else {
        return Ok(Continuation::default());
    };
    let mut result = Continuation {
        subscribed: if s.trial {
            s.trial_ends.is_some_and(|end| ts < end)
        } else {
            s.in_period(ts)
        },
        ..Default::default()
    };
    if reason == Reason::Account {
        if !result.subscribed {
            return Ok(result);
        }
        let Some(mut limit) = limits::account_tx(c, share, ts, check)? else {
            return Ok(result);
        };
        limit.offer = !s.overflow_account;
        result.account = Some(limit);
        if !limit.interrupted || !s.overflow_account {
            return Ok(result);
        }
    }
    if !s.can_continue(ts) || (reason == Reason::Outage && !s.overflow_outage) {
        return Ok(result);
    }
    let Some(key) = s.overflow_key else {
        return Ok(result);
    };
    if !crate::token_market::overflow::live(c, buyer, &s.id, &key, email)? {
        return Ok(result);
    }
    let day = day_of(ts);
    result.grant = Some(Overflow {
        reason,
        exhausted: reason == Reason::Quota
            && on(c, &s.id, day)?.is_some_and(|(used, _)| used >= quota_picos(s.current)),
        reset_ms: (day + 1) * DAY_MS,
        buyer: s.buyer,
        email: s.email,
        key,
        sub: s.id,
        share: s.share,
        quota: s.current,
    });
    Ok(result)
}

/// The figure for one day, and whether it is final.
pub(super) fn on(c: &Connection, sub: &str, day: i64) -> Result<Option<(i128, bool)>> {
    let row: Option<(String, bool)> = c
        .batch_row(crate::db::By::Subscription,
            "SELECT used_picos,final,subscription_id FROM share_daily_usage WHERE subscription_id IN (SELECT value FROM json_each(?1)) AND day=?2",
            params![sub, day],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(used, last)| (used.parse().unwrap_or(0), last)))
}

fn latest(c: &Connection, s: &Sub) -> Result<Option<crate::share_value_pricing::ValueQuotaStatus>> {
    let raw: Option<String> = c
        .batch_row(
            By::Subscription,
            "SELECT p.payload_json,s.id FROM share_daily_subscriptions s
         JOIN share_value_quota_projections p ON p.installation_id=s.installation_id
           AND p.share_id=s.share_id AND p.email=s.buyer_email
         WHERE s.id IN (SELECT value FROM json_each(?1)) ORDER BY p.synced_at_ms DESC",
            params![s.id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()))
}

pub(super) fn ever_used(c: &Connection, s: &Sub) -> Result<bool> {
    if s.trial {
        return Ok(latest(c, s)?.is_some_and(|p| p.used_picos.parse::<i128>().is_ok_and(|n| n > 0)));
    }
    Ok(c.batch_scalar(
        crate::db::By::Subscription,
        "SELECT EXISTS(SELECT 1 FROM share_daily_usage WHERE subscription_id=?1
         AND (CAST(used_picos AS INTEGER)>0 OR unpriced_requests>0))",
        params![s.id],
    )?)
}

pub(super) fn spent_trial(c: &Connection, s: &Sub) -> Result<bool> {
    let limit = policy(c)?.trial_usd_micros;
    Ok(latest(c, s)?.is_some_and(|status| {
        !status.window_id.starts_with(DAY_WINDOW)
            && status.limit_usd_micros.as_deref() == Some(limit.to_string().as_str())
            && status
                .used_picos
                .parse::<i128>()
                .is_ok_and(|used| used >= i128::from(limit) * 1_000_000)
    }))
}

/// Keeps the running figure. Tomorrow the Client's projection only knows
/// tomorrow, and this may be all that is left of today.
pub(crate) fn snapshot_tx(
    c: &Connection,
    share: &str,
    entitlement: Option<&str>,
    status: &crate::share_value_pricing::ValueQuotaStatus,
) -> Result<()> {
    snapshot_at_tx(c, share, entitlement, status, now())
}

pub(super) fn snapshot_at_tx(
    c: &Connection,
    share: &str,
    entitlement: Option<&str>,
    status: &crate::share_value_pricing::ValueQuotaStatus,
    ts: i64,
) -> Result<()> {
    let Some(entitlement) = entitlement.filter(|_| status.window_id.starts_with(DAY_WINDOW)) else {
        return Ok(());
    };
    let changed = c.execute(
        "INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,received_ms,unpriced_requests)
         SELECT id,?3,?4,?5,0,?6,?7 FROM share_daily_subscriptions WHERE entitlement_id=?1 AND share_id=?2 AND kind='paid'
         ON CONFLICT(subscription_id,day) DO UPDATE SET used_picos=excluded.used_picos,watermark=excluded.watermark,
            unpriced_requests=MAX(unpriced_requests,excluded.unpriced_requests),
            received_ms=excluded.received_ms WHERE final=0 AND excluded.watermark>=watermark",
        params![
            entitlement,
            share,
            day_of(status.window_starts_at_ms),
            status.used_picos,
            i64::try_from(status.usage_watermark).unwrap_or(i64::MAX),
            ts,
            i64::try_from(status.unpriced_requests.unwrap_or(0)).unwrap_or(i64::MAX)
        ],
    )?;
    if changed == 1
        && let Err(error) = quota_notice_tx(c, share, entitlement, status, ts)
    {
        tracing::warn!(%error, "daily quota usage notice failed");
    }
    Ok(())
}

/// Tell the buyer once at 80% and once when the quota is full. The quota is
/// part of the key, so an expansion starts a fresh pair for the same day.
fn quota_notice_tx(
    c: &Connection,
    share: &str,
    entitlement: &str,
    status: &crate::share_value_pricing::ValueQuotaStatus,
    ts: i64,
) -> Result<()> {
    let day = day_of(status.window_starts_at_ms);
    if day != day_of(ts) {
        return Ok(());
    }
    let s = c
        .query_row(
            &format!(
                "SELECT {SUB} FROM share_daily_subscriptions
                 WHERE entitlement_id=?1 AND share_id=?2 AND kind='paid' AND whole=0 AND status='active'"
            ),
            params![entitlement, share],
            sub_row,
        )
        .optional()?;
    let Some(s) = s else {
        return Ok(());
    };
    let Ok(used) = crate::share_value_pricing::unsigned_decimal(&status.used_picos) else {
        return Ok(());
    };
    let limit = i128::from(s.current) * crate::share_value_pricing::PICOS_PER_USD;
    if limit <= 0 {
        return Ok(());
    }
    let kind = if used >= limit {
        "share_daily_quota_used"
    } else if used >= limit * 4 / 5 {
        "share_daily_quota_low"
    } else {
        return Ok(());
    };
    let mut detail = json!({
        "day": day,
        "dailyUsd": s.current,
        "usedPicos": used.to_string(),
        "resetsAtMs": (day + 1) * DAY_MS,
    });
    if let Ok(Some(limit)) = views::overflow_notice_limit(c, &s, ts) {
        detail["overflowLimitUsd"] = json!(limit);
    }
    notify(
        c,
        "buyer",
        &s.buyer,
        kind,
        &s,
        &format!("{day}:{}", s.current),
        detail,
        ts,
    )
}

pub(crate) const MAX_STATEMENTS: usize = 64;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Statement {
    pub share_id: String,
    pub entitlement_id: String,
    pub day: i64,
    pub used_picos: String,
    pub usage_watermark: u64,
    #[serde(default)]
    pub unpriced_requests: u64,
}

/// One signed day. The answer tells the Client whether to stop sending it.
pub(crate) fn statement_tx(c: &Connection, installation: &str, s: &Statement) -> Result<Value> {
    let ts = now();
    let answer = |ok: bool, retry: bool, error: Option<&str>| json!({"entitlementId": s.entitlement_id, "day": s.day, "ok": ok, "retry": retry, "error": error});
    let used = crate::share_value_pricing::unsigned_decimal(&s.used_picos);
    let (Ok(used), Ok(mark)) = (used, i64::try_from(s.usage_watermark)) else {
        return Ok(answer(false, false, Some("invalid figures")));
    };
    let subscription: Option<String> = c
        .query_row(
            "SELECT id FROM share_daily_subscriptions WHERE entitlement_id=?1 AND share_id=?2 AND installation_id=?3",
            params![s.entitlement_id, s.share_id, installation],
            |r| r.get(0),
        )
        .optional()?;
    let Some(subscription) = subscription else {
        return Ok(answer(false, false, Some("unknown entitlement")));
    };
    if s.day >= day_of(ts) {
        return Ok(answer(false, true, Some("the day is not over")));
    }
    if let Some((known, true)) = on(c, &subscription, s.day)? {
        if known == used {
            return Ok(answer(true, false, None));
        }
        // The first signed statement stands; a different one is a dispute.
        alert(c, &subscription, s, "conflicting daily statement", ts)?;
        return Ok(answer(
            false,
            false,
            Some("a different statement was accepted"),
        ));
    }
    c.execute(
        "INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,unpriced_requests,received_ms)
         VALUES(?1,?2,?3,?4,1,?5,?6) ON CONFLICT(subscription_id,day) DO UPDATE SET used_picos=excluded.used_picos,
            watermark=excluded.watermark,final=1,unpriced_requests=excluded.unpriced_requests,received_ms=excluded.received_ms",
        params![
            subscription,
            s.day,
            used.to_string(),
            mark,
            i64::try_from(s.unpriced_requests).unwrap_or(i64::MAX),
            ts
        ],
    )?;
    if s.unpriced_requests > 0 {
        alert(c, &subscription, s, "unpriced requests on daily quota", ts)?;
    }
    Ok(answer(true, false, None))
}

fn alert(c: &Connection, subscription: &str, s: &Statement, summary: &str, ts: i64) -> Result<()> {
    crate::market_notifications::owner_signal_tx(
        c,
        "share_daily_usage_conflict",
        "share_daily",
        subscription,
        json!({"summary": summary, "shareId": s.share_id, "day": s.day, "usedPicos": s.used_picos,
            "unpricedRequests": s.unpriced_requests}),
        &time(ts)?,
        false,
    )
}

/// The same buyer came back to this Share after an earlier subscription, of
/// either product, had ended: metering starts over with the new entitlement.
/// A Client restored from a backup (`newer` snapshot) may also return the ended
/// one. Accepting it lets the grant check see what is missing and send it again.
pub(crate) fn new_scope_tx(
    c: &Connection,
    share: &str,
    previous: &str,
    next: &str,
    email: &str,
    newer: bool,
) -> Result<bool> {
    exists(
        c,
        "WITH sales(entitlement,installation,buyer,over,created) AS (
            SELECT entitlement_id,installation_id,buyer_email,status IN ('closing','ended'),created_ms
              FROM share_daily_subscriptions WHERE share_id=?1 AND buyer_email=?4
            UNION ALL
            SELECT entitlement_id,installation_id,renter_email,status IN ('released','grant_failed'),
                CAST((julianday(created_at)-2440587.5)*86400000 AS INTEGER)
              FROM share_market_subscriptions WHERE share_id=?1 AND renter_email=?4)
         SELECT EXISTS(SELECT 1 FROM sales old JOIN sales next ON next.installation=old.installation
            JOIN share_control_operations op ON op.entitlement_id=next.entitlement AND op.share_id=?1
              AND op.email=next.buyer AND op.action='upsert' AND op.attempts>0
            WHERE old.entitlement=?2 AND next.entitlement=?3
              AND (old.over AND next.created>=old.created OR ?5 AND next.over AND next.created<=old.created))",
        params![share, previous, next, email, newer],
    )
}

/// A Client that enforces and reports daily quota said so in a signed request.
pub(crate) fn supported_tx(
    c: &Connection,
    installation: &str,
    whole: bool,
    search: Option<&str>,
    ts: i64,
) -> Result<()> {
    let before = search::negotiated(c, installation)?;
    c.execute(
        "INSERT INTO share_daily_clients(installation_id,seen_ms,whole,web_search_json) VALUES(?1,?2,?3,?4)
         ON CONFLICT(installation_id) DO UPDATE SET seen_ms=excluded.seen_ms,whole=excluded.whole,
         web_search_json=excluded.web_search_json WHERE excluded.seen_ms>=share_daily_clients.seen_ms",
        params![installation, ts, whole, search],
    )?;
    if before != search::negotiated(c, installation)? {
        let subs = rows(
            c,
            &format!(
                "SELECT {SUB} FROM share_daily_subscriptions WHERE installation_id=?1 AND status='active' AND allow_web_search=1"
            ),
            params![installation],
            sub_row,
        )?;
        for s in subs {
            control::refresh_search(c, &s, ts)?;
        }
    }
    Ok(())
}

/// It stopped saying so: the Client was downgraded.
pub(crate) fn unsupported_tx(c: &Connection, installation: &str) -> Result<()> {
    c.execute(
        "DELETE FROM share_daily_clients WHERE installation_id=?1",
        params![installation],
    )?;
    Ok(())
}

/// The Client counts each request once, however many apps its Provider
/// serves. Older figures can be a multiple of the truth and are not kept.
pub(crate) const ACCOUNT_METER: &str = "accountMeterV2";

/// What the account behind a Share can serve, as its Client metered it. Only
/// its seller sees the individual reading. Nothing is refused or limited by it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Capacity {
    pub share_id: String,
    pub window_days: i64,
    /// How much of the provider's window is used, in thousandths.
    pub used_milli: i64,
    /// What that part cost at platform prices.
    pub metered_picos: String,
    pub observed_ms: i64,
    /// 2 once the Client counts each request a single time.
    #[serde(default)]
    pub meter: Option<i64>,
}

/// True when it was kept. A figure that makes no sense is dropped, not an error.
pub(crate) fn capacity_tx(c: &Connection, installation: &str, item: &Capacity) -> Result<bool> {
    let sane = item.meter == Some(2)
        && (1..=31).contains(&item.window_days)
        && (1..=1000).contains(&item.used_milli)
        && (1..=now() + HOUR_MS).contains(&item.observed_ms)
        && crate::share_value_pricing::unsigned_decimal(&item.metered_picos).is_ok();
    if !sane {
        return Ok(false);
    }
    let changed = c.execute(
        "INSERT INTO share_daily_capacity(share_id,window_days,used_milli,metered_picos,observed_ms)
         SELECT share_id,?3,?4,?5,?6 FROM shares WHERE share_id=?1 AND installation_id=?2
         ON CONFLICT(share_id) DO UPDATE SET window_days=excluded.window_days,used_milli=excluded.used_milli,
            metered_picos=excluded.metered_picos,observed_ms=excluded.observed_ms",
        params![
            item.share_id,
            installation,
            item.window_days,
            item.used_milli,
            item.metered_picos,
            item.observed_ms
        ],
    )?;
    if changed > 0
        && let Ok(metered) = crate::share_value_pricing::unsigned_decimal(&item.metered_picos)
    {
        whole::reconcile(
            c,
            &item.share_id,
            item.used_milli,
            metered,
            item.observed_ms,
        )?;
    }
    Ok(changed > 0)
}

/// Whole list-price dollars per day of the provider's full window.
pub(crate) fn daily_usd(days: i64, used: i64, metered: &str) -> Option<i64> {
    let picos = metered.parse::<i128>().ok()?.checked_mul(1000)?;
    let daily = picos.checked_div(i128::from(used) * i128::from(days))? / quota_picos(1);
    i64::try_from(daily).ok().filter(|v| *v > 0)
}

/// Whole dollars a day, or nothing without a recent figure.
pub(super) fn capacity(c: &Connection, share: &str, ts: i64) -> Result<Value> {
    let row: Option<(i64, i64, String, i64)> = c
        .batch_row(crate::db::By::Share,
            "SELECT window_days,used_milli,metered_picos,observed_ms,share_id FROM share_daily_capacity
             WHERE share_id IN (SELECT value FROM json_each(?1)) AND observed_ms>?2",
            params![share, ts - 3 * DAY_MS],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    Ok(row
        .and_then(|(days, used, metered, observed)| {
            let daily = daily_usd(days, used, &metered)?;
            Some(json!({"dailyUsd": daily, "windowDays": days,
                "usedMilli": used, "observedMs": observed}))
        })
        .unwrap_or(Value::Null))
}
