//! Shared Token Market spending state: balance runway, key limits, and the
//! background notices derived from them. The request path reads the same
//! rules; it never scans usage or writes notice state.
use super::*;
use crate::{ServerState, market_wallet as wallet, share_daily, share_daily::orders::Buyer};
use axum::{Json, extract::State, http::HeaderMap};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Mutex;

const DAY_MS: i64 = 86_400_000;
const MAX_REJECTED: usize = 10_000;
const CENT_UNITS: i64 = crate::market_common::MONEY_UNITS_PER_MINOR;
const DOLLAR_UNITS: i64 = CENT_UNITS * 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BalanceLevel {
    Ok,
    Low,
    Busy,
    Out,
}

impl BalanceLevel {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Low => "low",
            Self::Busy => "busy",
            Self::Out => "out",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Balance {
    pub(crate) level: BalanceLevel,
    pub(crate) available: i64,
    pub(crate) per_day: i64,
}

fn level(available: i64, posted: i64, open_orders: bool) -> BalanceLevel {
    if available >= billing::MINIMUM {
        BalanceLevel::Ok
    } else if posted >= billing::MINIMUM && open_orders {
        BalanceLevel::Busy
    } else {
        BalanceLevel::Out
    }
}

fn admission_balance_tx(c: &Connection, buyer: &str) -> Result<(BalanceLevel, i64)> {
    let snapshot = wallet::wallet_snapshot_tx(c, buyer)?;
    let open = snapshot.available_units < billing::MINIMUM
        && snapshot.posted_units >= billing::MINIMUM
        && c.cached_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_orders INDEXED BY token_market_orders_active WHERE buyer=?1 AND settlement_seq IS NULL AND trial_value_units IS NULL)",
            params![buyer],
            |r| r.get::<_, bool>(0),
        )?;
    Ok((
        level(snapshot.available_units, snapshot.posted_units, open),
        snapshot.available_units,
    ))
}

fn per_day_tx(c: &Connection, buyer: &str, now: i64) -> Result<i64> {
    let today = now.div_euclid(DAY_MS);
    Ok(c.query_row(
        "SELECT coalesce(max(total),0) FROM (
           SELECT settlement_day,sum(gross) AS total FROM token_market_daily
           WHERE audience='buyer' AND subject=?1 AND settlement_day BETWEEN ?2 AND ?3
           GROUP BY settlement_day
         )",
        params![buyer, today - 6, today],
        |r| r.get(0),
    )?)
}

pub(crate) fn balance_tx(c: &Connection, buyer: &str, now: i64) -> Result<Balance> {
    let (state, available) = admission_balance_tx(c, buyer)?;
    let per_day = per_day_tx(c, buyer, now)?;
    let level =
        if state == BalanceLevel::Ok && per_day > 0 && available - billing::MINIMUM < per_day {
            BalanceLevel::Low
        } else {
            state
        };
    Ok(Balance {
        level,
        available,
        per_day,
    })
}

pub(crate) fn balance_hours(balance: &Balance) -> Option<i64> {
    if balance.level != BalanceLevel::Low || balance.per_day <= 0 {
        return None;
    }
    let usable = i128::from((balance.available - billing::MINIMUM).max(0));
    Some((usable * 24 / i128::from(balance.per_day)) as i64)
}

