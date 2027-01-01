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
pub(super) const BALANCE_BUSY: &str = "token_market_balance_busy";
const DOLLAR: i64 = 10 * MINIMUM;
// At 1:1, spending each small top-up restores enough credit to keep running up shortfalls.
const SHORTFALL_CREDIT_MULTIPLIER: i128 = 10;
pub(crate) const MATURITY_MS: i64 = 7 * 86_400_000;
/// Per-buyer cap on unresolved claims.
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

    /// Only a completed report within the platform limit can be capped.
    /// A larger order bound still admits its original range unchanged.
    pub(super) fn billable(&self, mut tokens: ValueTokens) -> Option<ValueTokens> {
        if tokens.output <= request::MAX_OUTPUT {
            tokens.output = tokens.output.min(self.output_cap);
        }
        self.admit(&tokens).then_some(tokens)
    }
}

pub(super) fn bounds_tx(c: &Connection, id: &str) -> Result<Bounds> {
    Ok(c.query_row(
        "SELECT input_estimate,input_cap,output_cap,search_count FROM token_market_orders WHERE id=?1",
        params![id],
        |r| {
            Ok(Bounds {
                input_estimate: r.get(0)?,
                input_cap: search::input_cap(r.get(1)?,r.get(3)?),
                output_cap: r.get(2)?,
            })
        },
    )?)
}

/// A stopped generation has no receipt. Price what was sent both ways.
fn estimate_units(t: &Terms, tokens: &ValueTokens) -> i64 {
    t.units(tokens, 0).map(|x| x.0).unwrap_or_default()
}

fn maximum(t: &Terms, input: u64, output: u64) -> i64 {
    estimate_units(
        t,
        &ValueTokens {
            fresh_input: input,
            output,
            ..Default::default()
        },
    )
    .max(MINIMUM)
}

#[derive(Default)]
pub(super) struct Running {
    pub count: i64,
    pub maximum: i128,
    pub held: i64,
}

pub(super) const RUNNING_SQL: &str =
    "SELECT terms_json,input_estimate,output_cap FROM token_market_orders INDEXED BY token_market_orders_active
     WHERE buyer=?1 AND settlement_seq IS NULL AND trial_value_units IS NULL";

pub(super) fn running_tx(c: &Connection, buyer: &str) -> Result<Running> {
    let mut running = Running::default();
    for row in c.prepare(RUNNING_SQL)?.query_map(params![buyer], |r| {
        Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
    })? {
        let (raw, input, output) = row?;
        // A missing tariff must not prevent the buyer's next request.
        let cost = decode(&raw).map_or(MINIMUM, |t| maximum(&t, input, output));
        running.count = running.count.saturating_add(1);
        running.maximum = running.maximum.saturating_add(i128::from(cost));
        // Each paid order holds exactly MINIMUM until settlement, regardless of its Key reserve.
        running.held = running.held.saturating_add(MINIMUM);
    }
    Ok(running)
}

pub(super) const CREDIT_SQL: &str = "SELECT gross,shortfall_units FROM token_market_daily
     WHERE audience='buyer' AND subject=?1 AND settlement_day BETWEEN ?2 AND ?3";

