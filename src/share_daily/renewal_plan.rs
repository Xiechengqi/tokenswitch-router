//! Project upcoming debits without reserving money. Only the buyer sees this plan.
use super::*;
use crate::{
    market_reconcile::FinanceScope,
    market_todos::{Holds, List, Todo},
};

pub(super) struct Due {
    pub sub: Sub,
    subdomain: Option<String>,
    pub at: i64,
    pub amount: i64,
    pub cumulative: i64,
    pub available: i64,
}

impl Due {
    fn covered(&self) -> bool {
        self.cumulative <= self.available
    }

    pub fn shortfall(&self) -> i64 {
        self.cumulative.saturating_sub(self.available).max(0)
    }
}

pub(crate) enum Source {
    Daily(usize),
    Monthly { contract: String, client: bool },
}

pub(crate) struct Charge {
    pub source: Source,
    pub at: DateTime<Utc>,
    pub amount: i64,
    /// Signed and cumulative so a shortfall is never counted twice.
    pub remaining: i64,
}

pub(crate) struct Plan {
    daily: Vec<Due>,
    pub charges: Vec<Charge>,
    available: i64,
    remaining: i64,
}

impl Plan {
    pub fn daily_target(&self, index: usize) -> (&str, Option<&str>) {
        let d = &self.daily[index];
        (&d.sub.id, d.subdomain.as_deref())
    }

    pub(super) fn get(&self, id: &str) -> Option<&Due> {
        self.daily.iter().find(|d| d.sub.id == id)
    }

    fn first_shortfall(&self) -> Option<i64> {
        self.charges
            .iter()
            .find(|d| d.remaining < 0)
            .map(|d| d.at.timestamp_millis())
    }

    fn shortfall(&self) -> i64 {
        self.remaining.saturating_neg().max(0)
    }

    pub fn totals(&self) -> Value {
        json!({
            "totalUnits": units(self.charges.iter().map(|d| d.amount).sum()),
            "firstShortfallMs": self.first_shortfall(),
            "shortfallUnits": units(self.shortfall()),
        })
    }

    /// Only the Share page also offers to recover already paused subscriptions.
    pub(super) fn summary(&self) -> Value {
        let paused = self.daily.iter().filter(|d| d.sub.status == "renewing");
        let paused_units = paused.clone().map(|d| d.amount).sum::<i64>();
        if self.charges.is_empty() && paused_units == 0 {
            return Value::Null;
        }
        let client = self
            .charges
            .iter()
            .filter(|d| matches!(d.source, Source::Monthly { client: true, .. }));
        let mut summary = self.totals();
        summary["clientUnits"] = units(client.map(|d| d.amount).sum()).into();
        summary["availableUnits"] = units(self.available).into();
        summary["pausedCount"] = paused.count().into();
        summary["pausedUnits"] = units(paused_units).into();
        if paused_units > 0 {
            summary["shortfallUnits"] =
                units(paused_units.saturating_sub(self.remaining).max(0)).into();
        }
        summary
    }
}

fn add(total: i64, amount: i64) -> Result<i64> {
    total
        .checked_add(amount)
        .ok_or_else(|| AppError::Internal("renewal total overflow".into()))
}

fn instant(ms: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
        .ok_or_else(|| AppError::Internal("invalid renewal date".into()))
}

/// 31 days, so a Client rented a minute ago already shows its next charge.
pub(crate) fn next_month(c: &Connection, buyer: &str, ts: i64) -> Result<Plan> {
    plan(c, buyer, ts, ts + 31 * DAY_MS, None)
}

/// Monthly claims already have funding priority and contract ID order. At
/// the same instant they precede daily renewals, just as in orders::funding.
pub(crate) fn plan(
    c: &Connection,
    buyer: &str,
    ts: i64,
    through: i64,
    preview: Option<&str>,
) -> Result<Plan> {
    project(c, buyer, ts, through, preview, None)
}

/// The notification center needs the same ordered debits, plus the locked
/// offers excluded from those debits until the buyer accepts them.
pub(crate) fn todos(
    c: &Connection,
    buyer: &str,
    ts: i64,
    holds: &Holds,
    list: &mut List,
) -> Result<()> {
    project(c, buyer, ts, ts + WEEK_MS, None, Some((holds, list)))?;
    Ok(())
}

