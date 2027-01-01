//! Group buying: buyers reserve a month of quota on a kind of subscription the
//! seller will buy only if enough of them come. Their money stays in their own
//! wallets, reserved, until a Share with exactly that plan is behind it. From
//! then on each member is an ordinary subscription that starts the next day.
use super::*;
use crate::{
    market_reconcile::{FinanceScope, ensure_finance_scopes_safe_tx},
    market_wallet,
};
use orders::Buyer;

const DELIVER_MS: i64 = DAY_MS;
const REMIND_MS: i64 = 6 * HOUR_MS;
/// After leaving buyers waiting for nothing a seller cannot start another one.
const BLOCK_MS: i64 = 7 * DAY_MS;
const MAX_CLOSE_DAYS: i64 = 7;
const MAX_RUNNING: i64 = 3;
/// How long both sides still see one that is over.
const SHOWN_MS: i64 = 30 * DAY_MS;

/// A subscription whose tier its Client reports, so that what arrives can be
/// checked against what was promised. `levels` are normalized with `level`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Plan {
    pub id: &'static str,
    #[serde(rename = "subscriptionLevel")]
    pub name: &'static str,
    #[serde(rename = "appType")]
    pub app: &'static str,
    pub category: &'static str,
    #[serde(skip)]
    family: &'static str,
    #[serde(skip)]
    levels: &'static [&'static str],
}

macro_rules! plan {
    ($id:literal, $name:literal, $app:literal, $category:literal, $family:literal, $levels:expr) => {
        Plan {
            id: $id,
            name: $name,
            app: $app,
            category: $category,
            family: $family,
            levels: &$levels,
        }
    };
}

#[rustfmt::skip]
pub(super) const PLANS: [Plan; 8] = [
    plan!("chatgpt_pro_20x", "ChatGPT Pro 20x", "codex", "openai", "family.openai_oauth", ["chatgptpro20x", "pro20x", "pro"]),
    plan!("chatgpt_pro_5x", "ChatGPT Pro 5x", "codex", "openai", "family.openai_oauth", ["chatgptpro5x", "pro5x", "prolite"]),
    plan!("chatgpt_plus", "ChatGPT Plus", "codex", "openai", "family.openai_oauth", ["chatgptplus", "plus"]),
    plan!("claude_max_20x", "Claude Max 20x", "claude", "anthropic", "family.claude_oauth", ["claudemax20x", "max20x", "defaultclaudemax20x"]),
    plan!("claude_max_5x", "Claude Max 5x", "claude", "anthropic", "family.claude_oauth", ["claudemax5x", "max5x", "defaultclaudemax5x"]),
    plan!("claude_pro", "Claude Pro", "claude", "anthropic", "family.claude_oauth", ["claudepro", "pro", "defaultclaudepro"]),
    plan!("supergrok_heavy", "SuperGrok Heavy", "codex", "xai", "family.grok_oauth", ["supergrokheavy"]),
    plan!("supergrok", "SuperGrok", "codex", "xai", "family.grok_oauth", ["supergrok", "grokpro"]),
];

fn plan(id: &str) -> Result<&'static Plan> {
    PLANS.iter().find(|plan| plan.id == id).ok_or_else(|| {
        invalid(
            "DAILY_POOL_TERMS_INVALID",
            "Choose one of the offered subscriptions",
            json!({}),
        )
    })
}

