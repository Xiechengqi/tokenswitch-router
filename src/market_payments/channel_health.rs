//! Passive observations only. A missing create response is never evidence of non-payment.
use super::*;
use chrono::{DateTime, Duration};
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Availability {
    #[default]
    Ok,
    Down,
    Unstable,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Health {
    pub availability: Availability,
    pub reason: Option<&'static str>,
    pub stopped_at: Option<String>,
    #[serde(skip)]
    pub was_live: bool,
    #[serde(skip)]
    since: Option<String>,
}

impl Health {
    pub fn buyer_reason(&self) -> Option<&'static str> {
        match self.availability {
            Availability::Ok => None,
            Availability::Down if self.reason == Some("fx_stale") => Some("fx_stale"),
            Availability::Down => Some("unavailable"),
            Availability::Unstable => Some("recent_failures"),
        }
    }
}

fn stop_reason(code: &str) -> &'static str {
    match code {
        "alipay_accounts_unavailable" => "no_alipay_account",
        "site_paused" => "site_paused",
        "system_not_configured" | "perpay_configuration" => "configuration",
        "gateway_auth_rejected" | "perpay_auth_failed" => "auth_failed",
        "secret_unreadable" => "secret_unreadable",
        "perpay_identity_mismatch" => "identity_mismatch",
        "perpay_price_mismatch" => "price_mismatch",
        "perpay_invalid_checkout" => "invalid_checkout",
        _ => "stopped",
    }
}

// Only the most recent switch counts. Older installations may lack evidence
// of the audience, in which case the stopped channel stays private.
fn stopped_tx(c: &Connection, id: &str) -> Result<Health, AppError> {
    let mut stmt = c.prepare(
        "SELECT action,COALESCE(reason_code,''),created_at FROM market_finance_audit_events
         WHERE object_kind='payment_channel' AND object_id=?1 AND action IN
          ('channel_disabled_auth_failed','perpay_paused','channel_disabled_secret_unreadable',
           'channel_before_auto_stop','channel_enabled','channel_disabled','channel_promoted_live',
           'perpay_rollout','perpay_configured','channel_archived','channel_restored','channel_saved',
           'channel_api_rotated','channel_webhook_rotated','channel_webhook_emergency_rotated')
         ORDER BY created_at DESC,rowid DESC LIMIT 2"
    ).map_err(db_error("prepare channel switches"))?;
    let switches = stmt
        .query_map(params![id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_error("query channel switches"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_error("read channel switches"))?;
    let Some((action, code, time)) = switches.first() else {
        return Ok(Health::default());
    };
    if !matches!(
        action.as_str(),
        "channel_disabled_auth_failed" | "perpay_paused" | "channel_disabled_secret_unreadable"
    ) {
        return Ok(Health::default());
    }
    let was_live = switches
        .get(1)
        .is_some_and(|(action, mode, _)| match action.as_str() {
            "channel_before_auto_stop" | "perpay_rollout" => mode == "live",
            "channel_enabled" | "channel_promoted_live" => true,
            _ => false,
        });
    Ok(Health {
        availability: Availability::Down,
        reason: Some(stop_reason(code)),
        stopped_at: Some(time.clone()),
        was_live,
        ..Default::default()
    })
}

// create_attempts is cumulative, and updated_at can change during reconciliation.
// Keep the actual attempt times and classifications in the existing audit trail.
pub(super) fn failed_tx(
    c: &Connection,
    order: &str,
    counted: bool,
    time: &str,
) -> Result<(), AppError> {
    audit_tx(
        c,
        "system",
        "topup_create_result",
        "topup",
        order,
        Some(if counted { "unavailable" } else { "ignored" }),
        time,
    )
}

pub(super) fn unbound_tx(c: &Connection, order: &str) -> Result<bool, AppError> {
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_topup_orders WHERE id=?1 AND gateway_order_id IS NULL)",
        params![order],
        |r| r.get(0),
    )
    .map_err(db_error("check first gateway binding"))
}

pub(super) fn bound_tx(c: &Connection, order: &str, time: &str) -> Result<(), AppError> {
    // Only first binding is a recovery. Polling an older order proves nothing.
    audit_tx(
        c,
        "system",
        "topup_create_result",
        "topup",
        order,
        Some("bound"),
        time,
    )
}