fn project(
    c: &Connection,
    buyer: &str,
    ts: i64,
    through: i64,
    preview: Option<&str>,
    mut bell: Option<(&Holds, &mut List)>,
) -> Result<Plan> {
    use crate::market_platform_contracts::{due_funding_claims_tx, suspension_deadline};
    use crate::share_market::rentals::RENEWAL_BLOCKED;
    use FinanceScope::*;
    let holds = bell.as_ref().map_or(&Holds::Clear, |b| b.0);
    let safe = holds.safe(User("?1"));
    let mut recovery: Option<i64> = None;
    let mut lease_count = 0;
    let now = instant(ts)?;
    let available = crate::market_wallet::wallet_snapshot_tx(c, buyer)?.available_units;
    let mut charges = Vec::new();
    let mut committed = 0;
    let claims = due_funding_claims_tx(c, buyer, instant(through.max(ts))?)?;
    let mut contracts = std::collections::HashMap::new();
    if !claims.is_empty() {
        let sql = format!("SELECT rental.id,{RENEWAL_BLOCKED},CASE WHEN rental.status='suspended'
                AND rental.paid_started_at IS NOT NULL AND rental.suspension_cause IS NOT 'finance_hold'
                THEN rental.suspended_at END,
                ({safe} AND {} AND {}), rental.product_kind
            FROM market_platform_contracts rental WHERE rental.buyer_user_id=?1
              AND rental.status IN ('active','trialing','suspended','ending')",
            holds.safe(Provider("rental.provider_user_id")),holds.safe(Contract("rental.id")));
        for (id, blocked, suspended, allowed, product) in rows(c, &sql, params![buyer], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            contracts.insert(id, (blocked, suspended, allowed, product));
        }
    }
    for claim in claims {
        let Some((blocked, suspended, true, product)) = contracts.remove(&claim.contract_id) else {
            continue;
        };
        if claim.due_at <= now {
            committed = add(committed, claim.amount_units)?;
            if bell.is_some()
                && committed > available
                && let Some(at) = suspended
            {
                let since = DateTime::parse_from_rfc3339(&at)
                    .map_err(|_| AppError::Internal("invalid suspension time".into()))?;
                let by = suspension_deadline(&product, since.to_utc()).timestamp_millis();
                if by > ts {
                    recovery = Some(recovery.map_or(by, |prior| prior.min(by)));
                    lease_count += 1;
                }
            }
        } else if let Some(product) = claim.monthly_product {
            let client = product == "client_host";
            if !client && blocked {
                continue;
            }
            charges.push(Charge {
                source: Source::Monthly {
                    contract: claim.contract_id,
                    client,
                },
                at: claim.due_at,
                amount: claim.amount_units,
                remaining: 0,
            });
        }
    }
    let provider_safe = holds.safe(Provider("d.provider_user_id"));
    let waiting_reason = renewal::waiting_reason_sql("d.id");
    let subs = rows(
        c,
        &format!(
            "SELECT d.*,h.subdomain,o.*, ({safe} AND {provider_safe}),
              CASE WHEN d.status='renewing' THEN
                ({waiting_reason})='balance'
                AND NOT EXISTS(SELECT 1 FROM share_daily_lots WHERE subscription_id=d.id AND {OPEN_LOT})
              END FROM
             (SELECT {SUB} FROM share_daily_subscriptions WHERE buyer_user_id=?1 AND kind='paid'
              AND status IN ('active','renewing') AND period_first_day+period_days<=?2) d
             JOIN (SELECT {OFFER} FROM share_daily_offers) o ON o.id=d.offer_id
             LEFT JOIN shares h ON h.share_id=d.share_id
             ORDER BY d.period_first_day+d.period_days,d.id"
        ),
        params![buyer, day_of(through)],
        |r| {
            Ok((
                sub_row(r)?,
                r.get::<_, Option<String>>(36)?,
                offer_at(r, 37)?,
                r.get::<_, bool>(55)?,
                r.get::<_, Option<bool>>(56)?.unwrap_or(false),
            ))
        },
    )?;
    let mut daily = Vec::new();
    let mut waiting = committed;
    let mut unconfirmed = None;
    for (s, subdomain, o, allowed, paused) in subs {
        let at = renewal::end_ms(&s);
        if s.status == "active" && at <= ts {
            continue;
        }
        if renewal::stopped(&s, &o).is_some() {
            continue;
        }
        // The worker persists observed changes (including its grace clocks).
        // Polling must not read live capabilities or request logs per subscription.
        let content = if bell.is_some() {
            content_notices::stored(&s)?
        } else {
            content_notices::current(c, &s, ts)?
        };
        let amount = s.renewal_amount(&o);
        if let Some((_, list)) = &mut bell
            && s.status == "active"
            && renewal::needs_confirmation(&s, &o, &content)
        {
            let mut item = Todo::new(
                "daily_confirm",
                "share",
                s.id,
                subdomain.unwrap_or_default(),
            );
            item.deadline_ms = Some(at);
            item.amount_units = Some(units(amount));
            list.push(item);
            continue;
        }
        if !allowed {
            continue;
        }
        let confirm = renewal::consent_refusal(&s, &o, &content).is_some();
        if confirm && preview != Some(&s.id) {
            continue;
        }
        if s.status == "renewing" {
            if !paused || bell.is_some() && s.deadline.is_none_or(|by| by <= ts) {
                continue;
            }
            waiting = add(waiting, amount)?;
        } else {
            if confirm {
                unconfirmed = Some(daily.len());
            }
            // Reuse the subscription and its locked quote for the projection.
            // Only the first debit is actionable on the subscription card.
            let mut when = at;
            loop {
                charges.push(Charge {
                    source: Source::Daily(daily.len()),
                    at: instant(when)?,
                    amount,
                    remaining: 0,
                });
                if confirm || s.next_days != WEEK_DAYS {
                    break;
                }
                when += s.next_days * DAY_MS;
                if when > through {
                    break;
                }
            }
        }
        daily.push(Due {
            sub: s,
            subdomain,
            at,
            amount,
            cumulative: waiting,
            available,
        });
    }
    // A repeated charge can coincide with another subscription's first one.
    // Preserve monthly funding priority and order daily ties by subscription.
    charges.sort_by(|a, b| {
        a.at.cmp(&b.at).then_with(|| match (&a.source, &b.source) {
            (Source::Daily(i), Source::Daily(j)) => daily[*i].sub.id.cmp(&daily[*j].sub.id),
            (Source::Daily(_), _) => std::cmp::Ordering::Greater,
            (_, Source::Daily(_)) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Equal,
        })
    });
    let mut needed = if bell.is_some() { waiting } else { committed };
    for d in &mut charges {
        let total = add(needed, d.amount)?;
        if let Source::Daily(i) = d.source {
            if daily[i].at == d.at.timestamp_millis() {
                daily[i].cumulative = total;
            }
            // A price preview must not consume another subscription's funds.
            if Some(i) == unconfirmed {
                continue;
            }
        }
        needed = total;
        d.remaining = available.saturating_sub(needed);
    }
    if let Some(index) = unconfirmed {
        charges.retain(|d| !matches!(d.source, Source::Daily(i) if i == index));
    }
    let plan = Plan {
        daily,
        charges,
        available,
        remaining: available.saturating_sub(needed),
    };
    if let Some((_, list)) = bell {
        let paused = plan
            .daily
            .iter()
            .filter(|d| d.sub.status == "renewing" && !d.covered());
        let due = paused
            .clone()
            .filter_map(|d| d.sub.deadline)
            .chain(recovery)
            .chain(plan.first_shortfall())
            .min();
        if let Some(by) = due {
            let short = plan.charges.iter().filter(|d| d.remaining < 0);
            let daily = paused.clone().next().is_some()
                || short.clone().any(|d| matches!(d.source, Source::Daily(_)));
            let mut item = Todo::new(
                if daily { "daily_short" } else { "lease_short" },
                "wallet",
                "upcoming".into(),
                String::new(),
            );
            item.count = Some(lease_count + (short.count() + paused.count()) as i64);
            item.deadline_ms = Some(by);
            item.amount_units = Some(units(plan.shortfall()));
            list.push(item);
        }
    }
    Ok(plan)
}