fn level(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl Plan {
    /// Does this Share run on exactly the promised subscription?
    fn covers(&self, share: &crate::share_market::daily::DailyShare) -> bool {
        share.app == self.app
            && share.capability.as_ref().is_some_and(|capability| {
                capability
                    .agent_compatibility
                    .as_ref()
                    .and_then(|found| found.family_id.as_deref())
                    == Some(self.family)
                    && capability
                        .subscription_level
                        .as_deref()
                        .is_some_and(|name| self.levels.contains(&level(name).as_str()))
            })
    }
}

/// Both plans are of one family and `a` gives less. They are listed from the
/// largest to the smallest.
pub(super) fn smaller(a: &str, b: &str) -> bool {
    let place = |id: &str| PLANS.iter().position(|plan| plan.id == id);
    match (place(a), place(b)) {
        (Some(a), Some(b)) => a > b && PLANS[a].family == PLANS[b].family,
        _ => false,
    }
}

/// The plan a Share could deliver, for offering it in the right place.
pub(super) fn plan_of(share: &crate::share_market::daily::DailyShare) -> Option<&'static str> {
    PLANS
        .iter()
        .find(|plan| plan.covers(share))
        .map(|plan| plan.id)
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Input {
    pub plan: String,
    pub terms: offers::Terms,
    pub target_daily_usd: i64,
    pub close_in_days: i64,
}

#[derive(Debug, Clone)]
struct Pool {
    id: String,
    seller: String,
    seller_email: String,
    plan: String,
    terms: offers::Terms,
    target: i64,
    status: String,
    closes: i64,
    bind_by: Option<i64>,
    offer: Option<String>,
    end_reason: Option<String>,
    ended: Option<i64>,
    created: i64,
}

const POOL: &str = "id,provider_user_id,provider_email,plan,total_daily_usd,min_daily_usd,rate_milli,trial_enabled,\
    target_daily_usd,status,closes_ms,bind_by_ms,offer_id,end_reason,ended_ms,created_ms";

fn pool_row(r: &Row<'_>) -> crate::db::Result<Pool> {
    Ok(Pool {
        id: r.get(0)?,
        seller: r.get(1)?,
        seller_email: r.get(2)?,
        plan: r.get(3)?,
        terms: offers::Terms {
            total_daily_usd: r.get(4)?,
            min_daily_usd: r.get(5)?,
            rate_milli: r.get(6)?,
            allow_seven_days: None,
            allow_web_search: None,
            trial_enabled: r.get(7)?,
            whole: false,
        },
        target: r.get(8)?,
        status: r.get(9)?,
        closes: r.get(10)?,
        bind_by: r.get(11)?,
        offer: r.get(12)?,
        end_reason: r.get(13)?,
        ended: r.get(14)?,
        created: r.get(15)?,
    })
}

fn pool(c: &Connection, id: &str) -> Result<Pool> {
    c.batch_row(
        By::Pool,
        &format!(
            "SELECT {POOL},id FROM share_daily_pools WHERE id IN (SELECT value FROM json_each(?1))"
        ),
        params![id],
        pool_row,
    )
    .optional()?
    .ok_or_else(|| missing("group"))
}

struct Member {
    id: String,
    buyer: Buyer,
    daily: i64,
    amount: i64,
    bps: i64,
    version: i64,
    hold: String,
    status: String,
    sub: Option<String>,
}

const MEMBER: &str = "id,buyer_user_id,buyer_email,daily_usd,amount_units,commission_bps,commission_version,hold_id,\
    status,subscription_id";

fn member_row(r: &Row<'_>) -> crate::db::Result<Member> {
    Ok(Member {
        id: r.get(0)?,
        buyer: Buyer {
            id: r.get(1)?,
            email: r.get(2)?,
        },
        daily: r.get(3)?,
        amount: r.get(4)?,
        bps: r.get(5)?,
        version: r.get(6)?,
        hold: r.get(7)?,
        status: r.get(8)?,
        sub: r.get(9)?,
    })
}

/// Everyone still in, in the order they came.
fn members(c: &Connection, pool: &str) -> Result<Vec<Member>> {
    Ok(c.batch_rows(
        By::Pool,
        &format!(
            "SELECT {MEMBER},pool_id FROM share_daily_pool_members WHERE pool_id IN (SELECT value FROM json_each(?1)) AND status='held' ORDER BY created_ms,id"
        ),
        params![pool],
        member_row,
    )?)
}

fn taken(members: &[Member]) -> i64 {
    members.iter().map(|member| member.daily).sum()
}

fn owned(c: &Connection, seller: &str, id: &str) -> Result<Pool> {
    let p = pool(c, id)?;
    if p.seller != seller {
        return Err(missing("group"));
    }
    Ok(p)
}

fn over(p: &Pool) -> AppError {
    conflict(
        "DAILY_POOL_CLOSED",
        "This group is no longer open",
        json!({"status": p.status, "reason": p.end_reason}),
    )
}

/// Until when this seller may not start another group.
fn blocked_until(c: &Connection, seller: &str, ts: i64) -> Result<Option<i64>> {
    let last: Option<i64> = c.query_row(
        "SELECT MAX(ended_ms) FROM share_daily_pools WHERE provider_user_id=?1 AND end_reason IN ('not_delivered','gave_up')",
        params![seller],
        |r| r.get(0),
    )?;
    Ok(last.map(|at| at + BLOCK_MS).filter(|until| *until > ts))
}

pub(super) fn create(
    c: &Connection,
    seller: &offers::Seller,
    input: &Input,
    ts: i64,
) -> Result<String> {
    let policy = require_new_rental(c)?;
    let plan = plan(&input.plan)?;
    let terms = &input.terms;
    if terms.whole {
        return Err(invalid(
            "DAILY_POOL_TERMS_INVALID",
            "A group shares one Share; it cannot be rented as a whole",
            json!({}),
        ));
    }
    offers::check(terms, &policy)?;
    if input.target_daily_usd % STEP_USD != 0
        || !(terms.min_daily_usd..=terms.total_daily_usd).contains(&input.target_daily_usd)
        || !(1..=MAX_CLOSE_DAYS).contains(&input.close_in_days)
    {
        return Err(invalid(
            "DAILY_POOL_TERMS_INVALID",
            "Check the target and the closing time",
            json!({"maxCloseDays": MAX_CLOSE_DAYS}),
        ));
    }
    // Otherwise the last place could be taken before the target is met.
    if terms.min_daily_usd * policy.max_buyers < input.target_daily_usd {
        return Err(invalid(
            "DAILY_POOL_MINIMUM_TOO_SMALL",
            "The largest number of buyers could miss the target at this minimum",
            json!({"maxBuyers": policy.max_buyers,
                "minDailyUsd": (input.target_daily_usd + policy.max_buyers * STEP_USD - 1)
                    / (policy.max_buyers * STEP_USD) * STEP_USD}),
        ));
    }
    if let Some(until) = blocked_until(c, &seller.id, ts)? {
        return Err(conflict(
            "DAILY_POOL_BLOCKED",
            "An earlier group was not delivered",
            json!({"untilMs": until}),
        ));
    }
    let running: i64 = c.query_row(
        "SELECT COUNT(*) FROM share_daily_pools WHERE provider_user_id=?1 AND status IN ('open','reached')",
        params![seller.id],
        |r| r.get(0),
    )?;
    if running >= MAX_RUNNING {
        return Err(conflict(
            "DAILY_POOL_LIMIT",
            "Finish one of the running groups first",
            json!({"max": MAX_RUNNING}),
        ));
    }
    // Nothing that is missing here may surprise the seller on the last day.
    offers::require_seller(c, seller, ts)?;
    let new = id("sdg");
    c.execute(
        "INSERT INTO share_daily_pools(id,provider_user_id,provider_email,plan,total_daily_usd,min_daily_usd,rate_milli,
         trial_enabled,target_daily_usd,status,closes_ms,created_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'open',?10,?11)",
        params![
            new,
            seller.id,
            seller.email.to_ascii_lowercase(),
            plan.id,
            terms.total_daily_usd,
            terms.min_daily_usd,
            terms.rate_milli,
            terms.trial_enabled,
            input.target_daily_usd,
            ts + input.close_in_days * DAY_MS,
            ts
        ],
    )?;
    event(
        c,
        &new,
        &seller.id,
        "pool_created",
        json!({"plan": plan.id, "targetDailyUsd": input.target_daily_usd, "terms": offers::detail(terms)}),
        ts,
    )?;
    Ok(new)
}

