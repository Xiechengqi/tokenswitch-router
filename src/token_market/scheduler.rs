//! Shared allocation state, persisted along with the hold and attempt.
//! Every decision here is made under the same IMMEDIATE transaction.
use super::*;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Binding {
    #[serde(default)]
    pub api: Api,
    pub installation: String,
    pub provider: String,
    pub provider_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<crate::ingress_context::MarketAdmission>,
    pub app: String,
    pub revision: u64,
    pub grant_revision: u64,
    pub email: String,
    pub subdomain: String,
}

impl Binding {
    pub fn supplier(&self) -> &str {
        self.admission
            .as_ref()
            .map_or(&self.provider_type, |a| &a.supplier)
    }
}

#[derive(Debug, Clone)]
pub(super) struct Offer {
    pub quote: Option<std::sync::Arc<pricing::Terms>>,
    pub search: Option<i64>,
    pub allow_trial: bool,
    pub window: schedule::Window,
    pub pool: String,
    pub share: String,
    pub seller: String,
    pub binding: Binding,
    /// This supplier's price, in millionths of the list price.
    pub coefficient_ppm: i64,
    pub concurrency: i64,
    pub share_limit: i64,
    pub router_active: i64,
    pub unconfirmed: bool,
    pub confirmed_at_ms: Option<i64>,
}

#[derive(Debug)]
pub(super) struct Attempt {
    pub id: String,
    pub order: String,
    pub model: String,
    pub offer: Offer,
    /// Only a recovery probe can yield its turn before verification.
    pub recovering: bool,
    /// Input items written before this account took over the conversation.
    pub foreign_items: usize,
    confirmation: Option<Confirmation>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Effect {
    Neutral,
    Success,
    Model,
    Account,
    Denied,
    /// The account is at capacity. Rest the pool briefly, without a strike.
    Busy,
    /// An untyped 429 does not prove that every model is blocked.
    Throttled,
    Client,
    Binding,
    Grant,
    Share,
    /// Nothing is proven about the seller. Only a run of these is a failure.
    Suspect,
}

/// Consecutive unexplained outcomes that count as one model failure.
const SUSPECT_LIMIT: i64 = 3;
const BUSY_REST_MS: i64 = 15_000;

/// The buyer's conversation, used to keep it on one account.
#[derive(Clone, Copy)]
pub(super) struct Session<'a> {
    pub key: &'a str,
    /// A digest of every turn in this request.
    pub input: &'a [String],
    /// The conversation as the buyer sees it, whatever the model or Key.
    pub home: &'a str,
}

fn scopes(pool: &str, model: &str, api: Api) -> [String; 2] {
    [
        format!("model/{}/{pool}/{model}/{}", pool.len(), api.id()),
        format!("account/{pool}"),
    ]
}
#[derive(Clone, Default, Debug)]
struct Circuit {
    reason: String,
    generation: i64,
    failures: i64,
    until: i64,
    probe: Option<String>,
    touched: i64,
    suspects: i64,
}
fn circuit(c: &Connection, key: &str) -> Result<Circuit> {
    Ok(c.query_row("SELECT generation,failures,until_ms,probe,touched_ms,suspects,reason FROM token_market_circuits WHERE scope=?1",
        params![key],|r|Ok(Circuit{generation:r.get(0)?,failures:r.get(1)?,until:r.get(2)?,probe:r.get(3)?,touched:r.get(4)?,suspects:r.get(5)?,reason:r.get(6)?})).optional()?.unwrap_or_default())
}

use load::Load;
pub(super) use load::{batch as loads, observe};
mod group;
mod home;
mod load;
mod manual;
pub(super) use group::Limits;
use home::Absence;
pub(super) use manual::{Manual, SITE};
use manual::{ranking, sorted};

/// A full pool still offers this model. Read the same buyer restrictions and
/// circuits as allocation, without selecting a pool or claiming a probe.
pub(super) fn available_suppliers(
    c: &Connection,
    offers: &[Offer],
    model: &str,
    buyer: &str,
    closed: bool,
    now: i64,
) -> Result<std::collections::BTreeSet<String>> {
    if offers.is_empty() {
        return Ok(Default::default());
    }
    Ok(reachable(c, offers, model, buyer, closed, now)?
        .filter(|(_, l)| l.until == 0)
        .map(|(o, _)| o.binding.supplier().to_owned())
        .collect())
}

fn reachable<'a>(
    c: &Connection,
    offers: &'a [Offer],
    model: &str,
    buyer: &str,
    closed: bool,
    now: i64,
) -> Result<impl Iterator<Item = (&'a Offer, Load)>> {
    let loads = loads(c, offers, model, Some(buyer), None, now)?;
    let group = group::read(
        c,
        buyer,
        offers
            .iter()
            .zip(&loads)
            .filter(|(_, l)| !l.blocked)
            .map(|(o, _)| o),
        Limits::read(),
        closed,
        now,
    )?;
    Ok(offers
        .iter()
        .zip(loads)
        .filter(move |(o, l)| !l.blocked && !group.refuses(o)))
}

