//! One durable, idempotent wallet obligation per logical request. All *_tx
//! functions must be called under an IMMEDIATE transaction. No network IO here.
use super::*;
use crate::{
    market_reconcile::{FinanceScope, ensure_finance_scopes_safe_tx},
    market_wallet::{self as wallet, Posting},
    share_value_pricing::ValueTokens,
};
use pricing::Terms;

pub(super) const MINIMUM: i64 = 10 * crate::market_common::MONEY_UNITS_PER_MINOR;
const MATURITY_MS: i64 = 7 * 86_400_000;
/// Legacy contracts alone used a daily threshold for charging disconnects.
const FREE_DROPS: i64 = 10;
pub(super) const OPEN_CLAIMS: i64 = 5;

/// What this request can plausibly use, fixed before a seller sees it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Bounds {
    pub input_estimate: u64,
    pub input_cap: u64,
    pub output_cap: u64,
}

impl Bounds {
    /// The Router's own count: the input fixed at admission, and the output
    /// it forwarded.
    pub(super) fn estimate(&self, output: u64) -> ValueTokens {
        ValueTokens {
            fresh_input: self.input_estimate,
            output: output.min(self.output_cap),
            ..Default::default()
        }
    }
    pub(super) fn admit(&self, t: &ValueTokens) -> bool {
        let input = [
            t.fresh_input,
            t.cache_read,
            t.cache_write5m,
            t.cache_write1h,
            t.cache_write_unknown,
        ]
        .into_iter()
        .try_fold(0u64, |sum, n| sum.checked_add(n));
        input.is_some_and(|n| n <= self.input_cap) && t.output <= self.output_cap
    }
}

pub(super) fn bounds_tx(c: &Connection, id: &str) -> Result<Bounds> {
    Ok(c.query_row(
        "SELECT input_estimate,input_cap,output_cap FROM token_market_orders WHERE id=?1",
        params![id],
        |r| {
            Ok(Bounds {
                input_estimate: r.get(0)?,
                input_cap: r.get(1)?,
                output_cap: r.get(2)?,
            })
        },
    )?)
}

/// A stopped generation has no receipt. Price what was sent both ways.
fn estimate_units(t: &Terms, tokens: &ValueTokens) -> i64 {
    t.units(tokens, 0).map(|x| x.0).unwrap_or_default()
}

/// The least this request is likely to cost. Its output is not known yet, so
/// the final charge can be higher.
pub(super) fn reserve(t: &Terms, bounds: &Bounds) -> Result<i64> {
    let input = ValueTokens {
        fresh_input: bounds.input_estimate,
        ..Default::default()
    };
    Ok(t.units(&input, 0)?.0.max(MINIMUM))
}

pub(super) struct Purchase<'a> {
    pub api: Api,
    pub buyer: &'a str,
    pub key: &'a str,
    pub idem: &'a str,
    pub hash: &'a str,
    pub model: &'a str,
    pub terms: &'a Terms,
    pub deadline: i64,
    pub bounds: Bounds,
}

pub(super) fn replay_tx(
    c: &Connection,
    buyer: &str,
    idem: &str,
    hash: &str,
) -> Result<Option<Value>> {
    let existing=c.query_row("SELECT id,request_hash,status,paid_units FROM token_market_orders WHERE buyer=?1 AND idem=?2",
        params![buyer,idem],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?))).optional()?;
    match existing {
        Some((_, h, _, _)) if hash != h => Err(AppError::coded_conflict(
            "idempotency_conflict",
            "Idempotency key already used for a different request",
            json!({}),
        )),
        Some((id, _, status, paid)) => Ok(Some(
            json!({"orderId":id,"status":status,"paidUnits":paid.to_string(),"replayed":true}),
        )),
        None => Ok(None),
    }
}