/// Everything that must hold for this buyer to reserve this amount.
fn admit(c: &Connection, p: &Pool, buyer: &Buyer, daily: i64, ts: i64) -> Result<()> {
    let policy = require_new_rental(c)?;
    let open = match p.status.as_str() {
        "open" => p.closes > ts,
        "reached" => p.bind_by.is_some_and(|by| by > ts),
        _ => false,
    };
    if !open {
        return Err(over(p));
    }
    if p.seller == buyer.id || p.seller_email.eq_ignore_ascii_case(&buyer.email) {
        return Err(conflict(
            "DAILY_OWN_SHARE",
            "You cannot join your own group",
            json!({}),
        ));
    }
    if !crate::market_access::listed_share_allowed_tx(c, &p.seller, &buyer.id, &buyer.email)? {
        return Err(AppError::coded_forbidden(
            "DAILY_NOT_FOR_THIS_BUYER",
            "The seller does not sell to this account",
            json!({"reason": "not_for_you"}),
        ));
    }
    let members = members(c, &p.id)?;
    if members.iter().any(|member| member.buyer.id == buyer.id) {
        return Err(conflict(
            "DAILY_POOL_JOINED",
            "You are already in this group",
            json!({}),
        ));
    }
    orders::fits_in(
        p.terms.min_daily_usd.max(policy.min_daily_usd),
        p.terms.total_daily_usd - taken(&members),
        members.len() as i64,
        &policy,
        daily,
    )?;
    ensure_finance_scopes_safe_tx(
        c,
        &[
            FinanceScope::User(&buyer.id),
            FinanceScope::Provider(&p.seller),
        ],
    )
}