pub(crate) fn admission_level_tx(c: &Connection, buyer: &str) -> Result<(BalanceLevel, i64)> {
    admission_balance_tx(c, buyer)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TokenReserve {
    running_orders: i64,
    #[serde(serialize_with = "wallet::serialize_units")]
    set_aside_units: i64,
}

/// Transfers and voucher issuance only. The wallet already excludes the
/// actual holds; leave the rest of the potential charge available for settlement.
pub(crate) fn outflow_tx(
    c: &Connection,
    buyer: &str,
    uncommitted: i64,
) -> Result<(i64, Option<TokenReserve>)> {
    let running = billing::running_tx(c, buyer)?;
    let free = uncommitted.max(0);
    let extra = (running.maximum - i128::from(running.held)).clamp(0, i128::from(free)) as i64;
    Ok((
        free - extra,
        (extra > 0).then_some(TokenReserve {
            running_orders: running.count,
            set_aside_units: extra,
        }),
    ))
}

/// Whether a reservation cannot start within a key limit. Rows use MINIMUM as
/// the reservation size; admission uses the real reservation.
pub(crate) fn over_limit(spent: i64, reserve: i64, limit: i64) -> bool {
    spent.saturating_add(reserve) > limit
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyLevel {
    Low,
    Used,
}

#[derive(Clone, Debug)]
pub(crate) struct KeyLimit {
    pub(crate) level: KeyLevel,
    pub(crate) buyer: String,
    pub(crate) label: String,
    pub(crate) spent: i64,
    pub(crate) limit: i64,
    pub(crate) period: keys::Period,
    /// UTC day number at which the counted period starts.
    pub(crate) period_start: i64,
    pub(crate) resets: Option<i64>,
}

/// The current limit state of a live key. Keys that cannot currently sign in
/// or have no limit are intentionally not judged.
pub(crate) fn key_tx(c: &Connection, id: &str, now: i64) -> Result<Option<KeyLimit>> {
    let row: Option<(String, String, Option<i64>, String, Option<i64>, bool, bool)> = c
        .query_row(
            "SELECT k.buyer,k.label,k.limit_units,k.limit_period,k.expires_ms,k.paused,
                    k.auth_version=u.auth_version
             FROM token_market_keys k JOIN users u ON u.id=k.buyer
             WHERE k.id=?1 AND k.revoked_ms IS NULL AND u.status='active'",
            params![id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((buyer, label, limit, period, expires, paused, current)) = row else {
        return Ok(None);
    };
    if paused || !current || expires.is_some_and(|at| at <= now) {
        return Ok(None);
    }
    let Some(limit) = limit else {
        return Ok(None);
    };
    let period = match period.as_str() {
        "day" => keys::Period::Day,
        "month" => keys::Period::Month,
        _ => keys::Period::Total,
    };
    let (since, until) = period.window(now);
    let spent = keys::spent_tx(c, id, since)?;
    let state = if over_limit(spent, billing::MINIMUM, limit) {
        KeyLevel::Used
    } else if i128::from(spent) * 5 >= i128::from(limit) * 4 {
        KeyLevel::Low
    } else {
        return Ok(None);
    };
    Ok(Some(KeyLimit {
        level: state,
        buyer,
        label,
        spent,
        limit,
        period,
        period_start: since,
        resets: until.map(|day| day * DAY_MS),
    }))
}

/// Process-local candidates produced when a request is refused before an
/// order exists. A restart loses them; the next refusal adds them again.
pub(super) type Rejection = (String, String, Option<(String, i64)>);

#[derive(Default)]
pub(crate) struct Rejections {
    inner: Mutex<HashSet<Rejection>>,
}

impl Rejections {
    pub(super) fn record_price(&self, buyer: &str, key: &str, model: &str, cap: i64) {
        self.insert(buyer, key, Some((model.into(), cap)));
    }

    pub(crate) fn record(&self, buyer: &str, key: &str) {
        self.insert(buyer, key, None);
    }

    fn insert(&self, buyer: &str, key: &str, price: Option<(String, i64)>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() < MAX_REJECTED {
            guard.insert((buyer.into(), key.into(), price));
        }
    }

    pub(super) fn drain(&self) -> Vec<Rejection> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard).into_iter().collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Start close enough to notice a settlement that raced process startup,
/// without scanning historical orders.
pub(crate) fn initial_cursor_tx(c: &Connection, now: i64) -> Result<i64> {
    let first: Option<i64> = c.query_row(
        "SELECT min(settlement_seq) FROM token_market_orders
             WHERE settlement_seq IS NOT NULL AND started_ms>=?2 AND settled_ms>=?1",
        params![now - 600_000, now - DAY_MS],
        |r| r.get(0),
    )?;
    if let Some(first) = first {
        return Ok(first - 1);
    }
    Ok(c.query_row(
        "SELECT coalesce(max(settlement_seq),0) FROM token_market_orders",
        [],
        |r| r.get(0),
    )?)
}

fn balance_funding_tx(c: &Connection, buyer: &str, kind: &str) -> Result<bool> {
    let previous: Option<String> = c.query_row(
        "SELECT max(created_at) FROM market_notification_outbox
         WHERE recipient_user_id=?1 AND event_kind=?2",
        params![buyer, kind],
        |r| r.get(0),
    )?;
    let Some(previous) = previous else {
        return Ok(true);
    };
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_journal_postings p
         JOIN market_journal_transactions j ON j.id=p.journal_id
         WHERE p.account_kind='wallet_available' AND p.subject_id=?1 AND p.created_at>?2
           AND p.signed_units<0 AND j.source_kind!='hold')",
        params![buyer, previous],
        |r| r.get::<_, bool>(0),
    )?)
}

/// The extra sentence of a balance notice. The notice goes out without it
/// when it cannot be worked out.
fn notice_advice(c: &Connection, buyer: &str, now: i64) -> Option<Value> {
    if crate::market_payments::rentals_paused_tx(c).ok()? {
        return None;
    }
    let email = c.query_row(
        "SELECT email_normalized FROM users WHERE id=?1",
        params![buyer],
        |r| r.get(0),
    );
    let account = Buyer {
        id: buyer.into(),
        email: email.optional().ok()??,
    };
    match share_daily::plan_advice::review(c, &account, now) {
        Ok(advice) => (!advice.is_null()).then_some(advice),
        Err(error) => {
            tracing::warn!(%error, "work out the plan advice for a balance notice");
            None
        }
    }
}

fn balance_notice_tx(
    c: &Connection,
    buyer: &str,
    kind: &str,
    balance: &Balance,
    now: i64,
) -> Result<()> {
    if !balance_funding_tx(c, buyer, kind)? {
        return Ok(());
    }
    let mut payload = json!({
        "availableUnits": balance.available.to_string(),
        "perDayUnits": balance.per_day.to_string(),
    });
    if let Some(hours) = balance_hours(balance) {
        payload["hoursLeft"] = json!(hours);
    }
    if let Some(advice) = notice_advice(c, buyer, now) {
        payload["planAdvice"] = advice;
    }
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        buyer,
        kind,
        "token_balance",
        buyer,
        &format!("{kind}:{buyer}:{}", now.div_euclid(DAY_MS)),
        payload,
        &time(now)?,
    )
}