/// Only after a trial selection failed and its filter removed offers. Check
/// the full paid set without reserving capacity or confirming another seller.
pub(super) fn require_paid_capacity(
    c: &Connection,
    offers: &[Offer],
    model: &str,
    buyer: &str,
    now: i64,
    cap: Option<i64>,
    options: Options<'_>,
) -> Result<()> {
    let mut retry = options.resting;
    let mut retry_limited = retry.is_some();
    let mut busy = false;
    for (offer, load) in reachable(c, offers, model, buyer, options.closed, now)? {
        if cap.is_some_and(|cap| offer.coefficient_ppm > cap) {
            continue;
        }
        if load.until == 0 {
            if !load.busy {
                return Ok(());
            }
            busy = true;
        } else if load.until < i64::MAX && retry.is_none_or(|t| load.until < t) {
            retry = Some(load.until);
            retry_limited = load.reason.as_deref().is_some_and(limited);
        }
    }
    Err(if busy {
        unavailable(model, true)
    } else {
        unavailable_until(model, retry, now, retry_limited)
    })
}

#[cfg(test)]
pub(super) fn load(c: &Connection, o: &Offer, model: &str, now: i64) -> Result<Load> {
    load::batch(c, std::slice::from_ref(o), model, None, None, now)?
        .pop()
        .ok_or_else(inactive)
}

#[derive(Debug, Serialize, Deserialize)]
struct Confirmation {
    key: String,
    seq: i64,
    base_seq: i64,
    count: usize,
    digest: String,
}

/// An uncommitted target must never change the decryption boundary. Only
/// delivered terminal responses can claim a session. Keep just a prefix
/// digest and discard all foreign reasoning on an edited/branched history.
#[cfg(test)]
pub(super) fn confirm_session_tx(c: &Connection, a: &Attempt, now: i64) -> Result<()> {
    confirm(
        c,
        a.confirmation.as_ref(),
        &a.id,
        &a.order,
        &a.offer.share,
        &encode(&a.offer.binding)?,
        a.foreign_items,
        now,
    )
}
pub(super) fn pending_session(a: &Attempt) -> Result<Option<String>> {
    a.confirmation
        .as_ref()
        .map(|s| encode(&(s, a.foreign_items)))
        .transpose()
}
pub(super) fn verified_session_tx(c: &Connection, id: &str, at: i64) -> Result<()> {
    let row = c
        .query_row(
            "SELECT a.id,a.share_id,a.binding,t.session_json FROM token_market_orders o
 JOIN token_market_attempts a ON a.id=o.attempt_id JOIN token_market_contracts t ON t.order_id=o.id
 WHERE o.id=?1 AND t.session_json IS NOT NULL AND ?2<t.delivered_ms+3600000",
            params![id, at],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    if let Some((attempt, share, binding, raw)) = row {
        let (s, n): (Confirmation, usize) = decode(&raw)?;
        if !c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_sessions WHERE session_key=?1 AND confirmed_seq>=?2)",params![s.key,s.seq],|r|r.get::<_,bool>(0))?{
 confirm(c,Some(&s),&attempt,id,&share,&binding,n,at)?;
 }
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn confirm(
    c: &Connection,
    s: Option<&Confirmation>,
    attempt: &str,
    order: &str,
    share: &str,
    binding: &str,
    foreign: usize,
    now: i64,
) -> Result<()> {
    let Some(s) = s else {
        return Ok(());
    };
    c.execute("INSERT INTO token_market_sessions(session_key,share_id,binding,expires_ms,foreign_items,confirmed_seq,input_count,input_hash)
        SELECT ?1,?2,?3,?4,?5,?6,?7,?8
        FROM token_market_attempts a JOIN token_market_orders o ON o.attempt_id=a.id AND a.order_id=o.id
        WHERE a.seq=?6 AND a.id=?10 AND o.id=?11 AND a.dispatched_ms IS NOT NULL
          AND a.effect='success' AND a.result IN ('completed','truncated') AND o.status IN ('awaiting_usage','success')
        ON CONFLICT(session_key) DO UPDATE SET
            share_id=CASE WHEN confirmed_seq<?6 THEN ?2 ELSE share_id END,
            binding=CASE WHEN confirmed_seq<?6 THEN ?3 ELSE binding END,
            expires_ms=CASE WHEN confirmed_seq<?6 THEN ?4 ELSE expires_ms END,
            foreign_items=CASE WHEN confirmed_seq=?9 THEN ?5 ELSE ?7 END,
            input_count=?7,input_hash=CASE WHEN confirmed_seq=?9 THEN ?8 ELSE '' END,
            confirmed_seq=max(confirmed_seq,?6)
        WHERE confirmed_seq<?6 OR (confirmed_seq>?6 AND (share_id<>?2 OR binding<>?3))",
        params![s.key,share,binding,now+3_600_000,foreign,s.seq,s.count,s.digest,s.base_seq,attempt,order])?;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Options<'a> {
    pub prefer_pdf: bool,
    pub may_wait: bool,
    pub waited_ms: i64,
    pub class: &'static str,
    pub trace: Option<&'a Trace>,
    /// No further accounts for this buyer, who is suspected of losing some.
    pub closed: bool,
    /// When a Share that is left out for an account limit is due back.
    pub resting: Option<i64>,
}

/// Every Share looked at in one decision. It outlives a rollback, because a
/// refused request leaves nothing else behind.
pub(super) type Trace = std::cell::RefCell<Vec<Candidate>>;

/// One Share in a decision and what became of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Candidate {
    pub share: String,
    pub pool: String,
    pub supplier: Option<String>,
    pub ppm: Option<i64>,
    /// How much faster than counted by the Router it charges, per mille.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burn_milli: Option<i64>,
    /// `chosen`, `ready` for one that lost on rank, or why it was passed over.
    pub state: &'static str,
    pub reason: Option<String>,
    pub until: Option<i64>,
    pub active: i64,
    pub model_active: i64,
    pub capacity: Option<i64>,
    pub sticky: bool,
    /// One of the few accounts this buyer is normally spread over.
    pub member: bool,
    /// What kind of limit, when the reason alone does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<&'static str>,
}