const SHORT: &str = "share_daily_renewal_short";

/// Every period ends at UTC midnight. A batch key contains each |subscription:period|.
pub(super) fn short_buyers(c: &Connection, ts: i64) -> Result<Vec<String>> {
    use crate::market_reconcile::{ensure_finance_scopes_safe_tx, is_finance_hold};
    if let Err(error) = ensure_finance_scopes_safe_tx(c, &[]) {
        return if is_finance_hold(&error) {
            Ok(Vec::new())
        } else {
            Err(error)
        };
    }
    rows(
        c,
        "SELECT DISTINCT s.buyer_user_id FROM share_daily_subscriptions s
         JOIN share_daily_offers o ON o.id=s.offer_id
         WHERE s.status='active' AND s.period_first_day+s.period_days=?1 AND s.kind='paid'
           AND COALESCE(s.next_daily_usd,s.current_daily_usd)>0 AND s.seller_declined=0
           AND o.status!='closed' AND s.renewal_rate_milli IS NOT NULL
           AND (o.allow_seven_days=1 OR s.next_period_days!=7)
           AND (s.renewal_confirmed=1 OR s.renewal_rate_milli<=s.locked_rate_milli)
           AND NOT EXISTS (SELECT 1 FROM market_notification_outbox m
               WHERE m.recipient_user_id=s.buyer_user_id AND m.event_kind=?2
                 AND instr(m.dedupe_key,'|'||s.id||':'||s.period_seq||'|')>0)",
        params![day_of(ts) + 1, SHORT],
        |r| r.get(0),
    )
}