const RECENT: &str = "SELECT COALESCE(a.created_at,CASE WHEN t.gateway_order_id IS NULL THEN t.updated_at ELSE t.created_at END) AS stamp,
    t.gateway_order_id IS NOT NULL,
    CASE WHEN a.id IS NOT NULL THEN a.reason_code='unavailable'
         WHEN t.create_last_error_code IN ('DUJIAOPAY_UNAVAILABLE','DUJIAOPAY_NO_CAPACITY','order.no_capacity',
           'internal.error','unavailable','NO_CAPACITY','timeout')
           OR (p.order_id IS NOT NULL AND t.create_last_error_code IN
           ('unknown','system_not_ready','reconciliation_not_ready','order_clock_unavailable'))
         THEN t.create_attempts ELSE 0 END
    FROM market_topup_orders t INDEXED BY idx_market_topup_orders_pending
    LEFT JOIN market_perpay_orders p ON p.order_id=t.id
    LEFT JOIN market_finance_audit_events a ON a.object_kind='topup' AND a.object_id=t.id
      AND a.action='topup_create_result' AND a.created_at>=?3
    WHERE t.status IN ('created','creating','create_unknown','pending','verifying','review_required','credited','cancelled','expired')
      AND t.updated_at>=?3 AND t.channel_id=?1 AND t.channel_revision=?2 AND t.corrects_order_id IS NULL
      AND (a.reason_code='bound' OR (t.gateway_order_id IS NULL AND a.reason_code='unavailable')
        OR (a.id IS NULL AND t.created_at>=?3 AND (t.gateway_order_id IS NOT NULL OR t.create_attempts>0)))
    ORDER BY stamp DESC,t.rowid DESC";