pub(crate) fn can_join(c: &Connection, buyer: &Buyer, id: &str, ts: i64) -> Result<bool> {
    let p = pool(c, id)?;
    let min = p.terms.min_daily_usd.max(policy(c)?.min_daily_usd);
    let left = p.terms.total_daily_usd - taken(&members(c, id)?);
    let Some(&daily) = orders::choices(min, left).last() else {
        return Ok(false);
    };
    admit(c, &p, buyer, daily, ts)?;
    Ok(true)
}

fn price(p: &Pool, daily: i64) -> i64 {
    day_fee(daily, p.terms.rate_milli) * PERIOD_DAYS
}

/// The terms of a group never change, so there is nothing to keep.
pub(super) fn quote(c: &Connection, buyer: &Buyer, id: &str, daily: i64, ts: i64) -> Result<Value> {
    let p = pool(c, id)?;
    admit(c, &p, buyer, daily, ts)?;
    let amount = price(&p, daily);
    Ok(json!({
        "id": p.id,
        "sellerRecord": record::one(c, &p.seller, ts)?,
        "dailyUsd": daily,
        "totalDailyUsd": daily,
        "rateMilli": p.terms.rate_milli,
        "days": PERIOD_DAYS,
        "amountUnits": units(amount),
        "parallelLimit": parallel(daily, policy(c)?.max_parallel, None),
        "funding": orders::funding(c, &buyer.id, amount, ts)?,
    }))
}