fn key_notice_tx(c: &Connection, id: &str, key: &KeyLimit, now: i64) -> Result<()> {
    let kind = match key.level {
        KeyLevel::Low => "token_key_limit_low",
        KeyLevel::Used => "token_key_limit_used",
    };
    let mut payload = json!({
        "keyId": id,
        "label": key.label,
        "limitUnits": key.limit.to_string(),
        "limitPeriod": key.period.name(),
        "spentUnits": key.spent.to_string(),
        "periodStart": key.period_start.to_string(),
        "resetsAtMs": key.resets,
    });
    if let Some(sub) = overflow::subscription(c, id)? {
        // Older labels can contain the subscription ID. Snapshot the current subdomain.
        let share: Option<String> = c.query_row(
            "SELECT trim(h.subdomain) FROM share_daily_subscriptions s JOIN shares h ON h.share_id=s.share_id
             WHERE s.id=?1 AND trim(h.subdomain)<>'' AND instr(h.subdomain,'sds_')=0",
            params![sub],
            |r| r.get(0),
        ).optional()?;
        payload["subscriptionId"] = json!(sub);
        if let Some(share) = share {
            payload["share"] = json!(share);
        }
    }
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        &key.buyer,
        kind,
        "token_key",
        id,
        &format!("{kind}:{id}:{}:{}", key.period_start, key.limit),
        payload,
        &time(now)?,
    )
}

// A paused buyer must not hold back the settlement cursor for everyone else.
// Keep just the distinct triggers, never a decision about the buyer's balance or prices.
#[derive(Clone, Default)]
pub(super) struct Candidates {
    keys: BTreeSet<String>,
    paid_since: Option<i64>,
    rejected: BTreeMap<String, BTreeMap<String, i64>>,
}

pub(super) type Pending = BTreeMap<String, Candidates>;

pub(super) fn collect_rejections(pending: &mut Pending, rejected: Vec<Rejection>) {
    for (buyer, key, price) in rejected {
        let candidate = pending.entry(buyer).or_default();
        if let Some((model, cap)) = price {
            candidate
                .rejected
                .entry(key)
                .or_default()
                .insert(model, cap);
        } else {
            candidate.keys.insert(key);
        }
    }
}