/// Apply the same buyer suspension and reconciliation gates to every
/// dispatch. A replacement reuses the original hold, not its permission.
pub(super) fn require_buyer_tx(c: &Connection, buyer: &str) -> Result<()> {
    let open: bool = c.query_row(
        "SELECT s.enabled AND NOT f.new_orders_paused AND NOT EXISTS(
        SELECT 1 FROM token_market_blocks WHERE kind='buyer' AND subject=?1)
        FROM token_market_settings s, market_finance_control f WHERE s.id=1 AND f.id=1",
        params![buyer],
        |r| r.get(0),
    )?;
    if !open {
        return Err(inactive());
    }
    ensure_finance_scopes_safe_tx(c, &[FinanceScope::User(buyer)])
}

#[cfg(test)]
pub(super) fn begin_tx(c: &Connection, p: &Purchase<'_>, now: i64) -> Result<String> {
    begin_with_ceiling_tx(c, p, now, None)
}
pub(super) fn begin_with_ceiling_tx(
    c: &Connection,
    p: &Purchase<'_>,
    now: i64,
    initial_cap: Option<i64>,
) -> Result<String> {
    let cap = if p.key == "web" {
        None
    } else {
        let live: Option<i64> = c
            .query_row(
                "SELECT max_coefficient_ppm FROM token_market_keys WHERE id=?1",
                params![p.key],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        initial_cap.into_iter().chain(live).min()
    };
    require_buyer_tx(c, p.buyer)?;
    let snapshot = wallet::wallet_snapshot_tx(c, p.buyer)?;
    if snapshot.available_units < MINIMUM {
        let busy=snapshot.posted_units>=MINIMUM && c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_orders WHERE buyer=?1 AND settlement_seq IS NULL)",params![p.buyer],|r|r.get::<_,bool>(0))?;
        if busy {
            return Err(AppError::RateLimited {
                message: "Balance reserved for in-flight orders".into(),
                retry_after_secs: 1,
            });
        }
        return Err(AppError::Coded {
            status: axum::http::StatusCode::PAYMENT_REQUIRED,
            code: "token_market_balance_low",
            message: "Token Market requires at least $0.10 in available balance".into(),
            details: json!({"minimumUnits":MINIMUM,"availableUnits":snapshot.available_units}),
        });
    }
    let id = format!("tm_{}", Uuid::new_v4().simple());
    let hold = wallet::reserve_wallet_tx(
        c,
        p.buyer,
        "token_order",
        &id,
        "generation",
        MINIMUM,
        None,
        &time(now)?,
    )?;
    c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
        input_estimate,input_cap,output_cap,reserve_units,status,max_coefficient_ppm,api) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'active',?15,?16)",
        params![id,p.buyer,p.key,p.idem,p.hash,p.model,encode(p.terms)?,hold,now,p.deadline,
            p.bounds.input_estimate,p.bounds.input_cap,p.bounds.output_cap,reserve(p.terms, &p.bounds)?,cap,p.api.id()])?;
    Ok(id)
}

/// Rank and reserve against exactly the same order-specific quote.
pub(super) struct Rates {
    current: Option<String>,
    frozen: i64,
    pub cap: Option<i64>,
}
impl Rates {
    pub fn read(c: &Connection, order: &str) -> Result<Self> {
        Ok(c.query_row("SELECT o.supplier,json_extract(o.terms_json,'$.coefficientPpm'),o.max_coefficient_ppm,k.max_coefficient_ppm
          FROM token_market_orders o LEFT JOIN token_market_keys k ON k.id=o.key_id WHERE o.id=?1",
          params![order],|r|Ok(Self{current:r.get(0)?,frozen:r.get(1)?,cap:r.get::<_,Option<i64>>(2)?.into_iter().chain(r.get::<_,Option<i64>>(3)?).min()}))?)
    }
    pub fn effective(&self, supplier: &str, live: i64) -> i64 {
        if self.current.as_deref() == Some(supplier) {
            self.frozen
        } else {
            live
        }
    }
    pub fn check(&self, rate: i64) -> Result<()> {
        require_price(self.cap, rate)
    }
}