pub(super) fn join(
    c: &Connection,
    buyer: &Buyer,
    id: &str,
    daily: i64,
    key: &str,
    ts: i64,
) -> Result<()> {
    orders::check_key(key)?;
    let before: Option<(String, i64)> = c
        .query_row(
            "SELECT pool_id,daily_usd FROM share_daily_pool_members WHERE buyer_user_id=?1 AND request_key=?2",
            params![buyer.id, key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match before {
        Some((pool, amount)) if pool == id && amount == daily => return Ok(()),
        Some(_) => return Err(orders::reused_key()),
        None => {}
    }
    let p = pool(c, id)?;
    admit(c, &p, buyer, daily, ts)?;
    let amount = price(&p, daily);
    orders::require_funding(c, &buyer.id, amount, ts)?;
    let terms = crate::market_commission::terms_at_tx(c, &time(ts)?)?;
    let member = super::id("sdl");
    let hold = market_wallet::reserve_wallet_tx(
        c,
        &buyer.id,
        "share_daily",
        &member,
        "service",
        amount,
        None,
        &time(ts)?,
    )?;
    c.execute(
        "INSERT INTO share_daily_pool_members(id,pool_id,buyer_user_id,buyer_email,daily_usd,amount_units,commission_bps,
         commission_version,hold_id,request_key,status,created_ms,updated_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'held',?11,?11)",
        params![
            member,
            p.id,
            buyer.id,
            buyer.email,
            daily,
            amount,
            terms.rate_bps,
            terms.policy_version,
            hold,
            key,
            ts
        ],
    )?;
    event(
        c,
        &p.id,
        &buyer.id,
        "pool_joined",
        json!({"memberId": member, "dailyUsd": daily, "amountUnits": units(amount)}),
        ts,
    )?;
    if p.status == "reached" {
        // Only the new member needs the existing deadline.
        return tell_one(
            c,
            &p,
            "buyer",
            &buyer.id,
            "share_pool_reached",
            json!({"bindByMs": p.bind_by, "amountUnits": units(amount)}),
            ts,
        );
    }
    let all = members(c, &p.id)?;
    if taken(&all) < p.target {
        return Ok(());
    }
    let by = ts + DELIVER_MS;
    c.execute(
        "UPDATE share_daily_pools SET status='reached',reached_ms=?2,bind_by_ms=?3 WHERE id=?1",
        params![p.id, ts, by],
    )?;
    event(
        c,
        &p.id,
        ROUTER,
        "pool_reached",
        json!({"bindByMs": by}),
        ts,
    )?;
    tell(
        c,
        &p,
        &all,
        "share_pool_reached",
        json!({"bindByMs": by}),
        ts,
    )
}

/// Free until the target is met. Then the seller may already be paying.
pub(super) fn leave(c: &Connection, buyer: &Buyer, id: &str, ts: i64) -> Result<()> {
    let p = pool(c, id)?;
    let Some(member) = members(c, id)?
        .into_iter()
        .find(|member| member.buyer.id == buyer.id)
    else {
        return Err(missing("group"));
    };
    if p.status != "open" {
        return Err(conflict(
            "DAILY_POOL_REACHED",
            "The target is met; the seller is bringing the Share",
            json!({"bindByMs": p.bind_by}),
        ));
    }
    release(c, &member, ts)?;
    event(
        c,
        &p.id,
        &buyer.id,
        "pool_left",
        json!({"memberId": member.id}),
        ts,
    )
}

fn release(c: &Connection, member: &Member, ts: i64) -> Result<()> {
    market_wallet::release_hold_tx(c, &member.hold, &time(ts)?)?;
    c.execute(
        "UPDATE share_daily_pool_members SET status='released',updated_ms=?2 WHERE id=?1",
        params![member.id, ts],
    )?;
    Ok(())
}

/// Everybody gets everything back. There is no fee for a group that failed.
fn fail(c: &Connection, p: &Pool, reason: &str, ts: i64) -> Result<()> {
    let all = members(c, &p.id)?;
    for member in &all {
        release(c, member, ts)?;
    }
    c.execute(
        "UPDATE share_daily_pools SET status='failed',end_reason=?2,ended_ms=?3 WHERE id=?1",
        params![p.id, reason, ts],
    )?;
    event(
        c,
        &p.id,
        ROUTER,
        "pool_failed",
        json!({"reason": reason, "members": all.len()}),
        ts,
    )?;
    tell(
        c,
        p,
        &all,
        "share_pool_failed",
        json!({"reason": reason}),
        ts,
    )
}

/// The seller gives up. Once the target is met that counts like not
/// delivering, but the buyers have their money back sooner.
pub(super) fn cancel(c: &Connection, seller: &str, id: &str, ts: i64) -> Result<()> {
    let p = owned(c, seller, id)?;
    match p.status.as_str() {
        "open" => fail(c, &p, "cancelled", ts),
        "reached" => fail(c, &p, "gave_up", ts),
        _ => Err(over(&p)),
    }
}

/// Puts a real Share behind the group: an ordinary offer on the promised terms
/// and, for each member, an ordinary order that starts at the next reset.
pub(super) fn bind(
    c: &Connection,
    seller: &offers::Seller,
    id: &str,
    share_id: &str,
    allow_web_search: Option<bool>,
    ts: i64,
) -> Result<()> {
    let mut p = owned(c, &seller.id, id)?;
    if p.status != "reached" || p.bind_by.is_none_or(|by| by <= ts) {
        return Err(if p.status == "open" {
            conflict(
                "DAILY_POOL_NOT_REACHED",
                "The target is not met yet",
                json!({}),
            )
        } else {
            over(&p)
        });
    }
    let share = offers::own_share(c, seller, share_id)?;
    let plan = plan(&p.plan)?;
    // Members were promised a plan, and a self-entered source cannot prove one.
    if share.custom || !plan.covers(&share) {
        return Err(conflict(
            "DAILY_POOL_WRONG_PLAN",
            "This Share does not run on the promised subscription",
            json!({"plan": plan.name, "found": share.level()}),
        ));
    }
    let all = members(c, &p.id)?;
    let busy = exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions WHERE share_id=?1 AND status!='ended')",
        params![share_id],
    )?;
    if busy
        || all.iter().any(|member| {
            share
                .grants
                .get(&member.buyer.email)
                .is_some_and(|grant| grant.active)
        })
    {
        return Err(conflict(
            "DAILY_POOL_SHARE_IN_USE",
            "Somebody still has access to this Share",
            json!({}),
        ));
    }
    // The actual account and its prices are first known at delivery.
    p.terms.allow_web_search = allow_web_search;
    let offer_id = offers::list(c, seller, share_id, &p.terms, ts)?;
    let o = offer(c, &offer_id)?;
    // Check delivery now. Each reservation checks availability again at the first reset.
    offers::ready(c, &o, ts)?;
    let first = day_of(ts) + 1;
    for member in &all {
        let sub = orders::from_pool(
            c,
            &o,
            &orders::Prepaid {
                id: &member.id,
                hold: &member.hold,
                buyer: &member.buyer,
                daily: member.daily,
                bps: member.bps,
                version: member.version,
            },
            first,
            ts,
        )?;
        c.execute(
            "UPDATE share_daily_pool_members SET status='bound',subscription_id=?2,updated_ms=?3 WHERE id=?1",
            params![member.id, sub, ts],
        )?;
    }
    c.execute(
        "UPDATE share_daily_pools SET status='bound',offer_id=?2,ended_ms=?3 WHERE id=?1",
        params![p.id, o.id, ts],
    )?;
    event(
        c,
        &p.id,
        &seller.id,
        "pool_bound",
        json!({"offerId": o.id, "shareId": share_id, "firstDay": first}),
        ts,
    )?;
    tell(
        c,
        &p,
        &all,
        "share_pool_bound",
        json!({"startsMs": first * DAY_MS}),
        ts,
    )
}