pub(super) fn needs_prices(pending: &Pending) -> bool {
    pending.values().any(|v| !v.rejected.is_empty())
}

/// Check one minute's candidates and queue at most the highest current notice
/// for each balance or key. Returns the settlement cursor to commit in memory
/// only after the database transaction commits.
pub(super) fn scan_tx(
    c: &Connection,
    cursor: i64,
    pending: &mut Pending,
    now: i64,
    book: impl FnOnce(&BTreeSet<String>) -> Result<supply::PriceBook>,
) -> Result<i64> {
    let mut prices = price_notices::Batch::default();
    {
        let mut stmt = c.prepare(
            "SELECT DISTINCT buyer,key_id,status='success' AND paid_units>0 AND key_id!='web'
             FROM token_market_orders WHERE settlement_seq>?1 AND trial_value_units IS NULL",
        )?;
        let rows = stmt.query_map(params![cursor], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })?;
        for row in rows {
            let (buyer, key, paid) = row?;
            let candidate = pending.entry(buyer).or_default();
            if paid {
                candidate.paid_since.get_or_insert(cursor);
            }
            candidate.keys.insert(key);
        }
    }
    let next: i64 = c.query_row(
        "SELECT coalesce(max(settlement_seq),?1) FROM token_market_orders WHERE settlement_seq>?1",
        params![cursor],
        |r| r.get(0),
    )?;
    for (buyer, candidate) in std::mem::take(pending) {
        if !billing::buyer_open_tx(c, &buyer).unwrap_or(false) {
            pending.insert(buyer, candidate);
            continue;
        }
        for (key, caps) in candidate.rejected {
            prices.rejected.insert((buyer.clone(), key), caps);
        }
        if let Some(since) = candidate.paid_since {
            prices.paid.insert(buyer.clone(), since);
        }
        if candidate.keys.is_empty() {
            continue;
        }
        let balance = balance_tx(c, &buyer, now)?;
        match balance.level {
            BalanceLevel::Out => {
                if !trial::running(c, &buyer, now)? {
                    balance_notice_tx(c, &buyer, "token_balance_out", &balance, now)?;
                }
                continue;
            }
            BalanceLevel::Low => {
                balance_notice_tx(c, &buyer, "token_balance_low", &balance, now)?;
            }
            BalanceLevel::Ok | BalanceLevel::Busy => {}
        }
        for id in candidate.keys {
            if id == "web" {
                continue;
            }
            if let Some(key) = key_tx(c, &id, now)? {
                key_notice_tx(c, &id, &key, now)?;
            }
        }
    }
    prices.scan_tx(c, now, book)?;
    Ok(next)
}

pub(crate) fn suggested_topup_dollars(available: i64, per_day: i64) -> i64 {
    let needed = i128::from(per_day) * 7 - i128::from(available);
    let dollars = if needed <= 0 {
        1
    } else {
        (needed + i128::from(DOLLAR_UNITS) - 1) / i128::from(DOLLAR_UNITS)
    };
    dollars.clamp(1, 1_000) as i64
}

pub(crate) fn units_usd(units: i64) -> String {
    let sign = if units < 0 { "-" } else { "" };
    let n = i128::from(units).abs();
    let dollars = n / i128::from(DOLLAR_UNITS);
    let micros = (n % i128::from(DOLLAR_UNITS)) * 1_000_000 / i128::from(DOLLAR_UNITS);
    let fraction = format!("{micros:06}");
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() <= 2 {
        format!("{sign}${dollars}.{:0<2}", fraction)
    } else {
        format!("{sign}${dollars}.{fraction}")
    }
}

fn dashboard(state: &ServerState) -> Option<String> {
    let url = reqwest::Url::parse(&state.config.web_origin()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.as_str().trim_end_matches('/').to_owned())
}

fn action_url(state: &ServerState, path: &str) -> (String, bool) {
    if let Some(base) = dashboard(state) {
        (format!("{base}{path}"), true)
    } else {
        (path.to_owned(), false)
    }
}