impl Candidate {
    fn new(o: &Offer, load: &Load, ppm: i64, state: &'static str) -> Self {
        Self {
            share: o.share.clone(),
            pool: o.pool.clone(),
            supplier: Some(o.binding.supplier().to_owned()),
            ppm: Some(ppm),
            burn_milli: None,
            state,
            reason: load.reason.clone(),
            until: (load.until > 0 && load.until < i64::MAX).then_some(load.until),
            active: load.total,
            model_active: load.in_flight,
            capacity: load.capacity,
            sticky: false,
            member: false,
            detail: None,
        }
    }
    /// Not even offered: offline, unhealthy, out of quota and the like.
    pub fn excluded(
        share: &str,
        supplier: Option<&str>,
        ppm: Option<i64>,
        why: &str,
        detail: Option<&'static str>,
        until: Option<i64>,
    ) -> Self {
        Self {
            share: share.to_owned(),
            supplier: supplier.map(str::to_owned),
            ppm,
            state: "excluded",
            reason: Some(why.to_owned()),
            detail,
            until,
            ..Default::default()
        }
    }
}

/// Whether load and recent quality take part in the order for this model.
fn policy(model: &str) -> (bool, bool) {
    let policy = std::env::var("TOKENSWITCH_TOKEN_MARKET_SCHEDULER").unwrap_or_default();
    let enabled = std::env::var("TOKENSWITCH_TOKEN_MARKET_BALANCE_MODELS")
        .ok()
        .is_none_or(|list| list.split(',').any(|m| m.trim() == model));
    let pressure = enabled && policy != "shadow";
    (pressure, pressure && policy == "quality")
}

/// Offers in the order a new conversation would try them, with what stops each
/// one now and its index in `offers`. The first `ready` one is next.
pub(super) fn survey(
    c: &Connection,
    offers: &[Offer],
    model: &str,
    now: i64,
) -> Result<Vec<(usize, Candidate)>> {
    let (pressure, _) = policy(model);
    let mut manual = Manual::read(c, model)?;
    let burns = usage_check::Burns::read(c, "token")?;
    let list = |o: &Offer| {
        o.quote.as_ref().map_or(i128::from(o.coefficient_ppm), |q| {
            pricing::output_cost(&q.price, o.coefficient_ppm)
        })
    };
    let rows = offers
        .iter()
        .zip(load::batch(c, offers, model, None, None, now)?)
        .map(|(offer, load)| {
            let burn = burns.get(&offer.seller, offer.binding.supplier(), model);
            Choice {
                offer,
                binding: String::new(),
                distance: 2,
                tier: 0,
                rate: offer.coefficient_ppm,
                burn,
                cost: burned(list(offer), burn),
                load,
            }
        })
        .collect::<Vec<_>>();
    manual.compare(offers.iter().map(|o| (o.share.as_str(), list(o))));
    let order = ranking(&rows, &manual, now, pressure, false, 0);
    Ok(sorted(rows, &order)
        .iter()
        .zip(order)
        .map(|(x, i)| {
            let state = if x.load.until > 0 {
                "cooldown"
            } else if x.load.busy {
                "busy"
            } else {
                "ready"
            };
            let mut row = Candidate::new(x.offer, &x.load, x.rate, state);
            row.burn_milli = x.burn;
            (i, row)
        })
        .collect())
}

/// What an offer counts as when offers are compared: its list price, times what
/// its seller reports too much. Only the order follows it. The charge, the
/// reserve and the price limit of a Key stay on the list price.
fn burned(cost: i128, burn: Option<i64>) -> i128 {
    burn.map_or(cost, |b| cost * i128::from(b) / 1000)
}

/// Internal rollback signal. It never crosses the HTTP boundary.
pub(super) const WAIT: &str = "token_market_wait";

#[cfg(test)]
pub(super) fn allocate_tx(
    c: &Connection,
    order: &str,
    offers: &[Offer],
    session: Option<Session<'_>>,
    now: i64,
    confirm: &dyn Fn(&Offer) -> Result<bool>,
) -> Result<Attempt> {
    select_tx(c, order, offers, session, now, Options::default(), confirm)
}

struct Choice<'a> {
    offer: &'a Offer,
    binding: String,
    /// 0 for the Share this conversation lives on, 1 for another Share of the
    /// same account, 2 for everything else.
    distance: u8,
    /// 0 within the buyer's own accounts, then the order of borrowing.
    tier: usize,
    load: Load,
    rate: i64,
    burn: Option<i64>,
    /// See [`burned`].
    cost: i128,
}