pub(super) fn due(c: &Connection, ts: i64) -> Result<Vec<String>> {
    rows(
        c,
        "SELECT id FROM share_daily_pools p WHERE (status='open' AND closes_ms<=?1)
         OR (status='reached' AND bind_by_ms<?2 AND (bind_by_ms<=?1 OR NOT EXISTS (
           SELECT 1 FROM market_notification_outbox
           WHERE dedupe_key='share_pool:'||p.id||':share_pool_reached:provider:'||p.provider_user_id||':reminder')))
         LIMIT 200",
        params![ts, ts + REMIND_MS],
        |r| r.get(0),
    )
}

pub(super) fn expire(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let p = pool(c, id)?;
    match p.status.as_str() {
        "open" if p.closes <= ts => fail(c, &p, "target_missed", ts),
        "reached" if p.bind_by.is_some_and(|by| by <= ts) => fail(c, &p, "not_delivered", ts),
        "reached" if p.bind_by.is_some_and(|by| by < ts + REMIND_MS) => tell_one(
            c,
            &p,
            "provider",
            &p.seller,
            "share_pool_reached",
            json!({"bindByMs": p.bind_by, "reminder": true}),
            ts,
        ),
        _ => Ok(()),
    }
}

/// The same news for both sides. The seller has nothing to learn from what
/// they just did themselves.
fn tell(
    c: &Connection,
    p: &Pool,
    members: &[Member],
    kind: &str,
    detail: Value,
    ts: i64,
) -> Result<()> {
    for member in members {
        let mut payload = detail.clone();
        payload["amountUnits"] = json!(units(member.amount));
        tell_one(c, p, "buyer", &member.buyer.id, kind, payload, ts)?;
    }
    let own_doing = kind == "share_pool_bound"
        || matches!(detail["reason"].as_str(), Some("cancelled" | "gave_up"));
    if own_doing {
        return Ok(());
    }
    tell_one(c, p, "provider", &p.seller, kind, detail, ts)
}