pub(super) fn remind(c: &Connection, buyer: &str, ts: i64) -> Result<()> {
    let plan = plan(c, buyer, ts, ts + DAY_MS, None)?;
    let mut key = String::from("|");
    let mut batch = Vec::new();
    for d in &plan.daily {
        let s = &d.sub;
        if s.status != "active" || s.renewal_rate.is_none() || d.covered() {
            continue;
        }
        let part = format!("{}:{}|", s.id, s.seq);
        if renewal::finance_held(c, s)?
            || exists(
                c,
                "SELECT EXISTS(SELECT 1 FROM market_notification_outbox
             WHERE recipient_user_id=?1 AND event_kind=?2 AND instr(dedupe_key,?3)>0)",
                params![buyer, SHORT, format!("|{part}")],
            )?
        {
            continue;
        }
        key.push_str(&part);
        batch.push(d);
    }
    let Some(first) = batch.first() else {
        return Ok(());
    };
    // Each gap already includes all earlier charges. Never add gaps together.
    let last = batch.last().unwrap();
    notify(
        c,
        "buyer",
        buyer,
        SHORT,
        &first.sub,
        &key,
        json!({"atMs": first.at, "periodSeq": first.sub.seq, "count": batch.len(),
               "shortfallUnits": units(last.shortfall())}),
        ts,
    )
}

/// Feeds keep historical receipts. Drop only the advice when the buyer has
/// changed the plan. Delivery also rejects obsolete charges in current_tx.
pub(crate) fn filter_fit_tx(c: &Connection, buyer: &str, p: &mut Value) -> Result<()> {
    if p["fit"].is_object() && !exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions s JOIN share_daily_offers o ON o.id=s.offer_id
         WHERE s.id=?1 AND s.buyer_user_id=?2 AND s.period_seq=?3 AND s.status='active'
         AND s.seller_declined=0 AND o.status!='closed' AND coalesce(s.next_daily_usd,s.current_daily_usd)=?4)",
        params![p["subscriptionId"].as_str(), buyer, p["periodSeq"].as_i64(), p["dailyUsd"].as_i64()],
    )? {
        p["fit"].take();
    }
    Ok(())
}

/// Recheck before each channel, including retries after a top-up or a hold.
pub(crate) fn current_tx(
    c: &Connection,
    buyer: &str,
    kind: &str,
    p: &Value,
    ts: i64,
) -> Result<bool> {
    let Some(id) = p["subscriptionId"].as_str() else {
        return Ok(false);
    };
    let s = sub(c, id)?;
    if kind == "share_daily_paused" && p["waitingStart"] == true {
        return starts::buyer_current(c, &s, buyer, p, ts);
    }
    if s.buyer != buyer || p["periodSeq"] != s.seq {
        return Ok(false);
    }
    let held = renewal::finance_held(c, &s)?;
    let paused = kind == "share_daily_paused";
    if paused {
        let reason = renewal::waiting_reason(c, &s)?;
        if reason.as_deref() != p["reason"].as_str()
            || held != (p["reason"] == "finance_hold")
            || open_lot(c, id)?.is_some()
            || s.deadline.is_some_and(|end| end <= ts)
        {
            return Ok(false);
        }
        if p["reason"] != "balance" {
            return Ok(true);
        }
    } else if s.status != "active"
        || p["atMs"] != renewal::end_ms(&s)
        || renewal::end_ms(&s) <= ts
        || held != (p["financeHold"] == true)
        || (kind == "share_daily_renewal" && {
            let current = content_notices::current(c, &s, ts)?;
            let changes = current.changes(false);
            changes
                .iter()
                .any(|d| !current.visible(d, p["observedMs"].as_i64().unwrap_or(ts)))
                || (p["confirm"] == true
                    && s.confirmed
                    && p["termChanged"] != true
                    && !current.needs_consent(&s))
                || (p["termChanged"] == true)
                    != (s.next_days != s.renewal_days(&offer(c, &s.offer)?))
                || (p["changes"] != json!(changes)
                    && !(p["changes"].is_null() && changes.is_empty()))
        })
    {
        return Ok(false);
    }
    let plan = plan(
        c,
        buyer,
        ts,
        renewal::end_ms(&s).max(ts),
        (p["confirm"] == true).then_some(id),
    )?;
    let Some(due) = plan.get(id) else {
        return Ok(false);
    };
    // The buyer may be spending or topping up right now, so the exact amount
    // moves between the scan and the delivery. Only the advice must still hold.
    if kind == SHORT {
        let key = p["notificationEventKey"].as_str().unwrap_or_default();
        for d in plan.daily.iter().filter(|d| d.at == due.at && !d.covered()) {
            if key.contains(&format!("|{}:{}|", d.sub.id, d.sub.seq))
                && !renewal::finance_held(c, &d.sub)?
            {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    Ok(p["amountUnits"] == units(due.amount)
        && (held || (p["shortfallUnits"] == "0") == due.covered()))
}