fn recent_tx(
    c: &Connection,
    id: &str,
    revision: i64,
    at: DateTime<Utc>,
) -> Result<Health, AppError> {
    let cutoff = (at - Duration::minutes(30)).to_rfc3339();
    let start:String=c.query_row("SELECT COALESCE(MAX(created_at),?2) FROM market_finance_audit_events
        WHERE object_kind='payment_channel' AND object_id=?1 AND created_at>?2
        AND (action='channel_enabled' OR (action='perpay_rollout' AND reason_code IN ('live','canary')))",
        params![id,cutoff],|r|r.get(0)).map_err(db_error("read latest channel opening"))?;
    let mut stmt = c
        .prepare(RECENT)
        .map_err(db_error("prepare recent payment attempts"))?;
    let rows = stmt
        .query_map(params![id, revision, start], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(db_error("query recent payment attempts"))?;
    let mut attempts = 0;
    let mut since = None;
    for row in rows {
        let (time, bound, count) = row.map_err(db_error("read recent payment attempts"))?;
        if bound {
            break;
        }
        if count > 0 {
            attempts += count;
            since = Some(time);
        }
    }
    Ok(if attempts >= 3 {
        Health {
            availability: Availability::Unstable,
            reason: Some("recent_failures"),
            since,
            ..Default::default()
        }
    } else {
        Health::default()
    })
}

pub(super) fn check_tx(
    c: &Connection,
    id: &str,
    kind: &str,
    revision: i64,
    rollout: &str,
    at: DateTime<Utc>,
) -> Result<Health, AppError> {
    if rollout == "off" {
        return stopped_tx(c, id);
    }
    if kind == binance_pay::GATEWAY_KIND {
        return Ok(if binance_pay::has_assignable_account_tx(c, id)? {
            Health::default()
        } else {
            Health {
                availability: Availability::Down,
                reason: Some("no_binance_account"),
                ..Default::default()
            }
        });
    }
    if kind == perpay::KIND
        && let Err(e) = perpay::Quote::new(c, 100, at.timestamp())
    {
        if e.code() != Some("PERPAY_FX_STALE") {
            return Err(e);
        }
        return Ok(Health {
            availability: Availability::Down,
            reason: Some("fx_stale"),
            ..Default::default()
        });
    }
    recent_tx(c, id, revision, at)
}

// Recompute inside admission's write transaction. No flags or changes to the
// pending queue: a notification or gateway id immediately restores the slot.
pub(super) fn pending_count_tx(c: &Connection, user: &str) -> Result<i64, AppError> {
    let mut stmt=c.prepare("SELECT c.id,c.current_revision,c.rollout_state,COUNT(*),
        SUM(CASE WHEN c.gateway_kind='dujiaopay' AND c.archived_at IS NULL
          AND t.status='create_unknown' AND t.gateway_order_id IS NULL
          AND t.checkout_url IS NULL AND t.pay_address IS NULL AND t.paid_at IS NULL
          AND t.payment_reported_at IS NULL AND t.cancel_requested_at IS NULL
          AND t.next_hint_at IS NULL AND t.hint_reconcile_until IS NULL AND t.reconcile_hint_pending=0
          AND NOT EXISTS (SELECT 1 FROM market_topup_events e WHERE e.order_id=t.id)
          AND NOT EXISTS (SELECT 1 FROM market_topup_receipts r WHERE r.order_id=t.id)
          AND NOT EXISTS (SELECT 1 FROM market_topup_gateway_observations g WHERE g.order_id=t.id)
          THEN 1 ELSE 0 END)
        FROM market_topup_orders t JOIN market_payment_channels c ON c.id=t.channel_id
        WHERE t.user_id=?1 AND t.buyer_abandoned_at IS NULL AND t.status IN
        ('created','creating','create_unknown','pending','verifying') GROUP BY c.id")
        .map_err(db_error("prepare pending top-ups"))?;
    let rows = stmt
        .query_map(params![user], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })
        .map_err(db_error("query pending top-ups"))?;
    let mut total = 0;
    let mut extra = 0;
    let at = Utc::now();
    for row in rows {
        let (id, revision, rollout, count, unknown) =
            row.map_err(db_error("read pending top-ups"))?;
        total += count;
        if unknown > 0
            && check_tx(c, &id, "dujiaopay", revision, &rollout, at)?.availability
                != Availability::Ok
        {
            extra += unknown;
        }
    }
    Ok(total - extra.min(3))
}

const FAILING: &str = "payment_channel_failing";
const FX: &str = "payment_fx_stale";
const AUTH: &str = "payment_channel_auth_failed";
const STOPPED: &str = "payment_channel_stopped";
const CHANNEL: &str = "payment_channel";
const VOUCHERS: &str = "voucher_market";
const ACCOUNT: &str = "binance_pay_account";
type Open = HashMap<String, String>;

fn channel_names(kind: &str) -> (&'static str, &'static str) {
    match kind {
        perpay::KIND => ("支付宝", "Alipay"),
        binance_pay::GATEWAY_KIND => ("币安支付", "Binance Pay"),
        _ => ("DujiaoPay", "DujiaoPay"),
    }
}

// Only fixed product names and allowlisted reasons go into the alert, never
// merchant labels, payment details, client errors or connection parameters.
pub(super) fn details(kind: &str, reason: &str, since: &str) -> serde_json::Value {
    let (zh, en) = channel_names(kind);
    let (why, why_en) = match reason {
        "no_alipay_account" => ("没有可用的支付宝账号", "no Alipay account is available"),
        "site_paused" => ("站点已暂停", "the site is paused"),
        "configuration" => ("收款配置不完整", "payment setup is incomplete"),
        "auth_failed" | "BINANCE_CREDENTIALS_REJECTED" => {
            ("凭据被拒绝", "credentials were rejected")
        }
        "secret_unreadable" => ("密钥解不开", "the key cannot be decrypted"),
        "identity_mismatch" => ("订单身份不符", "the order identity does not match"),
        "price_mismatch" => ("付款金额不符", "the payment amount does not match"),
        "invalid_checkout" => ("付款链接无效", "the checkout link is invalid"),
        "fx_stale" => (
            "没有可用的美元兑人民币汇率，已暂停报价",
            "no fresh USD/CNY rate is available for quotes",
        ),
        "recent_failures" => (
            "连续多次建单失败",
            "several attempts to create orders failed",
        ),
        "BINANCE_IP_BANNED" => ("出口 IP 被封", "the outbound IP is blocked"),
        "BINANCE_REGION_RESTRICTED" => ("出口地区受限", "the outbound region is restricted"),
        "BINANCE_RATE_LIMITED" => (
            "读取收款记录受到限流",
            "payment history requests are rate limited",
        ),
        "BINANCE_TIMEOUT" => ("读取收款记录超时", "reading payment history timed out"),
        "BINANCE_NETWORK_ERROR" => (
            "网络不通，无法读取收款记录",
            "a network error blocked payment history",
        ),
        "BINANCE_PROXY_INVALID" => ("代理不可用", "the proxy is unavailable"),
        "READ_PERMISSION_REQUIRED" => ("缺少读取权限", "read access is missing"),
        "DANGEROUS_PERMISSION_ENABLED" => ("启用了不安全的权限", "unsafe permissions are enabled"),
        _ => ("无法读取收款记录", "payment history cannot be read"),
    };
    let started = DateTime::parse_from_rfc3339(since)
        .map(|d| d.with_timezone(&Utc).format("%m-%d %H:%M UTC").to_string())
        .unwrap_or_default();
    // Latin product names need a space before Chinese text.
    let gap = if zh.is_ascii() { " " } else { "" };
    json!({"summary":format!("{en} since {started}: {why_en}."),
        "summaryZh":format!("{zh}{gap}自 {started} 起，{why}。"), "since":since})
}

fn voucher_fx_details(source: Option<i64>) -> serde_json::Value {
    let Some(start) = source.and_then(|ts| DateTime::from_timestamp(ts, 0)) else {
        return json!({
            "summary": "We haven't received a USD/CNY rate yet. Sales of CNY vouchers will start automatically when the rate arrives.",
            "summaryZh": "还没有取到过人民币汇率，人民币卡密暂时卖不了，取到后自动开售。"
        });
    };
    let stop = start + Duration::seconds(crate::market_fx::MAX_SOURCE_AGE_SECS);
    let since = start.format("%m-%d %H:%M UTC");
    let deadline = stop.format("%m-%d %H:%M UTC");
    json!({
        "summary": format!("The USD/CNY rate hasn't updated since {since}. If it hasn't updated by {deadline}, CNY voucher sales will pause and resume automatically when the rate updates."),
        "summaryZh": format!("人民币汇率自 {since} 起没有更新。到 {deadline} 还没更新，人民币卡密会停售，更新后自动恢复。")
    })
}

// Preserve the old audience before the rollout trigger resets enabled. The
// revision guard applies to PerPay only, just as it does for its pause rule.
pub(super) fn stop_tx(
    c: &Connection,
    id: &str,
    revision: Option<i64>,
    action: &str,
    reason: &str,
    time: &str,
) -> Result<bool, AppError> {
    let Some((kind, mode)) = c
        .query_row(
            "SELECT gateway_kind,rollout_state FROM market_payment_channels
        WHERE id=?1 AND rollout_state!='off' AND (?2 IS NULL OR current_revision=?2)",
            params![id, revision],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(db_error("read channel before stop"))?
    else {
        return Ok(false);
    };
    c.execute("UPDATE market_payment_channels SET rollout_state='off',updated_at=?2,version=version+1 WHERE id=?1",params![id,time])
        .map_err(db_error("stop payment channel"))?;
    audit_tx(
        c,
        "system",
        "channel_before_auto_stop",
        CHANNEL,
        id,
        Some(&mode),
        time,
    )?;
    audit_tx(c, "system", action, CHANNEL, id, Some(reason), time)?;
    let health = check_tx(
        c,
        id,
        &kind,
        revision.unwrap_or_default(),
        "off",
        Utc::now(),
    )?;
    let signal = if kind == perpay::KIND {
        STOPPED
    } else if reason == "secret_unreadable" {
        "payment_secret_unreadable"
    } else {
        AUTH
    };
    enqueue_owner_signal_tx(
        c,
        signal,
        CHANNEL,
        id,
        details(&kind, health.reason.unwrap_or("stopped"), time),
        time,
    )?;
    Ok(true)
}

// A channel that is already off can still have paid orders. Without its key
// they cannot be credited, so the Owner has to hear about that one as well.
pub(super) fn secret_unreadable_tx(c: &Connection, id: &str, time: &str) -> Result<(), AppError> {
    let reason = "secret_unreadable";
    if stop_tx(
        c,
        id,
        None,
        "channel_disabled_secret_unreadable",
        reason,
        time,
    )? {
        return Ok(());
    }
    let kind: String = c
        .query_row(
            "SELECT gateway_kind FROM market_payment_channels WHERE id=?1",
            params![id],
            |r| r.get(0),
        )
        .map_err(db_error("read unreadable channel"))?;
    enqueue_owner_signal_tx(
        c,
        "payment_secret_unreadable",
        CHANNEL,
        id,
        details(&kind, reason, time),
        time,
    )
}

fn key(kind: &str, entity: &str, id: &str) -> String {
    format!("market:{kind}:{entity}:{id}")
}

fn resolve_tx(
    c: &Connection,
    kind: &str,
    entity: &str,
    id: &str,
    time: &str,
) -> Result<(), AppError> {
    crate::market_notifications::owner_signal_tx(c, kind, entity, id, json!({}), time, true)
}

// Pending signals have not necessarily reached alert_incidents yet. Applying
// them in insertion order closes the gap even across an immediate restart.
fn merge_pending_tx(c: &Connection, open: &mut Open, snapshot: &str) -> Result<(), AppError> {
    let mut stmt = c
        .prepare(
            "SELECT fingerprint,transition,occurred_at FROM operator_alert_signal_outbox
        WHERE (status IN ('pending','claimed','retry') OR (status='completed' AND completed_at>=?1))
        AND (fingerprint GLOB 'market:payment_*'
        OR fingerprint GLOB 'market:topup_reconcile_failing:payment_channel:*') ORDER BY rowid",
        )
        .map_err(db_error("prepare pending payment alerts"))?;
    let signals = stmt
        .query_map(params![snapshot], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_error("query pending payment alerts"))?;
    for row in signals {
        let (id, transition, time) = row.map_err(db_error("read pending payment alerts"))?;
        if transition == "firing" {
            open.insert(id, time);
        } else {
            open.remove(&id);
        }
    }
    Ok(())
}

fn recovered_tx(c: &Connection, id: &str, revision: i64, since: &str) -> Result<bool, AppError> {
    // A quiet 30 minutes clears the buyer hint, never an incident. A first
    // binding can be much later than creation, including after a restart.
    c.query_row("SELECT EXISTS(SELECT 1 FROM market_topup_orders t INDEXED BY idx_market_topup_orders_pending
        WHERE t.status IN ('created','creating','create_unknown','pending','verifying','review_required','credited','cancelled','expired')
          AND t.updated_at>=?3 AND t.channel_id=?1 AND t.channel_revision=?2 AND t.gateway_order_id IS NOT NULL
          AND t.corrects_order_id IS NULL AND (t.created_at>?3 OR EXISTS(
            SELECT 1 FROM market_finance_audit_events a WHERE a.object_kind='topup' AND a.object_id=t.id
            AND a.action='topup_create_result' AND a.reason_code='bound' AND a.created_at>?3)))
        OR EXISTS(SELECT 1 FROM market_finance_audit_events WHERE object_kind='payment_channel'
            AND object_id=?1 AND created_at>?3 AND (action IN ('channel_enabled','channel_archived')
              OR (action='perpay_rollout' AND reason_code IN ('live','canary'))))",
            params![id,revision,since],|r|r.get(0)).map_err(db_error("check channel recovery"))
}

pub(super) fn sync_tx(c: &Connection, mut open: Open, at: DateTime<Utc>) -> Result<(), AppError> {
    let time = at.to_rfc3339();
    merge_pending_tx(c, &mut open, &time)?;
    let mut stmt = c
        .prepare(
            "SELECT id,gateway_kind,current_revision,rollout_state,archived_at IS NOT NULL
        FROM market_payment_channels",
        )
        .map_err(db_error("prepare payment health"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })
        .map_err(db_error("query payment health"))?;
    for row in rows {
        let (id, kind, revision, mode, archived) = row.map_err(db_error("read payment health"))?;
        let active = !archived && mode != "off";
        let health = if active {
            check_tx(c, &id, &kind, revision, &mode, at)?
        } else {
            Health::default()
        };
        if active || archived {
            // Includes the old PerPay pause signal. Do not resolve per-order alerts.
            for signal in [
                STOPPED,
                AUTH,
                "payment_secret_unreadable",
                "topup_reconcile_failing",
            ] {
                if open.contains_key(&key(signal, CHANNEL, &id)) {
                    resolve_tx(c, signal, CHANNEL, &id, &time)?;
                }
            }
        }
        let stale = health.reason == Some("fx_stale");
        if open.contains_key(&key(FX, CHANNEL, &id)) != stale {
            if stale {
                enqueue_owner_signal_tx(
                    c,
                    FX,
                    CHANNEL,
                    &id,
                    details(&kind, "fx_stale", &time),
                    &time,
                )?;
            } else {
                resolve_tx(c, FX, CHANNEL, &id, &time)?;
            }
        }
        if let Some(start) = open.get(&key(FAILING, CHANNEL, &id)) {
            if archived || recovered_tx(c, &id, revision, start)? {
                resolve_tx(c, FAILING, CHANNEL, &id, &time)?;
            }
        } else if let Some(since) = health.since {
            let mut facts = details(&kind, "recent_failures", &since);
            facts["observedAt"] = json!(time);
            enqueue_owner_signal_tx(c, FAILING, CHANNEL, &id, facts, &time)?;
        }
    }
    let fx = crate::market_fx::load_snapshot(c, 0)?;
    let warn = fx.needs_voucher_alert_at(at.timestamp())
        && crate::market_vouchers::has_cny_listing_tx(c, None)?;
    if open.contains_key(&key(FX, VOUCHERS, "cny")) != warn {
        if warn {
            let facts = voucher_fx_details(fx.source_timestamp);
            enqueue_owner_signal_tx(c, FX, VOUCHERS, "cny", facts, &time)?;
        } else {
            resolve_tx(c, FX, VOUCHERS, "cny", &time)?;
        }
    }
    if warn && !fx.is_fresh_at(at.timestamp()) {
        crate::market_vouchers::notify_cny_sellers_tx(c, fx.source_timestamp, &time)?;
    }
    sync_accounts_tx(c, &open, &time)
}

pub(super) async fn run(state: &ServerState) -> Result<(), AppError> {
    // Include signals that finish delivery between these two database reads.
    let at = Utc::now();
    let open = state.alerting.store().open_payment_alerts().await?;
    let conn = state.store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin payment health"))?;
    sync_tx(&tx, open, at)?;
    tx.commit().map_err(db_error("commit payment health"))
}

fn account_kind(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "SECRET_UNREADABLE" => None, // handled by the account secret check
        code if binance_pay::auth_failure(code) => Some(AUTH),
        _ => Some(FAILING),
    }
}