fn tell_one(
    c: &Connection,
    p: &Pool,
    role: &str,
    user: &str,
    kind: &str,
    mut payload: Value,
    ts: i64,
) -> Result<()> {
    payload["plan"] = json!(plan(&p.plan)?.name);
    payload["poolId"] = json!(p.id);
    payload["role"] = json!(role);
    let suffix = if payload["reminder"] == true {
        ":reminder"
    } else {
        ""
    };
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        role,
        user,
        kind,
        "share_pool",
        &p.id,
        &format!("share_pool:{}:{kind}:{role}:{user}{suffix}", p.id),
        payload,
        &time(ts)?,
    )
}

fn view(
    c: &Connection,
    p: &Pool,
    viewer: Option<&Buyer>,
    policy: &Policy,
    record: &record::Record,
    access: Option<crate::market_access::AccessState>,
) -> Result<Value> {
    let plan = plan(&p.plan)?;
    // Whoever is in or was carried over; those who left are nobody's business.
    let all = c.batch_rows(By::Pool,
        &format!(
            "SELECT {MEMBER},pool_id FROM share_daily_pool_members WHERE pool_id IN (SELECT value FROM json_each(?1)) AND status!='released' ORDER BY created_ms,id"
        ),
        params![p.id],
        member_row,
    )?;
    let mine = match viewer {
        Some(viewer) => c
            .batch_row(By::Pool,
                &format!(
                    "SELECT {MEMBER},pool_id FROM share_daily_pool_members WHERE pool_id IN (SELECT value FROM json_each(?1)) AND buyer_user_id=?2
                     ORDER BY created_ms DESC,rowid DESC"
                ),
                params![p.id, viewer.id],
                member_row,
            )
            .optional()?,
        None => None,
    };
    let own = viewer.is_some_and(|viewer| viewer.id == p.seller);
    let (delivered, missed): (Option<i64>, Option<i64>) = c.batch_row(By::Seller,
        "SELECT SUM(status='bound'),SUM(end_reason IN ('not_delivered','gave_up')),provider_user_id FROM share_daily_pools
         WHERE provider_user_id IN (SELECT value FROM json_each(?1)) GROUP BY provider_user_id",
        params![p.seller],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut item = json!({
        "id": p.id,
        "plan": plan.id,
        "subscriptionLevel": plan.name,
        "appType": plan.app,
        "category": plan.category,
        "totalDailyUsd": p.terms.total_daily_usd,
        "minDailyUsd": p.terms.min_daily_usd.max(policy.min_daily_usd),
        "rateMilli": p.terms.rate_milli,
        "targetDailyUsd": p.target,
        "soldParts": all.iter().map(|member| member.daily).collect::<Vec<_>>(),
        "availableDailyUsd": (p.terms.total_daily_usd - taken(&all)).max(0),
        "maxBuyers": policy.max_buyers,
        "status": p.status,
        "closesMs": p.closes,
        "bindByMs": p.bind_by,
        "endReason": p.end_reason,
        "endedMs": p.ended,
        "createdMs": p.created,
        "deliveredBefore": delivered.unwrap_or(0),
        "missedBefore": missed.unwrap_or(0),
        "sellerRecord": record,
        "blockedReason": access.as_ref().map(|_| "not_for_you"),
        "own": own,
        "member": mine.map(|member| json!({
            "dailyUsd": member.daily,
            "amountUnits": units(member.amount),
            "status": member.status,
            "subscriptionId": member.sub,
        })),
        "offerId": p.offer.as_ref().filter(|_| own),
    });
    if let Some(access) = access {
        item["access"] = json!(access);
    }
    Ok(item)
}

pub(super) fn one(c: &Connection, viewer: &Buyer, id: &str) -> Result<Value> {
    let p = pool(c, id)?;
    let ts = now();
    view(
        c,
        &p,
        Some(viewer),
        &policy(c)?,
        &record::one(c, &p.seller, ts)?,
        views::BuyerAccess::default().for_seller(c, &p.seller, Some(viewer), ts)?,
    )
}

/// What can be joined, then whatever the viewer has to do with.
pub(super) fn list(c: &Connection, viewer: Option<&Buyer>, ts: i64) -> Result<Value> {
    Ok(list_page(c, viewer, ts)?.view)
}

pub(super) fn list_page(
    c: &Connection,
    viewer: Option<&Buyer>,
    ts: i64,
) -> Result<views::SellerPage> {
    let policy = policy(c)?;
    let me = viewer.map_or("", |viewer| viewer.id.as_str());
    let found = rows(
        c,
        &format!(
            "SELECT {POOL} FROM share_daily_pools p WHERE (status IN ('open','reached') AND ?1)
             OR ((provider_user_id=?2 OR EXISTS(SELECT 1 FROM share_daily_pool_members m
                    WHERE m.pool_id=p.id AND m.buyer_user_id=?2 AND (m.status!='released' OR m.updated_ms=p.ended_ms)))
                 AND (ended_ms IS NULL OR ended_ms>?3))
             ORDER BY created_ms DESC LIMIT 300"
        ),
        params![policy.sales_enabled, me, ts - SHOWN_MS],
        pool_row,
    )?;
    let records = record::of(c, found.iter().map(|p| p.seller.as_str()), ts)?;
    c.page_keys(By::Pool, found.iter().map(|p| p.id.as_str()));
    let mut permissions =
        views::BuyerAccess::prepare(c, found.iter().map(|p| p.seller.as_str()), viewer)?;
    let mut items = found
        .iter()
        .map(|p| {
            view(
                c,
                p,
                viewer,
                &policy,
                &records[&p.seller],
                permissions.for_seller(c, &p.seller, viewer, ts)?,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    // Closest to its target first.
    items.sort_by_key(|item| {
        let sold = item["totalDailyUsd"].as_i64().unwrap_or(0)
            - item["availableDailyUsd"].as_i64().unwrap_or(0);
        std::cmp::Reverse(sold * 1000 / item["targetDailyUsd"].as_i64().unwrap_or(1).max(1))
    });
    let view = json!({
        "policy": policy,
        "plans": PLANS,
        "maxCloseDays": MAX_CLOSE_DAYS,
        "deliverHours": DELIVER_MS / HOUR_MS,
        "blockedUntilMs": match viewer {
            Some(viewer) => blocked_until(c, &viewer.id, ts)?,
            None => None,
        },
        "items": items,
    });
    Ok(views::SellerPage {
        view,
        sellers: found.into_iter().map(|p| (p.id, p.seller)).collect(),
    })
}