pub(super) fn require_price(cap: Option<i64>, rate: i64) -> Result<()> {
    if cap.is_some_and(|cap| rate > cap) {
        return Err(AppError::Coded {
            status: axum::http::StatusCode::FORBIDDEN,
            code: "token_market_price_limit",
            message: "No available supplier within this API key's maximum price multiplier".into(),
            details: json!({"maxCoefficientPpm":cap}),
        });
    }
    Ok(())
}
/// Quote the actual supplier before taking a probe or changing the order.
/// A retry may cost more than the original reservation. Replacing it must
/// fit alongside every *other* open order for this key, even on retries.
pub(super) fn quote_tx(
    c: &Connection,
    id: &str,
    prices: &Rates,
    supplier: &str,
    coefficient_ppm: i64,
    now: i64,
) -> Result<(String, i64)> {
    prices.check(prices.effective(supplier, coefficient_ppm))?;
    let (current, raw, buyer, key, held): (Option<String>, String, String, String, i64) = c.query_row(
        "SELECT supplier,terms_json,buyer,key_id,reserve_units FROM token_market_orders WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    // Same supplier, same frozen terms, even if its catalog changed.
    let quote = if current.as_deref() == Some(supplier) {
        (raw, held)
    } else {
        let mut terms: Terms = decode(&raw)?;
        terms.coefficient_ppm = coefficient_ppm;
        let reserved = reserve(&terms, &bounds_tx(c, id)?)?;
        (encode(&terms)?, reserved)
    };
    if key != "web" {
        let rules = keys::usable_tx(c, &key, now)?;
        keys::admit_tx(c, &buyer, &key, &rules, quote.1, now, Some(id))?;
    }
    Ok(quote)
}

fn carry_tx(c: &Connection, subject: &str) -> Result<i64> {
    Ok(c.query_row(
        "SELECT numerator FROM token_market_carry WHERE subject=?1",
        params![subject],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or_default())
}
fn write_carry_tx(c: &Connection, subject: &str, n: i64) -> Result<()> {
    c.execute("INSERT INTO token_market_carry VALUES(?1,?2) ON CONFLICT(subject) DO UPDATE SET numerator=excluded.numerator",params![subject,n])?;
    Ok(())
}

/// A new order accepts and settles a stop atomically. Only legacy orders
/// retain the previous reference floor when stopped during an upgrade.
/// Ordinary network closes never call this function. An API key reaches only
/// its own orders; the signed-in buyer (`None`) reaches all of them.
pub(super) fn cancel_tx(
    c: &Connection,
    buyer: &str,
    key: Option<&str>,
    id: &str,
    now: i64,
) -> Result<bool> {
    let (status,cancelled,deadline):(String,bool,i64)=c.query_row(
        "SELECT status,cancel_ms IS NOT NULL,deadline_ms FROM token_market_orders WHERE id=?1 AND buyer=?2 AND (?3 IS NULL OR key_id=?3)",
        params![id,buyer,key],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or_else(||AppError::NotFound("order not found".into()))?;
    if status != "active" {
        // A legacy cancellation could lose to a complete response. V2
        // accepts and settles in one commit, even for a zero-cost stop.
        return Ok(status == "buyer_cancelled" || (cancelled && evidence::stop_v2(c, id)?));
    }
    if now >= deadline {
        return Ok(false);
    }
    if cancelled {
        return Ok(true);
    }
    if evidence::stop_v2(c, id)? {
        return stops::accept(c, id, now);
    }
    c.execute(
        "UPDATE token_market_orders AS o SET cancel_ms=?3,reference_id=(
        SELECT h.id FROM token_market_orders h WHERE h.buyer=o.buyer AND h.key_id=o.key_id AND h.model=o.model AND h.api=o.api
        AND h.supplier=o.supplier
        AND (h.supplier<>'codex' OR (h.started_ms>=(SELECT started_ms FROM token_market_source_epoch))=(o.started_ms>=(SELECT started_ms FROM token_market_source_epoch)))
        AND json_extract(h.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')
          = json_extract(o.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')
        AND h.status='success' AND h.paid_units>0 AND h.payout IN ('pending','credited')
        ORDER BY h.settlement_seq DESC LIMIT 1) WHERE id=?1 AND buyer=?2 AND status='active'",
        params![id, buyer, now],
    )?;
    Ok(true)
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Outcome<'a> {
    Complete(ValueTokens),
    Stopped(&'a stops::Stop),
    /// Explicit stop, with the output tokens already sent.
    Cancelled(u64),
    /// The buyer went away, with the output tokens already sent.
    Dropped(&'a str, u64),
    Interrupted(&'a str),
    Failed(&'a str),
}

pub(super) fn settle_tx(c: &Connection, id: &str, outcome: Outcome<'_>, now: i64) -> Result<()> {
    let row=c.query_row("SELECT o.buyer,o.hold_id,o.terms_json,o.seller,o.cancel_ms,o.reference_id,
        a.dispatched_ms,o.attempt_id,o.settlement_seq,o.status,o.deadline_ms,o.share_id,a.result FROM token_market_orders o
        LEFT JOIN token_market_attempts a ON a.id=o.attempt_id AND a.order_id=o.id WHERE o.id=?1",
        params![id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
            r.get::<_,Option<String>>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,Option<String>>(5)?,
            r.get::<_,Option<i64>>(6)?,r.get::<_,Option<String>>(7)?,r.get::<_,Option<i64>>(8)?,r.get::<_,String>(9)?,r.get::<_,i64>(10)?,
            r.get::<_,Option<String>>(11)?,r.get::<_,Option<String>>(12)?)))?;
    let (
        buyer,
        hold,
        raw_terms,
        seller,
        cancel,
        reference,
        dispatched,
        attempt,
        seq,
        phase,
        deadline,
        share,
        result,
    ) = row;
    if seq.is_some() {
        return Ok(());
    }
    // A late receipt cannot capture a hold just because the sweeper has
    // not run yet. Releasing an expired hold needs no price calculation.
    let strict = evidence::strict(c, id)?;
    let modern_stop = strict || evidence::stop_v2(c, id)?;
    let outcome = if now >= deadline && !(strict && phase == "awaiting_usage") {
        Outcome::Interrupted(if phase == "awaiting_usage" {
            "missing_usage"
        } else {
            "execution_expired"
        })
    } else {
        outcome
    };
    let bounds = bounds_tx(c, id)?;
    let outcome = match outcome {
        Outcome::Complete(tokens) if !bounds.admit(&tokens) => {
            reject_usage_tx(c, id, share.as_deref(), &tokens, &bounds, now)?;
            Outcome::Interrupted("usage_out_of_range")
        }
        Outcome::Dropped(code, output)
            if modern_stop
                || output == 0
                || dispatched.is_none()
                || free_drops_tx(c, &buyer, now)? < FREE_DROPS =>
        {
            Outcome::Interrupted(code)
        }
        other => other,
    };
    let mut usage = None;
    let terms = matches!(
        outcome,
        Outcome::Complete(_) | Outcome::Stopped(_) | Outcome::Cancelled(_) | Outcome::Dropped(..)
    )
    .then(|| decode::<Terms>(&raw_terms))
    .transpose()?;
    let mut estimate = |output: u64| -> Result<i64> {
        let tokens = bounds.estimate(output);
        usage = Some(encode(&tokens)?);
        Ok(estimate_units(
            terms.as_ref().ok_or_else(inactive)?,
            &tokens,
        ))
    };
    let before = carry_tx(c, &buyer)?;
    let mut after = before;
    let mut ref_id = None;
    let (status, reason, due) = match outcome {
        Outcome::Complete(tokens) => {
            if dispatched.is_none() {
                return Err(AppError::Conflict(
                    "cannot settle an undispatched order".into(),
                ));
            }
            let (amount, next) = terms
                .as_ref()
                .ok_or_else(inactive)?
                .units(&tokens, before)?;
            usage = Some(encode(&tokens)?);
            after = next;
            let reason = if result.as_deref() == Some("truncated") {
                "truncated"
            } else {
                "completed"
            };
            ("success", reason, amount)
        }
        Outcome::Stopped(s) => {
            usage = s.tokens.as_ref().map(encode).transpose()?;
            ref_id = s.reference.clone();
            (
                if usage.is_some() {
                    "buyer_cancelled"
                } else {
                    "interrupted"
                },
                s.basis.as_str(),
                s.gross - s.waived,
            )
        }
        Outcome::Cancelled(_) if modern_stop => ("interrupted", "unconfirmed_stop", 0),
        Outcome::Dropped(_, output) => ("buyer_cancelled", "interruption_limit", estimate(output)?),
        Outcome::Cancelled(output)
            if cancel
                .zip(dispatched)
                .is_some_and(|(stop, start)| stop >= start) =>
        {
            let rate = c
                .query_row(
                    "SELECT paid_units FROM token_market_orders WHERE id=?1 AND buyer=?2",
                    params![reference, buyer],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
                .unwrap_or(0);
            ref_id = reference;
            (
                "buyer_cancelled",
                "explicit_stop",
                rate.max(estimate(output)?),
            )
        }
        Outcome::Cancelled(_) => ("interrupted", "no_confirmed_execution", 0),
        Outcome::Interrupted(code) => ("interrupted", code, 0),
        Outcome::Failed(code) => ("failed", code, 0),
    };
    let at = time(now)?;
    let max = wallet::wallet_snapshot_tx(c, &buyer)?
        .available_units
        .saturating_add(MINIMUM);
    let paid = due.min(max);
    if paid < due {
        after = before
    }
    if after != before {
        write_carry_tx(c, &buyer, after)?
    }
    let mut fee = 0;
    let mut fee_before = 0;
    let mut fee_after = 0;
    if paid > 0 {
        let terms = terms.ok_or_else(inactive)?;
        let seller = seller
            .as_deref()
            .ok_or_else(|| AppError::Internal("missing order seller".into()))?;
        let fee_subject = format!("fee/{seller}/{}", terms.commission_bps);
        fee_before = carry_tx(c, &fee_subject)?;
        let n = i128::from(paid) * i128::from(terms.commission_bps) + i128::from(fee_before);
        fee = (n / 10_000) as i64;
        fee_after = (n % 10_000) as i64;
        if fee_before != fee_after {
            write_carry_tx(c, &fee_subject, fee_after)?
        }
        // Keep the gross liability in per-order escrow until refund or
        // maturity. Partial capture and supplemental debit share a transaction.
        wallet::capture_hold_tx(
            c,
            &hold,
            MINIMUM.min(paid),
            "unfulfilled",
            id,
            "token_order",
            id,
            &at,
        )?;
        if paid > MINIMUM {
            wallet::debit_available_tx(
                c,
                &buyer,
                paid - MINIMUM,
                "unfulfilled",
                id,
                "token_order",
                id,
                "supplement",
                &at,
            )?;
        }
    }
    wallet::release_hold_tx(c, &hold, &at)?;
    let recovered = phase=="awaiting_usage" && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_reviews WHERE order_id=?1 AND blocked='verification')",
        params![id],|r|r.get::<_,bool>(0))?;
    let seq = audit(
        c,
        "router",
        "settle",
        id,
        json!({"status":status,"due":due,"paid":paid,"fee":fee,"reason":reason}),
        now,
    )?;
    let changed=c.execute("UPDATE token_market_orders SET status=?2,reason=?3,usage_json=?4,reference_id=?5,retry_ms=NULL,
        due_units=?6,paid_units=?7,fee_units=?8,remainder_before=?9,remainder_after=?10,fee_before=?11,fee_after=?12,
        settlement_seq=?13,settled_ms=?14,completed_ms=coalesce(completed_ms,?14),
        payout=CASE WHEN ?7>0 THEN 'pending' END,unlock_ms=CASE WHEN ?7>0 THEN ?14+?15 END
        WHERE id=?1 AND settlement_seq IS NULL",params![id,status,reason,usage,ref_id,due,paid,fee,before,after,fee_before,fee_after,seq,now,MATURITY_MS])?;
    if changed != 1 {
        return Err(AppError::Conflict("order changed during settlement".into()));
    }
    if recovered {
        // The settlement trigger has cleared the verification blocker.
        review::clear_resolved_alert(c, id, now)?;
    }
    if let Some(attempt) = attempt {
        c.execute("UPDATE token_market_attempts SET finished_ms=?2,result=?3 WHERE id=?1 AND finished_ms IS NULL",
            params![attempt,now,reason])?;
        if !(strict && phase == "awaiting_usage") {
            c.execute(
                "UPDATE token_market_circuits SET probe=NULL WHERE probe=?1",
                params![attempt],
            )?;
        }
    }
    Ok(())
}

pub(super) fn free_drops_tx(c: &Connection, buyer: &str, now: i64) -> Result<i64> {
    Ok(c.query_row(
        "SELECT count(*) FROM token_market_orders o JOIN token_market_attempts a ON a.id=o.attempt_id
        WHERE o.buyer=?1 AND o.started_ms>?2 AND o.status='interrupted'
        AND o.reason IN ('downstream_closed','downstream_stalled') AND a.output_ms IS NOT NULL",
        params![buyer, now - 86_400_000],
        |r| r.get(0),
    )?)
}

/// The seller reports usage. An impossible number costs the buyer nothing
/// and stops the Share until the Owner has looked at the evidence.
fn reject_usage_tx(
    c: &Connection,
    id: &str,
    share: Option<&str>,
    tokens: &ValueTokens,
    bounds: &Bounds,
    now: i64,
) -> Result<()> {
    if let Some(share) = share {
        c.execute(
            "INSERT INTO token_market_blocks VALUES('share',?1,?2) ON CONFLICT DO NOTHING",
            params![share, format!("usage_out_of_range:{id}")],
        )?;
    }
    audit(
        c,
        "router",
        "usage_rejected",
        id,
        json!({"shareId":share,"usage":tokens,"inputCap":bounds.input_cap,"outputCap":bounds.output_cap}),
        now,
    )?;
    signal_tx(
        c,
        "token_usage_rejected",
        id,
        json!({"orderId":id,"shareId":share}),
        now,
        false,
    )
}

pub(super) fn signal_tx(
    c: &Connection,
    kind: &str,
    order: &str,
    facts: Value,
    now: i64,
    resolved: bool,
) -> Result<()> {
    crate::market_notifications::owner_signal_tx(
        c,
        kind,
        "token_order",
        order,
        facts,
        &time(now)?,
        resolved,
    )
}

/// Ask the Owner to review a paid order. Funds stay on their schedule until
/// the Owner freezes them, so this cannot be used to hold a seller hostage.
pub(super) fn claim_tx(
    c: &Connection,
    buyer: &str,
    id: &str,
    reason: &str,
    now: i64,
) -> Result<()> {
    let (payout, unlock): (Option<String>, Option<i64>) = c
        .query_row(
            "SELECT payout,unlock_ms FROM token_market_orders WHERE id=?1 AND buyer=?2",
            params![id, buyer],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("order not found".into()))?;
    let (claimed, open): (bool, i64) = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_claims WHERE order_id=?1),
        (SELECT count(*) FROM token_market_claims WHERE buyer=?2 AND resolved_ms IS NULL)",
        params![id, buyer],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if claimed {
        return Ok(());
    }
    if !matches!(payout.as_deref(), Some("pending" | "disputed")) || unlock.is_none_or(|t| t <= now)
    {
        return Err(AppError::coded_conflict(
            "token_claim_closed",
            "Only a paid order that has not been credited can be disputed",
            json!({}),
        ));
    }
    if open >= OPEN_CLAIMS {
        return Err(AppError::coded_conflict(
            "token_claim_limit",
            "Too many open disputes",
            json!({"limit":OPEN_CLAIMS}),
        ));
    }
    c.execute(
        "INSERT INTO token_market_claims(order_id,buyer,reason,created_ms) VALUES(?1,?2,?3,?4)",
        params![id, buyer, reason, now],
    )?;
    review::bump(c, id)?;
    audit(c, buyer, "claim", id, json!({"reason":reason}), now)?;
    signal_tx(
        c,
        "token_dispute",
        id,
        json!({"orderId":id,"reason":reason}),
        now,
        false,
    )
}

/// Close a claim once the Owner has decided. Returns false without one.
pub(super) fn resolve_claim_tx(
    c: &Connection,
    id: &str,
    resolution: &str,
    now: i64,
) -> Result<bool> {
    if c.execute(
        "UPDATE token_market_claims SET resolved_ms=?2,resolution=?3 WHERE order_id=?1 AND resolved_ms IS NULL",
        params![id, now, resolution],
    )? == 0
    {
        return Ok(false);
    }
    signal_tx(c, "token_dispute", id, json!({"orderId":id}), now, true)?;
    Ok(true)
}

pub(super) fn payout_tx(
    c: &Connection,
    id: &str,
    actor: &str,
    action: &str,
    note: &str,
    now: i64,
) -> Result<()> {
    review::act(c, id, actor, action, note, None, now)
}
pub(super) fn post_payout_tx(
    c: &Connection,
    id: &str,
    actor: &str,
    action: &str,
    note: &str,
    now: i64,
) -> Result<()> {
    let (buyer,seller,paid,fee,state,unlock):(String,String,i64,i64,String,i64)=c.query_row(
        "SELECT buyer,seller,paid_units,fee_units,payout,unlock_ms FROM token_market_orders WHERE id=?1 AND paid_units>0",params![id],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?
        .ok_or_else(||AppError::NotFound("paid order not found".into()))?;
    if state == action {
        return Ok(());
    }
    let at = time(now)?;
    if !verified_tx(c, id)? {
        return Err(AppError::Conflict("order needs reconciliation".into()));
    }
    match (state.as_str(), action) {
        ("pending", "disputed") | ("disputed", "pending") => {}
        ("pending" | "disputed", "refunded") => {
            ensure_finance_scopes_safe_tx(
                c,
                &[FinanceScope::User(&buyer), FinanceScope::Provider(&seller)],
            )?;
            wallet::credit_wallet_from_liability_tx(
                c,
                &buyer,
                paid,
                "unfulfilled",
                id,
                "token_order",
                id,
                "refund",
                &at,
            )?;
        }
        ("pending", "credited") if now >= unlock && actor == "router" => {
            ensure_finance_scopes_safe_tx(
                c,
                &[FinanceScope::Provider(&seller), FinanceScope::User(&seller)],
            )?;
            if !crate::market_provider_finance::can_manage_earnings_tx(c, &seller)? {
                return Err(AppError::Forbidden("seller identity unavailable".into()));
            }
            if paid > fee {
                wallet::credit_wallet_from_liability_tx(
                    c,
                    &seller,
                    paid - fee,
                    "unfulfilled",
                    id,
                    "token_order",
                    id,
                    "credit",
                    &at,
                )?;
            }
            if fee > 0 {
                wallet::post_journal_tx(
                    c,
                    "token_order",
                    id,
                    "commission",
                    &format!("{seller}:{paid}:{fee}"),
                    &[
                        Posting {
                            kind: "unfulfilled",
                            subject_id: id,
                            signed_units: fee,
                        },
                        Posting {
                            kind: "platform_commission_revenue",
                            subject_id: id,
                            signed_units: -fee,
                        },
                    ],
                    &at,
                )?;
            }
        }
        _ => return Err(AppError::Conflict("invalid or final payout state".into())),
    }
    c.execute("UPDATE token_market_orders SET payout=?2,paid_out_ms=CASE WHEN ?2 IN ('credited','refunded') THEN ?3 END WHERE id=?1",params![id,action,now])?;
    audit(
        c,
        actor,
        action,
        id,
        json!({"note":note,"previous":state}),
        now,
    )?;
    c.execute(
        "UPDATE token_market_orders SET retry_ms=NULL WHERE id=?1",
        params![id],
    )?;

    if !verified_tx(c, id)? {
        return Err(AppError::Internal(
            "market payout failed reconciliation".into(),
        ));
    }
    Ok(())
}

pub(super) fn expire_tx(c: &Connection, id: &str, now: i64) -> Result<bool> {
    // The scan and the claim use different transactions. Delivery can
    // advance the phase and extend the deadline in between.
    let due: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_orders WHERE id=?1
        AND settlement_seq IS NULL AND deadline_ms<=?2
        AND (status='active' OR NOT EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=?1 AND version=2)))",
        params![id, now],
        |r| r.get(0),
    )?;
    if due {
        settle_tx(c, id, Outcome::Interrupted("execution_expired"), now)?;
    }
    Ok(due)
}

/// Independently replay frozen terms. Never consult today's price table, a
/// mutable seller profile, or the current cancellation reference candidate.
pub(super) fn reprice_tx(c: &Connection, id: &str) -> Result<bool> {
    let row = c.query_row(
        "SELECT status,terms_json,usage_json,due_units,paid_units,fee_units,
       remainder_before,remainder_after,fee_before,fee_after,reference_id,buyer,model,settlement_seq
       FROM token_market_orders WHERE id=?1",
        params![id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, Option<String>>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, Option<i64>>(13)?,
            ))
        },
    )?;
    let (
        status,
        terms,
        usage,
        due,
        paid,
        fee,
        before,
        after,
        fee_before,
        fee_after,
        reference,
        buyer,
        model,
        sequence,
    ) = row;
    let Ok(t) = decode::<Terms>(&terms) else {
        return Ok(false);
    };
    if !(0..=10_000).contains(&t.commission_bps) || !(0..10_000).contains(&fee_before) {
        return Ok(false);
    }
    let n = i128::from(paid) * i128::from(t.commission_bps) + i128::from(fee_before);
    if fee != (n / 10_000) as i64 || fee_after != (n % 10_000) as i64 {
        return Ok(false);
    }
    if sequence.is_some() && !c.query_row("SELECT o.remainder_before=coalesce((SELECT remainder_after FROM token_market_orders h WHERE h.buyer=o.buyer AND h.settlement_seq<o.settlement_seq ORDER BY settlement_seq DESC LIMIT 1),0)
    AND (o.paid_units=0 OR o.fee_before=coalesce((SELECT fee_after FROM token_market_orders h WHERE h.seller=o.seller AND h.paid_units>0 AND json_extract(h.terms_json,'$.commissionBps')=json_extract(o.terms_json,'$.commissionBps') AND h.settlement_seq<o.settlement_seq ORDER BY settlement_seq DESC LIMIT 1),0)) FROM token_market_orders o WHERE id=?1",params![id],|r|r.get::<_,bool>(0))?{return Ok(false)}
    let bounds = bounds_tx(c, id)?;
    Ok(match status.as_str() {
        "success" => {
            let Some(tokens) = usage.as_deref().and_then(|s| decode::<ValueTokens>(s).ok()) else {
                return Ok(false);
            };
            if evidence::strict(c, id)? && !evidence::verify_usage(c, id, &tokens)? {
                return Ok(false);
            }
            t.units(&tokens, before).is_ok_and(|(charge, next)| {
                charge == due && after == if paid < due { before } else { next }
            }) && reference.is_none()
                && bounds.admit(&tokens)
        }
        "buyer_cancelled" => {
            let Some(tokens) = usage.as_deref().and_then(|s| decode::<ValueTokens>(s).ok()) else {
                return Ok(false);
            };
            if evidence::stop_v2(c, id)? {
                return Ok(before == after
                    && bounds.admit(&tokens)
                    && stops::reprice(c, id, &t, &tokens, reference.as_deref(), due)?);
            }
            let amount = if let Some(reference) = reference {
                c.query_row("SELECT paid_units FROM token_market_orders WHERE id=?1 AND buyer=?2 AND model=?3
                    AND status='success' AND paid_units>0 AND settlement_seq<?4
                    AND key_id=(SELECT key_id FROM token_market_orders WHERE id=?5)",
                    params![reference,buyer,model,sequence,id],|r|r.get::<_,i64>(0)).optional()?.unwrap_or(-1)
            } else {
                0
            };
            amount >= 0 && due == amount.max(estimate_units(&t, &tokens)) && before == after
        }
        "interrupted" | "failed" | "active" | "awaiting_usage" => {
            due == 0 && before == after && usage.is_none()
        }
        _ => false,
    })
}