impl<'a> Choice<'a> {
    fn rank(
        &self,
        manual: &Manual,
        pressure: bool,
        quality: bool,
        oldest: i64,
    ) -> (
        u8,
        i128,
        usize,
        usize,
        bool,
        i64,
        bool,
        bool,
        i64,
        i64,
        &'a str,
    ) {
        let l = &self.load;
        (
            // A running conversation does not follow the price.
            self.distance,
            manual.cost(&self.offer.share, self.cost),
            self.tier,
            manual.place(&self.offer.share),
            pressure && l.pressure,
            l.in_flight,
            quality && l.quality && l.turn > oldest,
            self.offer.search.is_none(),
            l.turn,
            l.share_turn,
            &self.offer.share,
        )
    }
}

pub(super) fn select_tx(
    c: &Connection,
    order: &str,
    offers: &[Offer],
    session: Option<Session<'_>>,
    now: i64,
    options: Options<'_>,
    confirm: &dyn Fn(&Offer) -> Result<bool>,
) -> Result<Attempt> {
    let (model,buyer):(String,String)=c.query_row("SELECT model,buyer FROM token_market_orders WHERE id=?1 AND status='active'
      AND deadline_ms>?2 AND cancel_ms IS NULL AND NOT EXISTS (SELECT 1 FROM token_market_attempts WHERE order_id=?1 AND finished_ms IS NULL)",
      params![order,now],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or_else(inactive)?;
    let used = c
        .prepare("SELECT pool FROM token_market_attempts WHERE order_id=?1")?
        .query_map(params![order], |r| r.get(0))?
        .collect::<crate::db::Result<HashSet<String>>>()?;
    if used.len() >= 3 {
        return Err(inactive());
    }
    let affinity:Option<(String,String,usize,i64,usize,String)>=c.query_row(
        "SELECT share_id,binding,foreign_items,confirmed_seq,input_count,input_hash FROM token_market_sessions
         WHERE session_key=?1 AND expires_ms>?2 AND confirmed_seq>0",
        params![session.map(|s|s.key),now],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    let home = match session {
        Some(s) => home::find(c, s.home, &model, now)?,
        None => None,
    };
    // Another account of the same conversation would lose its cache, so a full
    // home is worth the short wait that a cheaper Share gets.
    let mut absence = Absence::Missing;
    let mut full_home = false;
    let rates = billing::Rates::read(c, order)?;
    // Admission already filtered the initial candidates. A replacement gets
    // fresh listings and must exclude this order from its own reservation.
    let mut replacement;
    let offers = if let Some(started) = rates.trial_day
        && !used.is_empty()
    {
        trial::require_finance(c, &buyer)?;
        if !trial::enabled(c)? {
            return Err(inactive());
        }
        replacement = offers.to_vec();
        trial::filter(c, &mut replacement, &buyer, started, Some(order))?;
        replacement.as_slice()
    } else {
        offers
    };
    let loads = load::batch(c, offers, &model, Some(&buyer), Some(options.class), now)?;
    let limits = Limits::read();
    let group = group::read(
        c,
        &buyer,
        offers
            .iter()
            .zip(&loads)
            .filter(|(_, load)| !load.blocked)
            .map(|(o, _)| o),
        limits,
        options.closed,
        now,
    )?;
    let mut manual = Manual::read(c, &model)?;
    let burns = usage_check::Burns::read(c, "token")?;
    if manual.active() {
        manual.compare(offers.iter().filter_map(|o| {
            let (cost, rate) = rates.effective(o);
            (rates.cap.is_none_or(|cap| rate <= cap)).then_some((o.share.as_str(), cost))
        }));
    }
    let mut full_member: Option<i128> = None;
    let mut choices = Vec::new();
    let mut rejected = std::collections::BTreeMap::<&str, usize>::new();
    let mut retry = options.resting;
    let mut retry_limited = retry.is_some();
    let mut busy_cost = None;
    let mut probing = false;
    let mut over = None;
    let mut affordable_wait = false;
    // A failed first supplier can disappear before the replacement.
    // Keep the earlier comparison price in the audit and buyer receipt.
    let mut lowest = (i128::MAX, i64::MAX);
    if !used.is_empty() && let Some((cost, ppm)) = c.query_row(
        "SELECT decision_json->>'lowestCost',decision_json->>'lowestPpm' FROM token_market_attempts
         WHERE order_id=?1 AND decision_json->>'lowestCost' IS NOT NULL ORDER BY position DESC LIMIT 1",
        params![order],|r|Ok((r.get::<_,String>(0)?, r.get(1)?))).optional()? {
        lowest = (cost.parse().map_err(|_| pricing::invalid())?, ppm);
    }
    let mut available = HashSet::new();
    let note = |o: &Offer, load: &Load, rate: i64, state: &'static str| {
        if let Some(trace) = options.trace {
            let mut x = Candidate::new(o, load, rate, state);
            x.burn_milli = burns.get(&o.seller, o.binding.supplier(), &model);
            x.member = limits.group > 0 && !load.blocked && group.tier(&o.pool) == 0;
            trace.borrow_mut().push(x);
        }
    };
    let mark = |share: &str, state: &'static str, sticky: bool| {
        if let Some(trace) = options.trace
            && let Some(x) = trace.borrow_mut().iter_mut().find(|x| x.share == share)
        {
            x.state = state;
            x.sticky = sticky;
        }
    };
    for (o, load) in offers.iter().zip(loads) {
        let (list_cost, rate) = rates.effective(o);
        let burn = burns.get(&o.seller, o.binding.supplier(), &model);
        let cost = burned(list_cost, burn);
        let at_home = home.as_ref().is_some_and(|h| h.share == o.share);
        if at_home {
            absence = if used.contains(&o.pool) {
                home::declined(c, order, &o.pool)?
            } else if load.busy && load.until == 0 && !load.blocked {
                Absence::Busy
            } else {
                Absence::Gone
            };
        }
        if load.blocked {
            note(o, &load, rate, "blocked");
            *rejected.entry("blocked").or_default() += 1;
            continue;
        }
        if rates.cap.is_none_or(|cap| rate <= cap) {
            lowest = lowest.min((cost, usage_check::real(rate, burn)));
        }
        if used.contains(&o.pool) {
            note(o, &load, rate, "tried");
            *rejected.entry("tried").or_default() += 1;
            continue;
        }
        if group.refuses(o) {
            note(o, &load, rate, "reach");
            *rejected.entry("reach").or_default() += 1;
            continue;
        }
        let tier = group.tier(&o.pool);
        if rates.cap.is_some_and(|cap| rate > cap) {
            if load.until == 0 && !load.busy {
                over = Some(over.map_or((list_cost, rate), |min: (i128, i64)| {
                    min.min((list_cost, rate))
                }))
            }
            note(o, &load, rate, "price");
            *rejected.entry("price").or_default() += 1;
            continue;
        }
        affordable_wait |= load.busy || (0 < load.until && load.until < i64::MAX);
        if load.until > 0 {
            if load.until < i64::MAX && retry.is_none_or(|t| load.until < t) {
                retry = Some(load.until);
                retry_limited = load.reason.as_deref().is_some_and(limited);
            }
            note(o, &load, rate, "cooldown");
            *rejected.entry("cooldown").or_default() += 1;
            continue;
        }
        if load.busy {
            // A probe qualifies for the queue, never for a price or affinity
            // wait when another seller could take this request now.
            if load.reason.as_deref() == Some("probing") {
                probing = true;
            } else {
                full_home |= at_home;
                let cost = manual.cost(&o.share, cost);
                if tier == 0 {
                    full_member = Some(full_member.map_or(cost, |x: i128| x.min(cost)));
                }
                busy_cost = Some(busy_cost.map_or(cost, |x: i128| x.min(cost)));
            }
            note(o, &load, rate, "busy");
            *rejected.entry("busy").or_default() += 1;
            continue;
        }
        let binding = encode(&o.binding)?;
        let distance = match &home {
            Some(h) if h.share == o.share => 0,
            Some(h) if h.pool == o.pool => 1,
            _ => 2,
        };
        available.insert(&o.pool);
        note(o, &load, rate, "ready");
        choices.push(Choice {
            cost,
            rate,
            burn,
            offer: o,
            load,
            distance,
            tier,
            binding,
        });
    }
    let (pressure, quality) = policy(&model);
    // Even a degraded pool gets regular turns. No quality penalty for a
    // pool without recent same-class samples.
    let oldest =
        choices.iter().map(|x| x.load.turn).max().unwrap_or(0) - 4 * available.len() as i64;
    let best = |pressure, quality| {
        ranking(&choices, &manual, now, pressure, quality, oldest)
            .first()
            .map(|i| choices[*i].offer.share.clone())
    };
    let original = best(false, false);
    let balanced = best(true, false);
    let adjusted = best(true, true);
    let ranked = ranking(&choices, &manual, now, pressure, quality, oldest);
    // What would have come first without the order set by hand.
    let unordered = manual.active().then(|| {
        ranking(&choices, &Manual::default(), now, pressure, quality, oldest)
            .first()
            .map(|i| choices[*i].offer.share.clone())
    });
    // Confirm normal suppliers first. A maintained Client remains the fallback
    // when all other offers were ineligible or fail seller confirmation.
    let mut choices = sorted(choices, &ranked);
    // Only eligible offers reach here. Keep their relative order for both
    // groups, so a failed seller confirmation can still fall back normally.
    if options.prefer_pdf {
        choices.sort_by_key(|x| {
            let b = &x.offer.binding;
            !b.api.reads_pdf(b.supplier())
        });
    }
    let mut chosen = None;
    for choice in choices {
        if confirm(choice.offer)? {
            chosen = Some(choice);
            break;
        }
        mark(&choice.offer.share, "seller", false);
        *rejected.entry("seller").or_default() += 1;
    }
    let settled = chosen.as_ref().is_some_and(|x| x.distance == 0);
    // Only an initial dispatch with no alternative may enter the longer
    // queue. Price, home, group and replacement waits stay on the short path.
    let busy = probing || busy_cost.is_some();
    if chosen.is_none() && used.is_empty() && busy {
        return Err(unavailable(&model, true));
    }
    if options.may_wait
        && !settled
        && (full_home
            // Borrowing widens the circle, so its own accounts get a moment.
            || chosen
                .as_ref()
                .is_some_and(|x| x.tier > 0
                    && full_member
                        .is_some_and(|price| manual.cost(&x.offer.share, x.cost) >= price))
            || busy_cost.is_some_and(|price| {
                chosen
                    .as_ref()
                    .is_none_or(|x| manual.cost(&x.offer.share, x.cost) > price)
            }))
    {
        return Err(AppError::Coded {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            code: WAIT,
            message: "Capacity is temporarily busy".into(),
            details: json!({}),
        });
    }
    let Some(Choice {
        offer,
        load,
        distance,
        tier,
        binding,
        cost,
        rate,
        burn,
    }) = chosen
    else {
        // An affordable supplier in cooldown still offers a way to retry.
        if !affordable_wait && let Some((_, rate)) = over {
            rates.check(rate)?;
        }
        return Err(if busy {
            unavailable(&model, true)
        } else {
            unavailable_until(&model, retry, now, retry_limited)
        });
    };
    let sticky = distance == 0;
    // Only an unchanged binding proves who wrote the history.
    let confirmed = affinity
        .as_ref()
        .is_some_and(|(share, b, ..)| share == &offer.share && b == &binding);
    mark(&offer.share, "chosen", sticky);
    let mut decision = json!({
        "class":options.class,"ceilingPpm":rates.cap,"offered":offers.len(),"eligiblePools":available.len(),"rejected":rejected,
        "sticky":sticky,"borrowed":tier>0,"coefficientPpm":rate,"lowestPpm":lowest.1,"lowestCost":lowest.0.to_string(),"aboveLowest":cost>lowest.0,"waitedMs":options.waited_ms,
        "pressure":load.pressure,"degraded":load.quality,"modelActive":load.in_flight,"poolActive":load.total,"capacity":load.capacity,
        "policy":if quality{"quality"}else if pressure{"balanced"}else{"shadow"},
        "shadowDiffers":original!=balanced,"qualityDiffers":adjusted!=balanced,
        "reason":if sticky{"session"}else if unordered.is_some_and(|x|x.as_ref()!=Some(&offer.share)){"order"}else if cost>lowest.0 {"fallback"}else if original.as_ref()!=Some(&offer.share){"balance"}else{"rotation"}
    });
    if let Some(burn) = burn {
        decision["burnMilli"] = json!(burn);
    }
    if rates.trial_day.is_some()
        && (!offer.allow_trial || offer.seller == buyer || offer.search.is_some())
    {
        return Err(inactive());
    }
    let (terms, reserve, trial_reserve) = billing::quote_tx(
        c,
        order,
        &rates,
        offer.binding.supplier(),
        rate,
        now,
        offer.quote.as_deref(),
    )?;
    group::touch(c, &buyer, offer, now)?;
    let id = Uuid::new_v4().to_string();
    let first_check = offer.unconfirmed && load.circuits[0].generation == 0;
    for (i, scope) in scopes(&offer.pool, &model, offer.binding.api)
        .iter()
        .enumerate()
    {
        let gate = &load.circuits[i];
        if gate.failures > 0 || (i == 0 && first_check) {
            let claimed = c.execute(
                "INSERT INTO token_market_circuits(scope,probe,touched_ms) VALUES(?1,?2,?3)
                ON CONFLICT(scope) DO UPDATE SET probe=?2,touched_ms=?3
                WHERE probe IS NULL AND generation=?4 AND (until_ms<=?3 OR
                  (reason='model_denied' AND ?5>touched_ms AND ?5<=?3))",
                params![scope, id, now, gate.generation, offer.confirmed_at_ms],
            )?;
            if claimed != 1 {
                return Err(inactive());
            }
        }
    }
    c.execute("INSERT INTO token_market_attempts(id,order_id,position,seller,share_id,model,pool,binding,generation,account_generation,started_ms,decision_json,schedule_revision,window_start_ms,window_end_ms,order_deadline_ms,admission_version)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,(SELECT deadline_ms FROM token_market_orders WHERE id=?2),1)",
        params![id,order,(used.len()+1) as i64,offer.seller,offer.share,model,offer.pool,binding,load.circuits[0].generation,load.circuits[1].generation,now,encode(&decision)?,offer.window.revision,offer.window.start,offer.window.end])?;
    let seq = c.last_insert_rowid();
    c.execute("INSERT INTO token_market_turns VALUES(?1,?2,?3) ON CONFLICT(model,pool) DO UPDATE SET last_turn=?3",params![model,offer.pool,seq])?;
    c.execute(
        "UPDATE token_market_orders SET attempt_id=?2,seller=?3,share_id=?4,
            supplier=?5,terms_json=?6,reserve_units=?7,trial_reserve_units=?9,search_count=0,search_state=CASE WHEN search_state>=2 THEN ?8 ELSE search_state END WHERE id=?1",
        params![
            order,
            id,
            offer.seller,
            offer.share,
            offer.binding.supplier(),
            terms,
            reserve,if offer.search.is_some(){3}else{2},trial_reserve
        ],
    )?;
    let mut foreign_items = usize::MAX;
    let confirmation = if let Some(Session {
        key,
        input,
        home: id,
    }) = session
    {
        home::settle(
            c,
            id,
            &model,
            home.as_ref(),
            absence,
            (&offer.share, &offer.pool),
            now,
        )?;
        let digest = |turns: &[String]| hash(turns.concat());
        foreign_items = input.len();
        if let Some((_, _, n, _, count, previous)) = &affinity
            && confirmed
            && *count > 0
            && *count <= input.len()
            && digest(&input[..*count]) == *previous
        {
            foreign_items = (*n).min(input.len());
        }
        Some(Confirmation {
            key: key.to_owned(),
            seq,
            count: input.len(),
            digest: digest(input),
            base_seq: affinity.map_or(0, |a| a.3),
        })
    } else {
        None
    };
    Ok(Attempt {
        id,
        order: order.into(),
        model,
        offer: offer.clone(),
        recovering: !first_check && load.circuits.iter().any(|gate| gate.failures > 0),
        foreign_items,
        confirmation,
    })
}