fn reset_text(ms: i64) -> Option<String> {
    DateTime::from_timestamp_millis(ms).map(|at| at.format("%Y-%m-%d %H:%M UTC").to_string())
}

fn usd_cents(cents: i64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

pub(super) fn busy_message(available: i64, n: i64, zh: bool, url: Option<&str>) -> String {
    let amount = usd_cents(crate::market_common::floor_minor_units(available));
    if zh {
        let action = url.map_or_else(|| "去钱包充值。".to_owned(), |url| format!("充值：{url}"));
        format!(
            "正在运行的 {n} 个请求可能会用完余额（可用 {amount}）。等它们结束后会自动重试，也可以先{action}"
        )
    } else {
        let (requests, finish) = if n == 1 {
            ("request", "it finishes")
        } else {
            ("requests", "they finish")
        };
        let action = url.map_or_else(|| " in the wallet.".to_owned(), |url| format!(": {url}"));
        format!(
            "Your {n} running {requests} may use up your balance ({amount} available). This will retry when {finish}, or top up now{action}"
        )
    }
}

fn needed_message(available: i64, needed: i64, zh: bool, url: Option<&str>) -> String {
    let amount = usd_cents(crate::market_common::floor_minor_units(available));
    let needed = usd_cents(crate::market_common::ceil_minor_units(needed));
    if zh {
        let action = url.map_or_else(
            || "到钱包充值，或调低最大输出 token 数。".to_owned(),
            |url| format!("充值，或调低最大输出 token 数：{url}"),
        );
        format!("余额 {amount} 不够这次请求，至少需要 {needed}。请{action}")
    } else {
        let action = url.map_or_else(
            || "Top up in the wallet, or lower the max output tokens.".to_owned(),
            |url| format!("Top up, or lower the max output tokens: {url}"),
        );
        format!(
            "Your balance of {amount} is too low for this request, which needs at least {needed}. {action}"
        )
    }
}

pub(super) fn voucher_hint(units: i64, zh: bool, url: Option<&str>) -> String {
    let amount = units_usd(units);
    match (zh, url) {
        (true, Some(url)) => format!("你还有 {amount} 卡密没兑换，兑换到余额就能继续：{url}"),
        (true, None) => format!("你还有 {amount} 卡密没兑换，兑换到余额就能继续。"),
        (false, Some(url)) => format!(
            " You also have {amount} in unredeemed vouchers. Redeem them to continue: {url}"
        ),
        (false, None) => format!(
            " You also have {amount} in unredeemed vouchers. Redeem them in the wallet to continue."
        ),
    }
}

pub(super) fn balance_error_message(url: &str, absolute: bool, zh: bool) -> String {
    if zh {
        let target = if absolute {
            format!(" {url} ")
        } else {
            "钱包".into()
        };
        return format!("余额不足 $0.10，Token 请求已停。到{target}充值后重试，Key 不用换。");
    }
    if absolute {
        format!(
            "Token Market requests are stopped: the wallet has less than $0.10 available. Top up at {url} and retry; the API key stays the same."
        )
    } else {
        "Token Market requests are stopped: the wallet has less than $0.10 available. Top up in the wallet and retry; the API key stays the same.".into()
    }
}

pub(super) fn key_error_message(
    period: &str,
    limit: i64,
    spent: i64,
    resets_ms: Option<i64>,
    url: &str,
    absolute: bool,
) -> String {
    let remaining = limit.saturating_sub(spent);
    let limit_text = units_usd(limit);
    let state_text = if remaining > 0 && remaining < billing::MINIMUM {
        format!("has less than $0.10 left of its {limit_text} {period} limit")
    } else if remaining >= billing::MINIMUM {
        format!("does not have enough of its {limit_text} {period} limit left for this request")
    } else {
        format!("has reached its {limit_text} {period} limit")
    };
    let mut text = format!("This API key {state_text}.");
    if let Some(resume) = resets_ms.and_then(reset_text) {
        text.push_str(&format!(" Requests resume {resume}."));
    }
    let action = if period == "total" {
        if absolute {
            format!(" Raise the limit at {url} to continue.")
        } else {
            " Raise the limit in API keys to continue.".into()
        }
    } else if absolute {
        format!(" Raise the limit at {url}")
    } else {
        " Raise the limit in API keys".into()
    };
    text.push_str(&action);
    text
}

pub(crate) fn discount(ppm: i64, zh: bool) -> String {
    match ppm {
        1_000_000 => if zh { "原价" } else { "list price" }.into(),
        n if n > 1_000_000 => {
            let extra = (n - 1_000_000) as f64 / 10_000.;
            if zh {
                format!("溢价 {extra}%")
            } else {
                format!("{extra}% above list")
            }
        }
        n if zh => format!("{} 折", n as f64 / 100_000.),
        n => format!("{}% off", (1_000_000 - n) as f64 / 10_000.),
    }
}

/// Preserve the protocol error and add the next step for its caller.
pub(super) fn request_error(
    state: &ServerState,
    h: &HeaderMap,
    key: &str,
    model: &str,
    error: AppError,
) -> AppError {
    let AppError::Coded {
        status,
        code,
        message,
        mut details,
    } = error
    else {
        return error;
    };
    match code {
        keys::BUSY => keys::busy(
            details["runningOrders"].as_i64().unwrap_or_default(),
            crate::proxy::chinese(h.get(axum::http::header::ACCEPT_LANGUAGE)),
        ),
        trial::BUSY => trial::busy(crate::proxy::chinese(
            h.get(axum::http::header::ACCEPT_LANGUAGE),
        )),
        "token_market_price_limit" => {
            let zh = crate::proxy::chinese(h.get(axum::http::header::ACCEPT_LANGUAGE));
            let cap = discount(
                details["maxCoefficientPpm"].as_i64().unwrap_or_default(),
                zh,
            );
            let low = discount(
                details["lowestCoefficientPpm"].as_i64().unwrap_or_default(),
                zh,
            );
            let (url, _) = action_url(
                state,
                &format!("/token-market/?view=keys&edit={key}&focus=price"),
            );
            details["keysUrl"] = json!(url);
            let message = if zh {
                format!(
                    "这把 Key 的最高价格是 {cap}，{model} 现在最低 {low}。到 {url} 提高上限，或换一个模型。"
                )
            } else {
                format!(
                    "This API key's price cap is {cap}. The lowest price for {model} is now {low}. Raise the cap at {url} or choose another model."
                )
            };
            AppError::Coded {
                status,
                code,
                message,
                details,
            }
        }
        billing::BALANCE_BUSY | "token_market_balance_low" => {
            let (url, absolute) = action_url(state, "/account/wallet/");
            details["topupUrl"] = json!(url);
            let zh = crate::proxy::chinese(h.get(axum::http::header::ACCEPT_LANGUAGE));
            let available = details["availableUnits"].as_i64().unwrap_or_default();
            let needed = details["neededUnits"].as_i64().unwrap_or_default();
            let topup = absolute.then_some(url.as_str());
            let mut message = match (details["trial"].as_str(), zh) {
                _ if code == billing::BALANCE_BUSY => busy_message(available, details["runningOrders"].as_i64().unwrap_or_default(), zh, topup),
                _ if needed > billing::MINIMUM => needed_message(available, needed, zh, topup),
                (Some("used"), true) => "免费试用已用完。充值后继续用，Key 和配置都不用改。".into(),
                (Some("used"), false) => {
                    "Your free trial is used up. Top up to continue with the same key and settings."
                        .into()
                }
                (Some("none_available"), true) => {
                    "这个模型现在没有卖家提供免费试用。可以换标有「可试用」的模型，或充值 $0.10 以上继续用。".into()
                }
                (Some("none_available"), false) => {
                    "No seller offers a free trial for this model right now. Try a model marked “Free trial”, or top up $0.10 to continue."
                        .into()
                }
                _ if details["trialSearchExcluded"] == true => if zh {
                    "免费试用不含联网搜索。充值 $0.10 以上就能继续用。"
                } else {
                    "The free trial excludes web search. Top up at least $0.10 to continue."
                }
                .into(),
                _ => balance_error_message(&url, absolute, zh),
            };
            if let Some(units) = details["redeemableVoucherUnits"]
                .as_i64()
                .filter(|n| *n > 0)
            {
                if zh && topup.is_some_and(|url| message.ends_with(url)) {
                    message.push(' ');
                }
                let (redeem, absolute) = action_url(state, "/account/wallet/?task=redeem");
                message.push_str(&voucher_hint(units, zh, absolute.then_some(&redeem)));
                details["redeemUrl"] = json!(redeem);
            }
            AppError::Coded {
                status,
                code,
                message,
                details,
            }
        }
        "token_market_key_limit" => {
            let period = match details["limitPeriod"].as_str() {
                Some("day") => "daily",
                Some("month") => "monthly",
                _ => "total",
            };
            let limit = details["limitUnits"]
                .as_str()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or_default();
            let spent = details["spentUnits"]
                .as_str()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or_default();
            let (url, absolute) = action_url(state, "/token-market/?view=keys");
            details["manageUrl"] = json!(url);
            let resets_ms = details["resetsAtMs"].as_i64();
            let text = key_error_message(period, limit, spent, resets_ms, &url, absolute);
            AppError::Coded {
                status,
                code,
                message: text,
                details,
            }
        }
        _ => AppError::Coded {
            status,
            code,
            message,
            details,
        },
    }
}

/// The Share that would have been cheaper for the buyer's own recent usage.
pub(super) async fn plan_advice(
    State(state): State<ServerState>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    let u = control::reader(&state, &h, false).await?;
    let buyer = Buyer {
        id: u.user_id,
        email: u.email,
    };
    let c = state.store.conn.lock().await;
    let advice = share_daily::plan_advice::review(&c, &buyer, now())?;
    Ok(Json(json!({ "advice": advice })))
}

pub(crate) async fn me(State(state): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    let u = control::reader(&state, &h, false).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let balance = balance_tx(&c, &u.user_id, ts)?;
    let trial = if balance.level == BalanceLevel::Out {
        trial::summary(&c, &u.user_id, ts)?
    } else {
        Value::Null
    };
    Ok(Json(json!({
        "paused": buyer_pause_tx(&c, &u.user_id)?,
        "trial":trial,
        "redeemableVoucherUnits":crate::market_vouchers::redeemable_units_tx(&c, &u.user_id).to_string(),
        "level": balance.level.as_str(),
        "availableUnits": balance.available.to_string(),
        "perDayUnits": balance.per_day.to_string(),
        "hoursLeft": balance_hours(&balance),
    })))
}

pub(crate) fn notice_balance_current_tx(
    c: &Connection,
    buyer: &str,
    kind: &str,
    now_ms: i64,
) -> Result<bool> {
    let expected = match kind {
        "token_balance_low" => BalanceLevel::Low,
        "token_balance_out" => BalanceLevel::Out,
        _ => return Ok(false),
    };
    // A failed settings read also affects the trial check. Only a confirmed
    // running trial supersedes an otherwise current balance notice.
    Ok(balance_tx(c, buyer, now_ms)?.level == expected
        && (expected != BalanceLevel::Out || !trial::running(c, buyer, now_ms).unwrap_or(false)))
}

/// The bell compares UTC period boundaries without loading spend for each key.
pub(crate) fn notice_period_start(period: &str, now_ms: i64) -> Option<i64> {
    let period = match period {
        "day" => keys::Period::Day,
        "month" => keys::Period::Month,
        "total" => keys::Period::Total,
        _ => return None,
    };
    Some(period.window(now_ms).0)
}

pub(crate) fn notice_key_current_tx(
    c: &Connection,
    item_kind: &str,
    id: &str,
    limit_units: Option<&str>,
    period_start: Option<&str>,
    now_ms: i64,
) -> Result<bool> {
    let expected = match item_kind {
        "token_key_limit_low" => KeyLevel::Low,
        "token_key_limit_used" => KeyLevel::Used,
        _ => return Ok(false),
    };
    let (Some(limit_units), Some(period_start)) = (limit_units, period_start) else {
        return Ok(false);
    };
    let (Ok(limit_units), Ok(period_start)) =
        (limit_units.parse::<i64>(), period_start.parse::<i64>())
    else {
        return Ok(false);
    };
    let Some(key) = key_tx(c, id, now_ms)? else {
        return Ok(false);
    };
    Ok(key.level == expected && key.limit == limit_units && key.period_start == period_start)
}