pub(super) fn credit_tx(c: &Connection, buyer: &str, now: i64) -> Result<i64> {
    let day = now.div_euclid(demand::DAY_MS);
    // Sum in Rust: SQLite's integer sum can overflow before subtracting shortfalls.
    let (mut gross, mut short) = (0i128, 0i128);
    for row in c
        .prepare(CREDIT_SQL)?
        .query_map(params![buyer, day - 29, day], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?
    {
        let (paid, missing) = row?;
        gross = gross.saturating_add(i128::from(paid));
        short = short.saturating_add(i128::from(missing));
    }
    Ok(gross
        .max(i128::from(DOLLAR))
        .saturating_sub(short.saturating_mul(SHORTFALL_CREDIT_MULTIPLIER))
        .clamp(0, i128::from(i64::MAX)) as i64)
}

/// The least this request is likely to cost. Its output is not known yet, so
/// the final charge can be higher.
pub(super) fn reserve(t: &Terms, bounds: &Bounds) -> Result<i64> {
    Ok(input_price(t, bounds)?.max(MINIMUM))
}
fn input_price(t: &Terms, bounds: &Bounds) -> Result<i64> {
    let input = ValueTokens {
        fresh_input: bounds.input_estimate,
        ..Default::default()
    };
    Ok(t.units(&input, 0)?.0)
}

/// Reserve a billable terminal observation at the selected supplier's frozen
/// price. Unpriceable usage still goes through normal evidence review.
pub(super) fn reserve_trial_usage_tx(
    c: &Connection,
    id: &str,
    buyer: &str,
    tokens: ValueTokens,
) -> Result<()> {
    let Some(usage) = bounds_tx(c, id)?.billable(tokens) else {
        return Ok(());
    };
    let raw: String = c.query_row(
        "SELECT terms_json FROM token_market_orders WHERE id=?1",
        params![id],
        |r| r.get(0),
    )?;
    let terms: Terms = decode(&raw)?;
    if let Ok((amount, _)) = terms.units(&usage, carry_tx(c, buyer)?) {
        c.execute(
            "UPDATE token_market_orders SET trial_reserve_units=?2
             WHERE id=?1 AND status='awaiting_usage' AND trial_value_units IS NOT NULL
             AND trial_reserve_units<?2",
            params![id, amount],
        )?;
    }
    Ok(())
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

pub(super) fn balance_busy(available: i64, count: i64) -> AppError {
    AppError::Coded {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS,
        code: BALANCE_BUSY,
        message: spend::busy_message(available, count, false, None),
        details: json!({"availableUnits":available,"runningOrders":count,"retryAfterSeconds":5}),
    }
}

// Only before creating an order. A replacement can change its price but must
// never be refused on account of a change in the buyer's balance or credit.
fn require_coverage_tx(c: &Connection, p: &Purchase<'_>, available: i64, now: i64) -> Result<()> {
    let running = running_tx(c, p.buyer)?;
    // Even with no credit, a dollar always covers a single admission.
    if running.count == 0 && available >= DOLLAR {
        return Ok(());
    }
    let cost = maximum(p.terms, p.bounds.input_estimate, p.bounds.output_cap);
    if running.count == 0 {
        let needed = cost.min(DOLLAR);
        if available < needed && credit_tx(c, p.buyer, now)? == 0 {
            let mut error = trial::low(available, None, false);
            if let AppError::Coded { details, .. } = &mut error {
                details["neededUnits"] = json!(needed);
            }
            return Err(error);
        }
    } else {
        let total = running.maximum.saturating_add(i128::from(cost));
        let funds = i128::from(available) + i128::from(running.held);
        if total > funds && total - funds > i128::from(credit_tx(c, p.buyer, now)?) {
            return Err(balance_busy(available, running.count));
        }
    }
    Ok(())
}

// The public nonce is hashed first. No caller can supply a prefixed digest.
pub(super) fn fallback_idem(idem: &str) -> String {
    format!("fallback:{idem}")
}

pub(super) fn replay_tx(
    c: &Connection,
    buyer: &str,
    idem: &str,
    hash: &str,
) -> Result<Option<Value>> {
    // One indexed statement, including after the owner clears the fallback.
    let existing = c
        .query_row(
            "SELECT id,request_hash,status,paid_units,trial_value_units,
        CASE WHEN requested_model IS NOT NULL THEN model END FROM token_market_orders
        WHERE buyer=?1 AND idem IN (?2,?3)
        ORDER BY status IN ('failed','interrupted'), idem=?3 DESC LIMIT 1",
            params![buyer, idem, fallback_idem(idem)],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    match existing {
        Some((_, h, ..)) if hash != h => Err(AppError::coded_conflict(
            "idempotency_conflict",
            "Idempotency key already used for a different request",
            json!({}),
        )),
        Some((id, _, status, paid, trial, model)) => {
            let mut v =
                json!({"orderId":id,"status":status,"paidUnits":paid.to_string(),"replayed":true});
            if let Some(value) = trial {
                v["trialValueUnits"] = json!(value.to_string());
            }
            if let Some(model) = model {
                v["fallbackModel"] = json!(model);
            }
            Ok(Some(v))
        }
        None => Ok(None),
    }
}

/// Share one lookup across a buyer's subscription page. Dispatch transactions
/// read the switches afresh. Never select the operator's private note.
pub(crate) fn buyer_pause_tx(c: &Connection, buyer: &str) -> Result<Option<&'static str>> {
    let (enabled, blocked): (bool, bool) = c.cached_row(
        "SELECT s.enabled, EXISTS(
        SELECT 1 FROM token_market_blocks WHERE kind='buyer' AND subject=?1)
        FROM token_market_settings s WHERE s.id=1",
        params![buyer],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(if !enabled {
        Some("market_closed")
    } else {
        blocked.then_some("buyer_paused")
    })
}

/// Reconciliation must not interrupt paid API calls. Trials and payouts have their own checks.
pub(crate) fn buyer_open_tx(c: &Connection, buyer: &str) -> Result<bool> {
    Ok(buyer_pause_tx(c, buyer)?.is_none())
}

pub(super) fn require_buyer_tx(c: &Connection, buyer: &str) -> Result<()> {
    if !buyer_open_tx(c, buyer)? {
        return Err(inactive());
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn begin_tx(c: &Connection, p: &Purchase<'_>, now: i64) -> Result<String> {
    let funding = trial::funding(
        c,
        p.buyer,
        now,
        false,
        trial::Supply::Evaluated {
            offers: &mut Vec::new(),
            required_search: false,
        },
    )?;
    begin_with_ceiling_tx(c, p, now, None, &funding, None, None)
}
pub(super) fn begin_with_ceiling_tx(
    c: &Connection,
    p: &Purchase<'_>,
    now: i64,
    initial_cap: Option<i64>,
    funding: &trial::Funding,
    tag: Option<&str>,
    tool: Option<crate::agent_detect::AgentKey>,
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
    let trial = matches!(funding, trial::Funding::Trial { .. });
    if !trial {
        require_buyer_tx(c, p.buyer)?;
    }
    match funding {
        trial::Funding::Wallet(available) => require_coverage_tx(c, p, *available, now)?,
        trial::Funding::Busy(available) => {
            return Err(balance_busy(*available, running_tx(c, p.buyer)?.count));
        }
        trial::Funding::Out(available) => return Err(trial::low(*available, None, false)),
        trial::Funding::Trial { .. } => {}
    }
    let id = format!("tm_{}", Uuid::new_v4().simple());
    let hold = if trial {
        trial::placeholder(c, p.buyer, &id, &time(now)?)?
    } else {
        wallet::reserve_wallet_tx(
            c,
            p.buyer,
            "token_order",
            &id,
            "generation",
            MINIMUM,
            None,
            &time(now)?,
        )?
    };
    c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
        input_estimate,input_cap,output_cap,reserve_units,status,max_coefficient_ppm,api,trial_value_units,session)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'active',?15,?16,?17,coalesce(?18,'d'||(?9/86400000)||':'||?3))",
        params![id,p.buyer,p.key,p.idem,p.hash,p.model,encode(p.terms)?,hold,now,p.deadline,
            p.bounds.input_estimate,p.bounds.input_cap,p.bounds.output_cap,reserve(p.terms, &p.bounds)?,cap,p.api.id(),trial.then_some(0),tag])?;
    conversations::start(c, &id, tool);
    Ok(id)
}

/// Rank and reserve against exactly the same order-specific quote.
pub(super) struct Rates {
    current: Option<String>,
    frozen: Terms,
    raw: String,
    buyer: String,
    key: String,
    held: i64,
    pub cap: Option<i64>,
    pub trial_day: Option<i64>,
    trial_reserve: i64,
}
impl Rates {
    pub fn read(c: &Connection, order: &str) -> Result<Self> {
        let (current, raw, buyer, key, held, cap,trial_day,trial_reserve) = c.query_row(
            "SELECT o.supplier,o.terms_json,o.buyer,o.key_id,o.reserve_units,o.max_coefficient_ppm,k.max_coefficient_ppm,
             CASE WHEN o.trial_value_units IS NOT NULL THEN o.started_ms END,o.trial_reserve_units
             FROM token_market_orders o LEFT JOIN token_market_keys k ON k.id=o.key_id WHERE o.id=?1",
            params![order],|r|Ok((r.get(0)?,r.get::<_,String>(1)?,r.get(2)?,r.get(3)?,r.get(4)?,
                r.get::<_,Option<i64>>(5)?.into_iter().chain(r.get::<_,Option<i64>>(6)?).min(),r.get(7)?,r.get(8)?)))?;
        Ok(Self {
            current,
            frozen: decode(&raw)?,
            raw,
            buyer,
            key,
            held,
            cap,
            trial_day,
            trial_reserve,
        })
    }
    pub fn effective(&self, offer: &scheduler::Offer) -> (i128, i64) {
        let (price, ppm) = if self.current.as_deref() == Some(offer.binding.supplier()) {
            (&self.frozen.price, self.frozen.coefficient_ppm)
        } else {
            (
                offer
                    .quote
                    .as_ref()
                    .map_or(&self.frozen.price, |q| &q.price),
                offer.coefficient_ppm,
            )
        };
        (pricing::output_cost(price, ppm), ppm)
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
            message: "Price exceeds the API key's cap".into(),
            details: json!({"maxCoefficientPpm":cap,"lowestCoefficientPpm":rate}),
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
    selected: Option<&Terms>,
) -> Result<(String, i64, i64)> {
    // A retry with the same supplier keeps the original tariff across edits.
    let key = &prices.key;
    let quote = if prices.current.as_deref() == Some(supplier) {
        prices.check(prices.frozen.coefficient_ppm)?;
        (prices.raw.clone(), prices.held, prices.trial_reserve)
    } else {
        prices.check(coefficient_ppm)?;
        let mut terms = prices.frozen.clone();
        if let Some(selected) = selected {
            let resources = std::mem::take(&mut terms.price.resources);
            if key == "web" && terms.price != selected.price {
                return Err(AppError::coded_conflict(
                    "token_quote_changed",
                    "Confirm the current price before buying",
                    json!({}),
                ));
            }
            terms.price.clone_from(&selected.price);
            terms.price.resources = resources;
            terms.price_key.clone_from(&selected.price_key);
            terms.price_revision.clone_from(&selected.price_revision);
        }
        terms.coefficient_ppm = coefficient_ppm;
        let input = input_price(&terms, &bounds_tx(c, id)?)?;
        (
            encode(&terms)?,
            input.max(MINIMUM),
            if prices.trial_day.is_some() {
                input.max(1)
            } else {
                0
            },
        )
    };
    if key != "web" {
        let rules = keys::usable_tx(c, key, now)?;
        keys::admit_tx(c, &prices.buyer, key, &rules, quote.1, now, Some(id))?;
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

/// Accepts and settles a stop in one commit. Ordinary network closes never call this function. An API key reaches only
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
        return Ok(status == "buyer_cancelled" || cancelled);
    }
    if now >= deadline {
        return Ok(false);
    }
    if cancelled {
        return Ok(true);
    }
    stops::accept(c, id, now)
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Outcome<'a> {
    Complete(ValueTokens),
    Stopped(&'a stops::Stop),
    Interrupted(&'a str),
    Failed(&'a str),
}

// Run before the settlement trigger adds this order. Probe today's exact
// primary key first, then its seller/Share prefix only for a new paid bucket.
fn first_sale_tx(c: &Connection, id: &str, net: i64, now: i64, at: &str) -> Result<()> {
    let sale = c.query_row(
        "SELECT o.seller,o.share_id,
            coalesce((SELECT coalesce(nullif(subdomain,''),CASE WHEN instr(share_name,'@')=0
                THEN nullif(share_name,'') END) FROM shares INDEXED BY shares_request_meta WHERE share_id=o.share_id),o.share_id),
            o.model
         FROM token_market_orders o WHERE o.id=?1 AND o.share_id IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM token_market_daily WHERE audience='seller'
               AND subject=o.seller AND share_id=o.share_id AND model=o.model
               AND start_day=o.started_ms/86400000 AND settlement_day=?2/86400000 AND first_sale_ms IS NOT NULL)
           AND NOT EXISTS(SELECT 1 FROM token_market_daily INDEXED BY token_market_first_sale WHERE audience='seller'
               AND subject=o.seller AND share_id=o.share_id AND first_sale_ms IS NOT NULL)",
        params![id, now],
        |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, String>(2)?,r.get::<_, String>(3)?)),
    ).optional()?;
    if let Some((seller, share, label, model)) = sale {
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            &seller,
            "market_sold",
            "token_listing",
            &share,
            &format!("market_sold:token:{share}"),
            json!({"market":"token","share":label,"model":model,"netUnits":net.to_string()}),
            at,
        )?;
    }
    Ok(())
}

pub(super) fn settle_tx(c: &Connection, id: &str, outcome: Outcome<'_>, now: i64) -> Result<()> {
    let row=c.query_row("SELECT o.buyer,o.hold_id,o.terms_json,o.seller,
        a.dispatched_ms,o.attempt_id,o.settlement_seq,o.status,o.deadline_ms,o.share_id,a.result,o.key_id,o.trial_value_units IS NOT NULL,a.output_ms IS NOT NULL FROM token_market_orders o
        LEFT JOIN token_market_attempts a ON a.id=o.attempt_id AND a.order_id=o.id WHERE o.id=?1",
        params![id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
            r.get::<_,Option<String>>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,Option<String>>(5)?,
            r.get::<_,Option<i64>>(6)?,r.get::<_,String>(7)?,r.get::<_,i64>(8)?,
            r.get::<_,Option<String>>(9)?,r.get::<_,Option<String>>(10)?,r.get::<_,String>(11)?,r.get::<_,bool>(12)?,r.get::<_,bool>(13)?)))?;
    let (
        buyer,
        hold,
        raw_terms,
        seller,
        dispatched,
        attempt,
        seq,
        phase,
        deadline,
        share,
        result,
        key,
        trial,
        has_output,
    ) = row;
    if seq.is_some() {
        return Ok(());
    }
    // A late receipt cannot capture a hold just because the sweeper has
    // not run yet. Releasing an expired hold needs no price calculation.
    let strict = evidence::strict(c, id)?;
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
    let searches = search::count(c, id)?;
    let outcome = match outcome {
        Outcome::Complete(tokens) => match bounds.billable(tokens) {
            Some(usage) => Outcome::Complete(usage),
            None => {
                if searches == 0 {
                    reject_usage_tx(c, id, share.as_deref(), &tokens, &bounds, now)?;
                }
                Outcome::Interrupted("usage_out_of_range")
            }
        },
        other => other,
    };
    let mut usage = None;
    let terms = matches!(outcome, Outcome::Complete(_) | Outcome::Stopped(_))
        .then(|| decode::<Terms>(&raw_terms))
        .transpose()?;
    let before = carry_tx(c, &buyer)?;
    let mut after = before;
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
                .with_search(&tokens, before, searches)?;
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
        Outcome::Interrupted(code) => ("interrupted", code, 0),
        Outcome::Failed(code) => ("failed", code, 0),
    };
    let at = time(now)?;
    let trial_value = trial.then_some(due);
    let (due, paid) = if trial {
        after = before;
        (0, 0)
    } else {
        let max = wallet::wallet_snapshot_tx(c, &buyer)?
            .available_units
            .saturating_add(MINIMUM);
        (due, due.min(max).min(overflow::ceiling_tx(c, &key, now)?))
    };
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
    if !trial {
        wallet::release_hold_tx(c, &hold, &at)?;
    }
    let recovered = phase=="awaiting_usage" && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_reviews WHERE order_id=?1 AND blocked='verification')",
        params![id],|r|r.get::<_,bool>(0))?;
    let mut facts = json!({"status":status,"due":due,"paid":paid,"fee":fee,"reason":reason});
    if let Some(value) = trial_value {
        facts["trialValueUnits"] = json!(value);
    }
    let seq = audit(c, "router", "settle", id, facts, now)?;
    if paid > 0
        && let Err(error) = first_sale_tx(c, id, paid - fee, now, &at)
    {
        tracing::warn!(%error, "Token Market first sale notice failed");
    }
    let changed=c.execute("UPDATE token_market_orders SET status=?2,reason=?3,usage_json=?4,retry_ms=NULL,
        search_count=CASE WHEN ?2 IN ('success','buyer_cancelled') THEN search_count ELSE 0 END,
        due_units=?5,paid_units=?6,fee_units=?7,remainder_before=?8,remainder_after=?9,fee_before=?10,fee_after=?11,
        trial_value_units=?15,settlement_seq=?12,settled_ms=?13,completed_ms=coalesce(completed_ms,?13),
        payout=CASE WHEN ?6>0 THEN 'pending' END,unlock_ms=CASE WHEN ?6>0 THEN ?13+?14 END
        WHERE id=?1 AND settlement_seq IS NULL",params![id,status,reason,usage,due,paid,fee,before,after,fee_before,fee_after,seq,now,MATURITY_MS,trial_value])?;
    if changed != 1 {
        return Err(AppError::Conflict("order changed during settlement".into()));
    }
    conversations::settle(c, id);
    if has_output
        && status == "interrupted"
        && matches!(reason, "downstream_closed" | "downstream_stalled")
    {
        limits::invalidate(&buyer);
    }
    queue::QUEUE.buyer_released(&buyer);
    if recovered {
        // The settlement trigger has cleared the verification blocker.
        review::clear_resolved_alert(c, id, now)?;
    }
    if let Some(attempt) = attempt {
        scheduler::release_tx(c, &attempt, now, reason, None, None)?;
        if !(strict && phase == "awaiting_usage") {
            c.execute(
                "UPDATE token_market_circuits SET probe=NULL WHERE probe=?1",
                params![attempt],
            )?;
        }
    }
    Ok(())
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

/// Place a claim hold without moving money or changing the original due date.
pub(super) fn claim_tx(
    c: &Connection,
    buyer: &str,
    id: &str,
    problem: &str,
    reason: &str,
    now: i64,
) -> Result<()> {
    market_claims::validate(problem, reason)?;
    let reason = reason.trim();
    let (payout, unlock): (Option<String>, Option<i64>) = c
        .query_row(
            "SELECT payout,unlock_ms FROM token_market_orders WHERE id=?1 AND buyer=?2 AND paid_units>0",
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
        if c.query_row(
            "SELECT resolved_ms IS NULL FROM token_market_claims WHERE order_id=?1",
            params![id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        return Err(AppError::Conflict("This order was already disputed".into()));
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
    review::restrict(c, id, "router", "claim", "claim", now)?;
    audit(
        c,
        buyer,
        "claim",
        id,
        json!({"problem":problem,"reason":reason}),
        now,
    )?;
    Token.open(c, id, problem, review::snapshot(c, id)?, now)
}

/// Close the claim, if any, inside the existing payout transaction.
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
    if !Token.waiting(c, id)? {
        signal_tx(c, "token_dispute", id, json!({"orderId":id}), now, true)?;
    }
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
    // A hold, its release and a seller credit all leave buyer gross unchanged.
    if action == "refunded" {
        conversations::refund(c, id);
    }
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
       remainder_before,remainder_after,fee_before,fee_after,reference_id,buyer,model,settlement_seq,trial_value_units,search_state,search_count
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
                r.get::<_, Option<i64>>(13)?,r.get::<_, Option<i64>>(14)?,r.get::<_, i64>(15)?,r.get::<_, i64>(16)?,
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
        trial_value,
        search_state,
        search_count,
    ) = row;
    if trial_value.is_some()
        && (due != 0
            || paid != 0
            || fee != 0
            || before != after
            || fee_before != 0
            || fee_after != 0
            || search_count != 0
            || search_state == 3
            || reference.is_some())
    {
        return Ok(false);
    }
    // Replay the same calculation, including the stop ceiling, against the
    // price the seller absorbed. No fraction rolls into the next paid order.
    let due = trial_value.unwrap_or(due);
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
            if evidence::strict(c, id)? && !evidence::verify_usage(c, id, &bounds, &tokens)? {
                return Ok(false);
            }
            t.with_search(&tokens, before, search::count(c, id)?)
                .is_ok_and(|(charge, next)| {
                    charge == due
                        && after
                            == if trial_value.is_some() || paid < due {
                                before
                            } else {
                                next
                            }
                })
                && reference.is_none()
                && bounds.admit(&tokens)
        }
        "buyer_cancelled" => {
            let Some(tokens) = usage.as_deref().and_then(|s| decode::<ValueTokens>(s).ok()) else {
                return Ok(false);
            };
            if evidence::strict(c, id)? {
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