/// A single indexed write even when both gates were claimed. A newer
/// generation cannot own this attempt's ID. Keep the physical slot and hold.
pub(super) fn yield_probe(c: &Connection, a: &Attempt) -> Result<bool> {
    Ok(c.execute(
        "UPDATE token_market_circuits SET probe=NULL WHERE probe=?1",
        params![a.id],
    )? > 0)
}

/// Delivery can release a slot well before verification or settlement.
/// Signal only the first transition. The admission lock fences readers until
/// commit, and a rollback can cause at most an unnecessary re-check.
pub(super) fn release_tx(
    c: &Connection,
    id: &str,
    now: i64,
    reason: &str,
    effect: Option<&str>,
    http: Option<u16>,
) -> Result<()> {
    let model: Option<String> = c
        .query_row(
            "UPDATE token_market_attempts SET finished_ms=?2,result=?3,effect=coalesce(?4,effect),
         http_status=coalesce(?5,http_status) WHERE id=?1 AND finished_ms IS NULL RETURNING model",
            params![id, now, reason, effect, http.map(i64::from)],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(model) = model {
        queue::QUEUE.released(&model);
    } else if let Some(effect) = effect.filter(|e| *e != "verifying") {
        c.execute(
            "UPDATE token_market_attempts SET result=?2,effect=?3,http_status=?4
                   WHERE id=?1 AND effect='verifying'",
            params![id, reason, effect, http.map(i64::from)],
        )?;
    }
    Ok(())
}

// Bound the scan on token_market_recent_quality before filtering by API.
// Walk backwards from each actual trip (retry_at_ms), ignoring late results
// for a generation that had already closed. Missing history cannot escalate.
fn another_buyer_failed(
    c: &Connection,
    id: &str,
    pool: &str,
    model: &str,
    api: Api,
    gate: &Circuit,
) -> Result<bool> {
    let mut stmt = c.prepare(
        "SELECT a.generation,a.effect,a.retry_at_ms IS NOT NULL,
                o.buyer<>(SELECT buyer FROM token_market_orders WHERE id=
                    (SELECT order_id FROM token_market_attempts WHERE id=?1))
         FROM (SELECT seq,order_id,generation,effect,retry_at_ms,finished_ms,binding
               FROM token_market_attempts WHERE pool=?2 AND model=?3 ORDER BY seq DESC LIMIT 64) a
         JOIN token_market_orders o ON o.id=a.order_id
         WHERE a.generation BETWEEN ?4 AND ?5 AND coalesce(a.binding->>'api','responses')=?6
           AND a.effect IN ('model','suspect','success')
         ORDER BY a.generation DESC,
           CASE WHEN a.effect='success' THEN coalesce(o.settled_ms,a.finished_ms) ELSE a.finished_ms END DESC,
           o.settlement_seq DESC,a.seq DESC")?;
    let mut trip = None;
    let rows = stmt.query_map(
        params![
            id,
            pool,
            model,
            gate.generation - gate.failures,
            gate.generation - 1,
            api.id()
        ],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, bool>(3)?,
            ))
        },
    )?;
    for row in rows {
        let (generation, effect, cooled, different) = row?;
        if cooled {
            trip = Some(generation);
        }
        if trip != Some(generation) {
            continue;
        }
        if effect == "success" {
            break;
        }
        if different && effect == "model" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Full answers of this generation still wait a few seconds for their receipt
/// before they count as a success. Whether there is one, and whether it came
/// after the last failure.
fn answered(
    c: &Connection,
    id: &str,
    pool: &str,
    model: &str,
    api: Api,
    generation: i64,
) -> Result<(bool, bool)> {
    Ok(c.query_row(
        "SELECT coalesce(max(finished_ms) FILTER (WHERE effect='verifying'),-1),
                coalesce(max(finished_ms) FILTER (WHERE effect IN ('model','suspect') AND id<>?5),-1)
         FROM (SELECT id,generation,effect,finished_ms,binding FROM token_market_attempts
               WHERE pool=?1 AND model=?2 ORDER BY seq DESC LIMIT 64)
         WHERE generation=?3 AND coalesce(binding->>'api','responses')=?4",
        params![pool, model, generation, api.id(), id],
        |r| {
            let (answer, failure): (i64, i64) = (r.get(0)?, r.get(1)?);
            Ok((answer >= 0, answer >= 0 && answer >= failure))
        },
    )?)
}

pub(super) fn finish_tx(
    c: &Connection,
    id: &str,
    effect: Effect,
    reason: &str,
    http: Option<u16>,
    retry_at: i64,
    now: i64,
) -> Result<()> {
    let Some((pool, model, mg, ag,share,binding,verifying)) = c
        .query_row(
            "SELECT pool,model,generation,account_generation,share_id,binding,effect IS 'verifying' FROM token_market_attempts
        WHERE id=?1 AND (finished_ms IS NULL OR effect='verifying')",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,bool>(6)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    let binding: Binding = decode(&binding)?;
    let mut resume = load::rest(c, &share, &binding, &model, effect, reason, now, retry_at)?;
    release_tx(c, id, now, reason, Some(effect.name()), http)?;
    // Required receipt failures arrive via verifying and still trip immediately.
    let ordinary = effect == Effect::Model
        && !verifying
        && retry_at <= now
        && !matches!(reason, "model_capacity" | "model_throttled");
    let mut released_probe = false;
    for (i, scope) in scopes(&pool, &model, binding.api).iter().enumerate() {
        let g = [mg, ag][i];
        let gate = circuit(c, scope)?;
        if gate.generation != g {
            continue;
        }
        let probing = gate.probe.as_deref() == Some(id);
        // A peer may have claimed the next probe since our first output.
        // The generation check above fences both the success and the failure.
        let recovering = gate.failures > 0;
        let recovered = effect == Effect::Success && (probing || recovering);
        released_probe |= probing || (recovered && gate.probe.is_some());
        let (answered, reset) = if i == 0
            && (ordinary || effect == Effect::Suspect)
            && (recovering || gate.suspects > 0)
        {
            answered(c, id, &pool, &model, binding.api, g)?
        } else {
            (false, false)
        };
        let suspects = if reset { 0 } else { gate.suspects };
        let weight = if ordinary { SUSPECT_LIMIT - 1 } else { 1 };
        let fail = if i == 0 {
            match effect {
                Effect::Model | Effect::Suspect => {
                    (effect == Effect::Model && !ordinary)
                        || (recovering && !answered)
                        || (effect == Effect::Suspect && probing && !recovering)
                        || suspects + weight >= SUSPECT_LIMIT
                }
                Effect::Denied => true,
                _ => false,
            }
        } else {
            effect == Effect::Account
        };
        if fail {
            // Nobody tells the Router that a seller signed in again, so a
            // refused account is tried at least every half hour.
            let most = if reason == "account_refused" { 2 } else { 5 };
            let prior = if ordinary
                && gate.failures > 0
                && (answered || !another_buyer_failed(c, id, &pool, &model, binding.api, &gate)?)
            {
                0
            } else {
                gate.failures
            };
            let n = prior.min(most) as usize;
            let until = if effect == Effect::Denied {
                i64::MAX
            } else {
                retry_at.max(now + [1, 10, 30, 60, 180, 360][n] * 60_000)
            };
            resume = Some(until);
            c.execute("INSERT INTO token_market_circuits(scope,generation,failures,until_ms,reason,touched_ms)
                VALUES(?1,1,1,?2,?3,?4) ON CONFLICT(scope) DO UPDATE SET generation=generation+1,failures=?6,
                suspects=0,until_ms=?2,probe=NULL,reason=?3,touched_ms=?4 WHERE generation=?5",params![scope,until,reason,now,g,prior+1])?;
            continue;
        }
        if i == 0 && (ordinary || effect == Effect::Suspect) {
            c.execute(
                "INSERT INTO token_market_circuits(scope,suspects,touched_ms) VALUES(?1,?3,?2)
                ON CONFLICT(scope) DO UPDATE SET suspects=?3",
                params![scope, now, suspects + weight],
            )?;
        } else if i == 0 && effect == Effect::Success && gate.suspects > 0 {
            c.execute(
                "UPDATE token_market_circuits SET suspects=0 WHERE scope=?1",
                params![scope],
            )?;
        } else if (i == 1 && effect == Effect::Busy) || (i == 0 && effect == Effect::Throttled) {
            let rest_until = if effect == Effect::Throttled {
                retry_at.clamp(now + BUSY_REST_MS, now + 86_400_000)
            } else {
                retry_at.clamp(now + BUSY_REST_MS, now + 60_000)
            };
            resume = Some(rest_until);
            c.execute("INSERT INTO token_market_circuits(scope,until_ms,reason,touched_ms) VALUES(?1,?2,?3,?4)
                ON CONFLICT(scope) DO UPDATE SET until_ms=?2,reason=?3,touched_ms=?4 WHERE until_ms<?2",
                params![scope,rest_until,reason,now])?;
        }
        if recovered {
            // After yielding, a newer probe may have met a rate limit while
            // this answer was still being written. Keep that later rest.
            let rests = !probing && gate.until > now;
            c.execute(
                "UPDATE token_market_circuits SET generation=generation+1,failures=0,probe=NULL,touched_ms=?2,
                    until_ms=CASE WHEN ?4 THEN until_ms ELSE 0 END,reason=CASE WHEN ?4 THEN reason ELSE '' END
                 WHERE scope=?1 AND generation=?3",
                params![scope, now, g, rests],
            )?;
        } else if probing {
            c.execute("UPDATE token_market_circuits SET probe=NULL,touched_ms=?3 WHERE scope=?1 AND probe=?2 AND generation=?4",params![scope,id,now,g])?;
        }
    }
    if let Some(until) = resume {
        c.execute(
            "UPDATE token_market_attempts SET retry_at_ms=?2 WHERE id=?1",
            params![id, until],
        )?;
    }
    // Delivery already freed the physical slot. Verification can be the
    // transition that makes a first-time seller eligible again.
    if verifying && released_probe {
        queue::QUEUE.released(&model);
    }
    Ok(())
}

impl Effect {
    fn name(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Neutral => "neutral",
            Self::Denied => "denied",
            Self::Account => "account",
            Self::Model => "model",
            Self::Busy => "account_busy",
            Self::Throttled => "throttled",
            Self::Grant => "grant",
            Self::Share => "share",
            Self::Binding => "binding",
            Self::Client => "client",
            Self::Suspect => "suspect",
        }
    }
}