fn account_signals_tx(
    c: &Connection,
    id: &str,
    open: &Open,
    code: Option<&str>,
    since: &str,
    time: &str,
) -> Result<(), AppError> {
    let next = account_kind(code);
    for old in [AUTH, FAILING] {
        if Some(old) != next && open.contains_key(&key(old, ACCOUNT, id)) {
            resolve_tx(c, old, ACCOUNT, id, time)?;
        }
    }
    if let Some(kind) = next
        && !open.contains_key(&key(kind, ACCOUNT, id))
    {
        enqueue_owner_signal_tx(
            c,
            kind,
            ACCOUNT,
            id,
            details(binance_pay::GATEWAY_KIND, code.unwrap_or_default(), since),
            time,
        )?;
    }
    Ok(())
}

// Poll / manual verification can change twice within a worker tick. Record
// the edge in the same transaction as the persisted account health.
pub(super) fn account_change_tx(
    c: &Connection,
    id: &str,
    previous: Option<&str>,
    next: Option<&str>,
    time: &str,
) -> Result<(), AppError> {
    if account_kind(previous) == account_kind(next) {
        return Ok(());
    }
    let mut open = Open::new();
    if let Some(old) = account_kind(previous) {
        open.insert(key(old, ACCOUNT, id), time.to_string());
    }
    merge_pending_tx(c, &mut open, time)?;
    account_signals_tx(c, id, &open, next, time, time)
}

// Also cover old auth alerts raised for network errors, rotated keys and
// archives, even when the account has not been polled since the upgrade.
fn sync_accounts_tx(c: &Connection, open: &Open, time: &str) -> Result<(), AppError> {
    let mut stmt=c.prepare("SELECT id, CASE WHEN health='failing' AND archived_at IS NULL THEN last_error_code END,
        COALESCE(last_error_at,updated_at) FROM market_binance_pay_accounts
        WHERE health!='degraded' OR archived_at IS NOT NULL")
        .map_err(db_error("prepare Binance Pay alerts"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_error("query Binance Pay alerts"))?;
    for row in rows {
        let (id, code, since) = row.map_err(db_error("read Binance Pay alerts"))?;
        account_signals_tx(c, &id, open, code.as_deref(), &since, time)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
