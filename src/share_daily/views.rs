//! What the pages read. Nothing here writes.
use super::*;
use crate::market_access::{self, AccessState};
use crate::market_provider_contacts::{CONTACT_WINDOW, provider_contacts};
use crate::share_market::daily;
use crate::token_market::usage_check::Burns;
use std::collections::HashMap;

/// Below this the offer is marked as often interrupted and sorted last.
pub(super) const STEADY: i64 = 950;

fn number(units: Option<i64>) -> String {
    units.unwrap_or(0).to_string()
}

struct Shown {
    limits: limits::Limits,
    name: Option<String>,
    parallel_limit: Option<i64>,
    provider: Value,
    identity: Value,
    source: Option<Value>,
    models: Vec<String>,
    fixed_model: Option<String>,
    subscription_level: Option<String>,
    search: search::Support,
}

pub(crate) fn share_name(c: &Connection, share: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT subdomain FROM shares WHERE share_id=?1",
        params![share],
        |r| r.get(0),
    )
    .optional()?)
}

pub(super) fn fixed_model(cap: &crate::share_market::ShareMarketAppCapability) -> Option<&str> {
    cap.upstream_model
        .as_deref()
        .filter(|_| cap.model_mode == "fixed")
}

pub(super) fn offer_models(
    capability: Option<&crate::share_market::ShareMarketAppCapability>,
) -> (Vec<String>, Option<String>) {
    let mut models: Vec<String> = capability
        .iter()
        .flat_map(|capability| capability.upstream_model.iter().chain(&capability.models))
        .cloned()
        .collect();
    models.dedup();
    let fixed_model = capability.and_then(fixed_model).map(str::to_owned);
    (models, fixed_model)
}

fn shown(c: &Connection, share: &str, ts: i64) -> Result<Shown> {
    shown_from(c, share, daily::share_tx(c, share)?.as_ref(), ts)
}

/// For seller views that also need the Share itself. Read it only once.
fn shown_from(
    c: &Connection,
    share: &str,
    bound: Option<&daily::DailyShare>,
    ts: i64,
) -> Result<Shown> {
    let name = bound.and_then(|s| s.name.clone());
    let custom = bound.is_some_and(|s| s.custom);
    let mut limits = bound.map(|s| limits::view(s, ts)).unwrap_or_default();
    if custom {
        limits.official = Value::Null;
    }
    let search = search::support(c, share, bound)?;
    let parallel_limit = bound.and_then(|s| s.parallel_limit);
    let (identity, capability) = bound.map_or((Value::Null, None), |share| {
        (json!(share.identity()), share.capability.as_ref())
    });
    let (models, fixed_model) = offer_models(capability);
    Ok(Shown {
        limits,
        search,
        name,
        parallel_limit,
        provider: capability.filter(|_| !custom).map_or(Value::Null, |capability| {
            json!({"family": capability.provider_family, "name": capability.provider_name})
        }),
        identity,
        source: bound.and_then(source::view),
        models,
        fixed_model,
        subscription_level: bound.and_then(|s| s.level()).map(str::to_owned),
    })
}

/// The reason this many dollars cannot be bought here, if any.
pub(super) fn refusal(
    o: &Offer,
    policy: &Policy,
    left: i64,
    full: bool,
    wanted: i64,
) -> Option<&'static str> {
    let min = o.least(policy);
    if full {
        Some("buyers_full")
    } else if left < min {
        Some("sold_out")
    } else if wanted < min {
        Some("below_minimum")
    } else if wanted > left {
        Some("not_enough")
    } else if left != wanted && left - wanted < min {
        Some("remainder")
    } else {
        None
    }
}

pub(super) fn subscribed(c: &Connection, buyer: &str, id: &str) -> Result<bool> {
    Ok(c.batch_scalar::<bool>(
        By::Offer,
        "SELECT EXISTS(SELECT 1 FROM share_daily_subscriptions s JOIN share_daily_offers o USING(share_id)
         WHERE o.id=?1 AND s.buyer_user_id=?2 AND s.kind='paid' AND s.status!='ended')",
        params![id, buyer],
    )?)
}

/// Whether this buyer can start a subscription of this size right now.
pub(super) fn buyable(c: &Connection, buyer: &str, id: &str, daily: i64, ts: i64) -> Result<bool> {
    let subscribed = subscribed(c, buyer, id)?;
    let (o, policy) = (offer(c, id)?, policy(c)?);
    let parts = sold_parts(c, &o.share)?;
    let left = o.total - parts.iter().sum::<i64>();
    let full = parts.len() as i64 >= policy.max_buyers;
    Ok(!subscribed
        && policy.sales_enabled
        && o.status == "active"
        && refusal(&o, &policy, left, full, daily).is_none()
        && offers::ready(c, &o, ts).is_ok())
}

fn nearest(o: &Offer, policy: &Policy, left: i64, wanted: i64) -> Option<i64> {
    orders::choices(o.least(policy), left)
        .into_iter()
        .min_by_key(|daily| ((daily - wanted).abs(), *daily))
}

/// Which Share each offer on sale belongs to. The shop's own answer names a
/// Share without its ID, so only the home page's cards are matched with this.
pub(crate) fn offer_shares(c: &Connection) -> Result<std::collections::BTreeMap<String, String>> {
    Ok(active(c, &policy(c)?)?
        .into_iter()
        .map(|o| (o.id, o.share))
        .collect())
}

/// A different amount can resolve only a refusal about the requested quota.
pub(crate) fn catalog_choices(item: &Value) -> Option<Vec<i64>> {
    if !matches!(
        item["blockedReason"].as_str(),
        None | Some("below_minimum" | "not_enough" | "remainder")
    ) {
        return None;
    }
    if item["whole"] == true {
        return Some(vec![item["totalDailyUsd"].as_i64()?]);
    }
    Some(orders::choices(
        item["minDailyUsd"].as_i64()?,
        item["availableDailyUsd"].as_i64()?,
    ))
}

fn blocked_reason(
    ready: Result<()>,
    o: &Offer,
    policy: &Policy,
    left: i64,
    taken: i64,
    wanted: i64,
) -> Result<Option<String>> {
    match ready {
        Ok(_) => {
            Ok(refusal(o, policy, left, taken >= policy.max_buyers, wanted).map(str::to_owned))
        }
        Err(AppError::Coded { details, .. }) => Ok(Some(
            details["reason"]
                .as_str()
                .unwrap_or("unavailable")
                .to_owned(),
        )),
        Err(error) => Err(error),
    }
}

fn offers_trial(c: &Connection, o: &Offer, blocked: Option<&str>, ts: i64) -> Result<bool> {
    // The trial needs a working Share, not quota on sale.
    Ok(o.trial
        && blocked.is_none_or(|reason| {
            matches!(
                reason,
                "below_minimum" | "not_enough" | "remainder" | "sold_out" | "buyers_full"
            )
        })
        && orders::trial_slots(c, &o.share, ts)?)
}

pub(crate) struct StartingPrice {
    pub id: String,
    pub daily_units: String,
    seller: String,
    trial: bool,
}

impl StartingPrice {
    /// Callers have already ruled out any previous subscription or trial.
    pub(crate) fn for_new_buyer(
        &self,
        c: &Connection,
        buyer: &orders::Buyer,
        ts: i64,
    ) -> Result<Option<bool>> {
        let access = BuyerAccess::default().for_seller(c, &self.seller, Some(buyer), ts)?;
        Ok(match access {
            Some(AccessState::Denied) => None,
            Some(_) => Some(false), // May apply, but cannot start a trial yet.
            None => Some(self.trial),
        })
    }
}

/// Just the shop facts needed for notices, without loading card metrics or models.
pub(crate) fn starting_prices(
    c: &Connection,
    ts: i64,
    requested: &std::collections::BTreeSet<&str>,
) -> Result<std::collections::BTreeMap<String, StartingPrice>> {
    let policy = policy(c)?;
    let mut prices = std::collections::BTreeMap::new();
    let offers = active(c, &policy)?;
    prepare_offers(c, &offers);
    for o in offers {
        // One available offer answers the market-wide question. Other
        // offers only need a readiness check for their own former callers.
        if !prices.is_empty() && !requested.contains(o.share.as_str()) {
            continue;
        }
        let parts = sold_parts(c, &o.share)?;
        let left = o.total - parts.iter().sum::<i64>();
        let Some(min) = nearest(&o, &policy, left, 0) else {
            continue;
        };
        if blocked_reason(
            offers::ready(c, &o, ts).map(drop),
            &o,
            &policy,
            left,
            parts.len() as i64,
            min,
        )?
        .is_none()
        {
            let trial = offers_trial(c, &o, None, ts)?;
            prices.insert(
                o.share,
                StartingPrice {
                    id: o.id,
                    seller: o.seller,
                    daily_units: units(day_fee(min, o.rate)),
                    trial,
                },
            );
        }
    }
    Ok(prices)
}

pub(super) fn prepare_offers(c: &Connection, offers: &[Offer]) {
    c.page_keys(By::Share, offers.iter().map(|o| o.share.as_str()));
    c.page_keys(By::Offer, offers.iter().map(|o| o.id.as_str()));
    c.page_keys(By::Client, offers.iter().map(|o| o.installation.as_str()));
    c.page_keys(By::Seller, offers.iter().map(|o| o.seller.as_str()));
}

pub(super) fn active(c: &Connection, policy: &Policy) -> Result<Vec<Offer>> {
    if policy.sales_enabled {
        c.page_value("", || {
            let sql = format!("SELECT {OFFER} FROM share_daily_offers WHERE status='active' ORDER BY rate_milli,created_ms");
            rows(c,&sql,[],offer_row)
        })
    } else {
        Ok(Vec::new())
    }
}

/// Every daily offer and group from one seller shares the same paid permission.
#[derive(Default)]
pub(super) struct BuyerAccess(std::collections::HashMap<String, Option<AccessState>>);

impl BuyerAccess {
    pub(super) fn prepare<'a>(
        c: &Connection,
        sellers: impl Iterator<Item = &'a str>,
        buyer: Option<&orders::Buyer>,
    ) -> Result<Self> {
        if c.is_page() {
            let sellers: std::collections::BTreeSet<_> = sellers.collect();
            if let Some(b) = buyer {
                market_access::prepare_buyer_access(
                    c,
                    &sellers.into_iter().collect::<Vec<_>>(),
                    &b.id,
                    &b.email,
                )?;
            } else {
                c.page_keys(By::Seller, sellers);
            }
        }
        Ok(Self::default())
    }

    pub(super) fn for_seller(
        &mut self,
        c: &Connection,
        seller: &str,
        buyer: Option<&orders::Buyer>,
        ts: i64,
    ) -> Result<Option<AccessState>> {
        if let Some(state) = self.0.get(seller) {
            return Ok(state.clone());
        }
        let state = match buyer {
            Some(b)
                if b.id != seller
                    && !market_access::listed_share_allowed_tx(c, seller, &b.id, &b.email)? =>
            {
                Some(market_access::blocked_access_tx(
                    c,
                    seller,
                    &b.id,
                    &b.email,
                    market_access::PRODUCT_SHARE,
                    market_access::PRICING_PAID,
                    ts,
                )?)
            }
            None if market_access::listed_share_needs_approval_tx(c, seller)? => {
                Some(AccessState::Apply)
            }
            _ => None,
        };
        self.0.insert(seller.to_owned(), state.clone());
        Ok(state)
    }
}

/// The shop items a lowest price is taken from, and whether they are stable.
/// An item with a usage finding costs more than it says, so it counts only when
/// every one has a finding, and one that is often down only when all are.
pub(crate) fn comparable<'a>(items: &[&'a Value]) -> (Vec<&'a Value>, bool) {
    let some = |keep: fn(&Value) -> bool, items: &[&'a Value]| -> Option<Vec<&'a Value>> {
        let kept: Vec<_> = items.iter().copied().filter(|item| keep(item)).collect();
        (!kept.is_empty()).then_some(kept)
    };
    let honest = some(|item| item["burnMilli"].is_null(), items).unwrap_or_else(|| items.to_vec());
    match some(|item| item["steady"] == true, &honest) {
        Some(steady) => (steady, true),
        None => (honest, false),
    }
}

/// What the shop orders a price by: the list price times the usage finding.
pub(super) fn real_rate(rate: i64, burn: Option<i64>) -> i64 {
    rate * burn.unwrap_or(1000)
}

/// Keep private ownership out of the JSON, even inside the anonymous cache.
#[derive(Clone)]
pub(crate) struct SellerPage {
    pub(super) view: Value,
    pub(super) sellers: HashMap<String, String>,
}

pub(crate) fn catalog(
    c: &Connection,
    buyer: Option<&orders::Buyer>,
    wanted: i64,
    provider: Option<&str>,
    ts: i64,
) -> Result<Value> {
    Ok(catalog_with_models(c, buyer, wanted, provider, ts, None)?.view)
}

pub(super) fn catalog_with_models(
    c: &Connection,
    buyer: Option<&orders::Buyer>,
    wanted: i64,
    provider: Option<&str>,
    ts: i64,
    mut models: Option<&mut guidance::Capabilities>,
) -> Result<SellerPage> {
    let policy = policy(c)?;
    let mut offers = active(c, &policy)?;
    let speeds = speed::market(c, &offers, ts)?;
    let burns = Burns::read(c, "share")?;
    let mut providers: std::collections::BTreeMap<String, i64> = Default::default();
    offers.retain(|o| {
        *providers.entry(o.provider_type.clone()).or_default() += 1;
        provider.is_none_or(|provider| provider == o.provider_type)
    });
    prepare_offers(c, &offers);
    if c.is_page() {
        let keys: Vec<_> = offers
            .iter()
            .map(|o| json!([o.share, null, o.seller]).to_string())
            .collect();
        c.page_keys(By::Comparison, keys.iter().map(String::as_str));
    }
    let records = record::of(c, offers.iter().map(|o| o.seller.as_str()), ts)?;
    let mut items = Vec::new();
    let mut sellers = HashMap::with_capacity(offers.len());
    let mut permissions = BuyerAccess::prepare(c, offers.iter().map(|o| o.seller.as_str()), buyer)?;
    for o in offers {
        // Only one amount can be chosen of a whole Share.
        let wanted = if o.whole { o.total } else { wanted };
        let parts = sold_parts(c, &o.share)?;
        let left = (o.total - parts.iter().sum::<i64>()).max(0);
        let taken = parts.len() as i64;
        let uptime = outage::offer_uptime(c, &o, ts)?;
        let bound = daily::share_tx(c, &o.share)?;
        let blocked = blocked_reason(
            offers::check_ready(c, &o, bound.as_ref(), ts),
            &o,
            &policy,
            left,
            taken,
            wanted,
        )?;
        let own = buyer.is_some_and(|buyer| buyer.id == o.seller);
        let access = permissions.for_seller(c, &o.seller, buyer, ts)?;
        let blocked = if access.is_some() {
            Some("not_for_you".to_owned())
        } else {
            blocked
        };
        let subscription: Option<String> = match buyer {
            Some(buyer) => c
                .batch_row(By::Share,
                    "SELECT id,share_id FROM share_daily_subscriptions WHERE buyer_user_id=?2
                     AND share_id IN (SELECT value FROM json_each(?1)) AND kind='paid' AND status!='ended'",
                    params![o.share,buyer.id],
                    |r| r.get(0),
                )
                .optional()?,
            None => None,
        };
        let trial = offers_trial(c, &o, blocked.as_deref(), ts)?
            && match buyer {
                Some(buyer) => !own && subscription.is_none() && !orders::tried(c, buyer, &o)?,
                None => true,
            };
        let shown = shown_from(c, &o.share, bound.as_ref(), ts)?;
        // Reuse the capability already read for this row.
        if !o.whole
            && !own
            && subscription.is_none()
            && let Some(models) = models.as_deref_mut()
            && let Some(cap) = bound.and_then(|s| s.capability)
        {
            models.insert(o.id.clone(), cap);
        }
        let limit = shown.parallel_limit;
        let mut item = json!({
            "id": o.id,
            "revision": o.revision,
            "shareName": shown.name,
            "maintenance": maintenance::view(c,&o.installation,ts,None,None)?,
            "sellerRecord": records[&o.seller],
            "usageComparison": crate::token_market::usage_check::public(c,"share",&o.share,None,Some(&o.seller))?,
            "burnMilli": burns.get(&o.seller, &o.share, ""),
            "appType": o.app,
            "providerType": o.provider_type,
            "provider": shown.provider,
            "providerIdentity": shown.identity,
            "subscriptionLevel": shown.subscription_level,
            "officialLimits": shown.limits.official,
            "outageResetMs": shown.limits.reset.filter(|_| blocked.as_deref() == Some("quota_blocked")),
            "models": shown.models,
            "fixedModel": shown.fixed_model,
            "totalDailyUsd": o.total,
            "availableDailyUsd": left,
            "soldParts": parts,
            "whole": o.whole,
            "allowSevenDays": o.allow_seven_days,
            "webSearchPricePicos": shown.search.price_picos.filter(|_| o.allow_web_search),
            // The provider's limits are all there is, so the buyer sees them.
            "capacity": if o.whole { usage::capacity(c, &o.share, ts)? } else { Value::Null },
            "privateDays": if o.whole { whole::record(c, &o.seller, ts)? } else { 0 },
            "minDailyUsd": o.least(&policy),
            "rateMilli": o.rate,
            "buyers": taken,
            "maxBuyers": policy.max_buyers,
            "monthlyUnits": units(day_fee(wanted, o.rate) * PERIOD_DAYS),
            // At any size: the smaller of the platform's and the Share's limit.
            "maxParallel": orders::concurrency(o.whole, i64::MAX, &policy, limit),
            "shareParallel": limit,
            "parallelLimit": orders::concurrency(o.whole, wanted, &policy, limit),
            "uptimeMilli": uptime.milli,
            "speed": speeds[&o.id].speed,
            "uptimeDays": uptime.days,
            "steady": uptime.milli.is_none_or(|uptime| uptime >= STEADY),
            "blockedReason": blocked,
            "nearestDailyUsd": blocked.as_ref().and_then(|_| nearest(&o, &policy, left, wanted)),
            "trial": trial,
            "own": own,
            "subscriptionId": subscription,
        });
        item["watchedMs"] = json!(uptime.watched_ms);
        if !answered::changes(c, &o.share, ts)?.is_empty() {
            item["answered"] = json!(true);
        }
        if shown.limits.credits_used_up && blocked.as_deref() == Some("quota_blocked") {
            item["creditsUsedUp"] = json!(true);
        }
        if let Some(access) = access {
            item["access"] = json!(access);
        }
        if let Some(source) = shown.source {
            // Measured against limits that nobody can confirm.
            item["capacity"] = Value::Null;
            item["source"] = source;
        }
        sellers.insert(o.id, o.seller);
        items.push(item);
    }
    // Cheapest first; what is often down, and what cannot be bought, last.
    items.sort_by_key(|item| {
        (
            !item["blockedReason"].is_null(),
            item["steady"] == false,
            real_rate(
                item["rateMilli"].as_i64().unwrap_or(0),
                item["burnMilli"].as_i64(),
            ),
        )
    });
    Ok(SellerPage {
        view: json!({"policy": policy, "dailyUsd": wanted, "providers": providers, "items": items,
            "rentalsPaused": crate::market_payments::rentals_paused_tx(c)?}),
        sellers,
    })
}

fn summary(
    c: &Connection,
    s: &Sub,
    seller: bool,
    ts: i64,
    due: Option<&renewal_plan::Due>,
    week: Option<&load::Week>,
    performance: Option<&speed::Summary>,
) -> Result<Value> {
    let o = offer(c, &s.offer)?;
    let outage = outage::current(c, &s.share)?;
    let mut shown = shown(c, &s.share, ts)?;
    if shown.name.is_none() && matches!(s.status.as_str(), "closing" | "ended") {
        shown.name = subscription_name(c, &s.id, None)?;
    }
    let today = day_of(ts);
    let used = match week {
        Some(week) => (!s.whole).then(|| week.today()),
        None => usage::on(c, &s.id, today)?.map(|(used, _)| used.to_string()),
    };
    let mut account = if s.whole {
        whole::view(c, s, ts)?
    } else {
        Value::Null
    };
    let used = used.or_else(|| Some(account["today"]["renterPicos"].as_str()?.to_owned()));
    if shown.source.is_some() && account["today"].is_object() {
        account["today"]["windows"] = json!([]);
    }
    let open = open_lot(c, &s.id)?;
    let content = content_notices::current(c, s, ts)?;
    let exit = settle::exit_clock(c, s, ts, &content)?.map(|clock| {
        json!({
            "allowed": clock.allowed(),
            "reason": clock.breach.unwrap_or("outage"),
            "changes": content.changes(true),
            "continuousMs": clock.continuous_ms,
            "weekMs": clock.week_ms,
            "requiredMs": EXIT_MS,
        })
    });
    let rate = s.renewal_rate.unwrap_or(o.rate);
    let policy = policy(c)?;
    let parallel = orders::concurrency(s.whole, s.current, &policy, shown.parallel_limit);
    let sold = sold(c, &s.share)?;
    let left = (o.total - sold).max(0);
    let refunded: Option<i64> = c.batch_scalar(By::Subscription,
        "SELECT SUM(refund_units+CASE WHEN payout='refunded' THEN fee_units-refund_units ELSE 0 END)
         FROM share_daily_settlements WHERE subscription_id=?1 AND day>=coalesce(
         (SELECT period_first_day FROM share_daily_subscriptions WHERE id=?1),0)",
        params![s.id],
    )?;
    let mut view = json!({
        "id": s.id,
        "kind": if s.trial { "trial" } else { "paid" },
        "status": s.status,
        "revision": s.revision,
        "offerId": s.offer,
        "shareId": s.share,
        "shareName": shown.name,
        "appType": o.app,
        "providerType": o.provider_type,
        "provider": shown.provider,
        "providerIdentity": shown.identity,
        "subscriptionLevel": shown.subscription_level,
        "models": shown.models,
        "fixedModel": shown.fixed_model,
        "refundedUnits": number(refunded),
        "currentDailyUsd": s.current,
        "nextDailyUsd": s.next(),
        "nextMinDailyUsd": s.next_min(),
        "lockedRateMilli": s.locked_rate,
        "parallelLimit": parallel,
        "periodSeq": s.seq,
        "periodDays": s.days,
        "nextPeriodDays": s.renewal_days(&o),
        "allowSevenDays": s.allows_week(&o),
        "periodStartMs": s.first_day.map(|day| day * DAY_MS),
        "periodEndMs": s.period_end().map(|day| day * DAY_MS),
        "resetsAtMs": (today + 1) * DAY_MS,
        "usedTodayPicos": used,
        "whole": s.whole,
        "account": account,
        "capacity": if s.whole { usage::capacity(c, &s.share, ts)? } else { Value::Null },
        "renewal": (!s.trial).then(|| json!({
            "rateMilli": rate,
            "priced": s.renewal_rate.is_some(),
            "amountUnits": units(s.renewal_amount(&o)),
            "termChanged": s.renewal_days(&o) != s.next_days,
            "needsConfirmation": renewal::needs_confirmation(s,&o,&content),
            "confirmed": s.confirmed && !s.needs_confirmation(&o) && !content.needs_consent(s),
            "declined": s.declined || o.status == "closed",
            "deadlineMs": s.deadline,
        })),
        "pending": open.map(|lot| json!({
            "id": lot.id,
            "expand": lot.expand,
            "scheduled": lot.status == "scheduled",
            "dailyUsd": lot.daily,
            "firstDay": lot.first_day,
            "amountUnits": units(lot.amount),
            "deadlineMs": lot.deadline,
        })),
        // What growing right away would cost, and how far it can go.
        "expansion": (s.status == "active" && !s.trial && !s.whole && o.status == "active" && policy.sales_enabled).then(|| json!({
            "availableDailyUsd": left,
            "rateMilli": s.locked_rate.unwrap_or(o.rate).min(o.rate),
            "days": s.period_end().map_or(0, |end| end - today),
        })),
        "outage": outage.is_some(),
        "outageSinceMs": outage.as_ref().map(|(start, _)| start),
        "outageReason": outage.as_ref().map(|(_, reason)| if seller {reason.as_str()} else {outage::buyer_reason(reason)}),
        "exit": exit,
        "trialEndsMs": s.trial_ends,
        "endReason": s.end_reason,
        "createdMs": s.created,
    });
    if let Some(source) = shown.source {
        view["source"] = source;
        if !seller {
            view["capacity"] = Value::Null;
        }
    }
    view["allowWebSearch"] = json!(s.allow_web_search);
    // Empty while the bound account cannot search, whatever was sold.
    view["webSearchPricePicos"] = json!(
        shown
            .search
            .price_picos
            .as_ref()
            .filter(|_| s.allow_web_search)
    );
    if !s.trial {
        view["renewal"]["allowWebSearch"] =
            json!(o.allow_web_search && (s.allow_web_search || shown.search.price_picos.is_some()));
    }
    if seller {
        // The seller granted this account access and sees it on the Client.
        view["buyerEmail"] = json!(s.email);
        if let Some(week) = week
            && !s.whole
        {
            view["usage"] = week.usage();
        }
    } else {
        view["speed"] = json!(performance.and_then(|row| row.speed.as_ref()));
        view["ownLimits"] = json!(performance.map_or(0, |row| row.own_limits));
        if s.status != "ended" {
            view["officialLimits"] = shown.limits.official;
            if outage
                .as_ref()
                .is_some_and(|(_, reason)| reason == "quota_blocked")
            {
                view["outageResetMs"] = json!(shown.limits.reset);
            }
            view["maintenance"] = json!(maintenance::view(
                c,
                &s.installation,
                ts,
                Some(&s.buyer),
                outage
                    .as_ref()
                    .filter(|(_, reason)| !outage::is_platform(reason))
                    .map(|o| o.0)
            )?);
        }
        let mut latest=c.batch_row(crate::db::By::Subscription,
            "SELECT id,day,reason,opened_ms,resolution,note,resolved_ms,subscription_id FROM share_daily_claims WHERE subscription_id IN (SELECT value FROM json_each(?1)) ORDER BY resolved_ms IS NULL DESC,opened_ms DESC",
            params![s.id],claim_row).optional()?;
        if let Some(claim) = latest.as_mut() {
            attach_claim(c, claim)?;
        }
        view["latestClaim"] = json!(latest);
        if !s.whole && !s.trial {
            if s.current > 0 && s.status == "active" {
                view["minParallel"] = json!(concurrency::minimum(
                    shown.parallel_limit,
                    parallel,
                    s.current,
                    sold
                ));
            }
            view["queueToday"] = concurrency::today(c, s, today)?;
        }
        view["everUsed"] = json!(usage::ever_used(c, s)?);
        let mut setting = overflow(c, s, ts)?;
        if !setting.is_null() {
            let account = if outage.is_some() {
                limits::account_limit_tx(c, &s.share, ts)?
            } else {
                None
            }
            .filter(|a| a.interrupted);
            let limited = account.filter(|a| a.reason == limits::AccountReason::Limit);
            setting["accountLimited"] = json!(limited.is_some());
            setting["accountUnavailable"] =
                json!(account.is_some_and(|a| a.reason == limits::AccountReason::Login));
            if let Some(limit) = limited {
                view["outageResetMs"] = json!(limit.reset);
            }
            view["overflow"] = setting;
        }
        view["sampleModel"] = json!(daily::sample_model_tx(c, &s.share, &o.app)?);
        let review = fit::review(c, s, &o, &policy, ts)?;
        view["fit"] = review.fit;
        view["recentUsage"] = review.recent;
        if !s.trial {
            view["renewal"]["shortfallUnits"] = json!(units(due.map_or(0, |d| d.shortfall())));
            view["renewal"]["waitingReason"] = json!(renewal::waiting_reason(c, s)?);
        }
    }
    Ok(view)
}

pub(super) fn overflow_notice_limit(c: &Connection, s: &Sub, ts: i64) -> Result<Option<i64>> {
    if !s.can_continue(ts) {
        return Ok(None);
    }
    crate::token_market::overflow::notice_limit(c, &s.buyer, &s.id, s.overflow_key.as_deref())
}

pub(super) fn overflow(c: &Connection, s: &Sub, ts: i64) -> Result<Value> {
    if !s.can_continue(ts) {
        return Ok(Value::Null);
    }
    let mut view =
        crate::token_market::overflow::view(c, &s.buyer, &s.id, s.overflow_key.as_deref(), ts)?;
    if !view.is_null() {
        view["outage"] = json!(s.overflow_outage);
        view["account"] = json!(s.overflow_account);
    }
    Ok(view)
}

// Keep this out of summary and detail, which also feed sellers and admin evidence.
fn attach_sellers(
    c: &Connection,
    buyer: &str,
    items: &mut [Value],
    ts: i64,
) -> Result<HashMap<String, String>> {
    let ids = items.iter().map(|v| &v["id"]).collect::<Vec<_>>();
    let eligible = rows(
        c,
        "SELECT page.key,s.provider_user_id,s.installation_id
         FROM json_each(?1) page JOIN share_daily_subscriptions s ON s.id=page.value
         WHERE s.buyer_user_id=?2 AND (s.status!='ended' OR s.ended_ms>=?3 OR EXISTS(
            SELECT 1 FROM share_daily_claims WHERE subscription_id=s.id AND resolved_ms IS NULL))",
        params![
            json!(ids).to_string(),
            buyer,
            ts - CONTACT_WINDOW.num_milliseconds()
        ],
        |r| {
            Ok((
                r.get::<_, usize>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )?;
    let profiles = provider_contacts(c, eligible.iter().map(|(_, id, _)| id.as_str()))?;
    let mut sellers = HashMap::new();
    for (index, seller, installation) in eligible {
        items[index]["seller"] = json!({
            "installationId": installation,
            "contacts": profiles.get(&seller).map(Vec::as_slice).unwrap_or_default(),
        });
        if let Some(id) = items[index]["id"].as_str() {
            sellers.insert(id.to_owned(), seller);
        }
    }
    Ok(sellers)
}

#[cfg(test)]
pub(super) fn mine(c: &Connection, buyer: &orders::Buyer, ts: i64) -> Result<Value> {
    Ok(mine_page(c, buyer, ts)?.view)
}

pub(super) fn mine_page(c: &Connection, buyer: &orders::Buyer, ts: i64) -> Result<SellerPage> {
    let subs = rows(
        c,
        &format!(
            "SELECT {SUB} FROM share_daily_subscriptions WHERE buyer_user_id=?1
             ORDER BY status='ended',created_ms DESC LIMIT 200"
        ),
        params![buyer.id],
        sub_row,
    )?;
    c.page_keys(By::Subscription, subs.iter().map(|s| s.id.as_str()));
    c.page_keys(By::Share, subs.iter().map(|s| s.share.as_str()));
    c.page_keys(By::Client, subs.iter().map(|s| s.installation.as_str()));
    c.page_keys(By::Offer, subs.iter().map(|s| s.offer.as_str()));
    c.page_keys(
        By::Key,
        subs.iter().filter_map(|s| s.overflow_key.as_deref()),
    );
    if c.is_page() && !subs.is_empty() {
        let claims: Vec<String> = rows(
            c,
            "SELECT id FROM share_daily_claims WHERE subscription_id IN (SELECT value FROM json_each(?1))",
            params![json!(subs.iter().map(|s| &s.id).collect::<Vec<_>>()).to_string()],
            |r| r.get(0),
        )?;
        c.page_keys(By::Claim, claims.iter().map(String::as_str));
    }
    content_notices::prepare(c, subs.iter(), ts)?;
    let plan = renewal_plan::next_month(c, &buyer.id, ts)?;
    let speeds = speed::mine(c, &subs, ts)?;
    let mut items = subs
        .iter()
        .map(|s| summary(c, s, false, ts, plan.get(&s.id), None, speeds.get(&s.id)))
        .collect::<Result<Vec<_>>>()?;
    let sellers = attach_sellers(c, &buyer.id, &mut items, ts)?;
    Ok(SellerPage {
        view: json!({
            "items": items, "renewalSummary": plan.summary(),
            "tokenPaused": crate::token_market::buyer_pause_tx(c, &buyer.id)?,
        }),
        sellers,
    })
}

pub(super) fn buyer_detail(c: &Connection, user: &str, id: &str, ts: i64) -> Result<Value> {
    Ok(buyer_page(c, user, id, ts)?.view)
}

pub(super) fn buyer_page(c: &Connection, user: &str, id: &str, ts: i64) -> Result<SellerPage> {
    let s = buyer_sub(c, user, id)?;
    let mut view = detail(c, &s, false, ts)?;
    let sellers = attach_sellers(c, user, std::slice::from_mut(&mut view), ts)?;
    Ok(SellerPage { view, sellers })
}

pub(super) fn buyer_sub(c: &Connection, user: &str, id: &str) -> Result<Sub> {
    let s = sub(c, id)?;
    if s.buyer != user {
        return Err(missing("subscription"));
    }
    Ok(s)
}

pub(super) fn tool(family: Option<&str>) -> Option<&'static str> {
    match family {
        Some("codex") => Some("codex"),
        Some(f) if f.starts_with("claude") => Some("claude"),
        Some(f) if f.starts_with("gemini") => Some("gemini"),
        _ => None,
    }
}

pub(super) fn calls(c: &Connection, user: &str, id: &str, since: i64, ts: i64) -> Result<Value> {
    let s = buyer_sub(c, user, id)?;
    let start = since.max(ts - HOUR_MS).max(s.created);
    // The index stores seconds. Check the precise boundary too, including
    // calls in the same second as the purchase or the opening of the dialog.
    let call = c.query_row(
        "SELECT COALESCE(started_at_ms,created_at*1000) AS at_ms,status_code,client_family,request_model
         FROM share_request_logs INDEXED BY idx_share_request_logs_user_email_created
         WHERE user_email=?1 AND is_health_check=0 AND created_at BETWEEN ?2 AND ?3
           AND share_id=?4 AND request_kind='text' AND at_ms BETWEEN ?5 AND ?6
         ORDER BY created_at DESC,at_ms DESC,request_id DESC LIMIT 1",
        params![s.email, start / 1000, ts / 1000, s.share, start, ts],
        |r| {
            let status: i64 = r.get(1)?;
            let tool = tool(r.get::<_, Option<String>>(2)?.as_deref());
            Ok(json!({
                "atMs": r.get::<_, i64>(0)?, "ok": (200..300).contains(&status), "status": status,
                "tool": tool, "model": r.get::<_, String>(3)?,
            }))
        },
    ).optional()?;
    Ok(json!({"call": call, "nowMs": ts}))
}

/// Every day, every lot and every outage behind the money.
pub(super) fn detail(c: &Connection, s: &Sub, seller: bool, ts: i64) -> Result<Value> {
    let lots = rows(
        c,
        "SELECT id,kind,daily_usd,rate_milli,first_day,days,amount_units,status,failure,applied_ms,period_seq,created_ms
         FROM share_daily_lots WHERE subscription_id=?1 ORDER BY created_ms DESC LIMIT 200",
        params![s.id],
        |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "dailyUsd": r.get::<_, i64>(2)?,
                "rateMilli": r.get::<_, i64>(3)?, "firstDay": r.get::<_, i64>(4)?, "days": r.get::<_, i64>(5)?,
                "amountUnits": number(r.get(6)?), "status": r.get::<_, String>(7)?,
                "failure": r.get::<_, Option<String>>(8)?, "appliedMs": r.get::<_, Option<i64>>(9)?,
                "periodSeq": r.get::<_, i64>(10)?, "createdMs": r.get::<_, i64>(11)?}))
        },
    )?;
    let days = rows(
        c,
        "SELECT d.day,SUM(fee_units),SUM(refund_units),SUM(commission_units),MAX(down_seconds),MAX(quota_usd),MAX(used_picos),
            MIN(usage_source),MIN(unlock_ms),SUM(payout='pending'),SUM(payout='disputed'),SUM(payout='refunded'),SUM(x.cover_units)
         FROM share_daily_settlements d LEFT JOIN share_daily_covers x ON ?2 AND x.lot_id=d.lot_id AND x.day=d.day AND x.status!='void'
         WHERE subscription_id=?1 GROUP BY d.day ORDER BY d.day DESC LIMIT 120",
        params![s.id, seller],
        |r| {
            let mut day = json!({"day": r.get::<_, i64>(0)?, "feeUnits": number(r.get(1)?), "refundUnits": number(r.get(2)?),
                "commissionUnits": number(r.get(3)?), "downSeconds": r.get::<_, i64>(4)?, "quotaUsd": r.get::<_, i64>(5)?,
                "settledUsedPicos": r.get::<_, Option<String>>(6)?, "usageSource": r.get::<_, String>(7)?,
                "claimableUntilMs": r.get::<_, i64>(8)?, "claimable": r.get::<_, i64>(9)? > 0,
                "disputed": r.get::<_, i64>(10)? > 0, "claimRefunded": r.get::<_, i64>(11)? > 0});
            if seller {
                day["coverUnits"] = json!(number(r.get(12)?));
            }
            Ok(day)
        },
    )?;
    let usage = if s.whole {
        whole::days(c, s, seller)?
    } else {
        rows(
            c,
            "SELECT day,used_picos,final,unpriced_requests>0 OR used_picos!='0' FROM share_daily_usage WHERE subscription_id=?1 ORDER BY day DESC LIMIT 120",
            params![s.id],
            |r| {
                Ok(
                    json!({"day": r.get::<_, i64>(0)?, "usedPicos": r.get::<_, String>(1)?, "final": r.get::<_, bool>(2)?,
                    "hasRequests": !seller && r.get::<_, bool>(3)?}),
                )
            },
        )?
    };
    let outages = rows(
        c,
        "SELECT started_ms,ended_ms,reason FROM share_daily_outages WHERE share_id=?1
         AND COALESCE(ended_ms,?3)>=?2 AND started_ms<=?3 ORDER BY started_ms DESC LIMIT 500",
        params![s.share, s.created, ts],
        |r| {
            let reason: String = r.get(2)?;
            Ok(
                json!({"startedMs": r.get::<_, i64>(0)?, "endedMs": r.get::<_, Option<i64>>(1)?,
                "reason": if seller {reason.as_str()} else {outage::buyer_reason(&reason)}}),
            )
        },
    )?;
    let mut claims = rows(
        c,
        "SELECT id,day,reason,opened_ms,resolution,note,resolved_ms FROM share_daily_claims WHERE subscription_id=?1 ORDER BY opened_ms DESC",
        params![s.id],
        claim_row,
    )?;
    let plan = (!seller && !s.trial)
        .then(|| renewal_plan::plan(c, &s.buyer, ts, renewal::end_ms(s), None))
        .transpose()?;
    let speeds = (!seller)
        .then(|| speed::mine(c, std::slice::from_ref(s), ts))
        .transpose()?;
    let mut view = summary(
        c,
        s,
        seller,
        ts,
        plan.as_ref().and_then(|p| p.get(&s.id)),
        None,
        speeds.as_ref().and_then(|book| book.get(&s.id)),
    )?;
    view["lots"] = lots.into();
    view["days"] = days.into();
    view["usage"] = usage.into();
    view["outages"] = outages.into();
    for claim in &mut claims {
        attach_claim(c, claim)?;
    }
    view["claims"] = claims.into();
    Ok(view)
}

fn attach_claim(c: &Connection, claim: &mut Value) -> Result<()> {
    let id = claim["id"].as_str().unwrap_or_default().to_owned();
    Share.attach(c, &id, claim)
}

fn claim_row(r: &Row<'_>) -> crate::db::Result<Value> {
    Ok(
        json!({"id": r.get::<_, String>(0)?, "day": r.get::<_, i64>(1)?, "reason": r.get::<_, String>(2)?,
        "openedMs": r.get::<_, i64>(3)?, "resolution": r.get::<_, Option<String>>(4)?,
        "note": r.get::<_, Option<String>>(5)?, "resolvedMs": r.get::<_, Option<i64>>(6)?}),
    )
}

/// The seller's Shares with the models a buyer could use, before pricing is
/// looked up outside the database lock.
pub(super) struct Candidate {
    pub supplier: Option<String>,
    pub share: String,
    pub installation: String,
    pub models: Vec<String>,
    pub view: Value,
}

pub(crate) const ACTIVE_OFFER: &str = "status='active'";

/// Counts for the owner's Client picker. A trial converting to paid use and
/// several Shares bought by the same person still count as one buyer.
pub(crate) fn client_counts(
    c: &Connection,
    owner: Option<&str>,
) -> Result<std::collections::HashMap<String, (i64, i64)>> {
    let Some(owner) = owner.filter(|s| !s.trim().is_empty()) else {
        return Ok(Default::default());
    };
    Ok(rows(
        c,
        &format!(
            "WITH uses AS (
            SELECT installation_id,buyer_id,NULL AS on_sale FROM online_client_share_buyers
            UNION ALL
            SELECT installation_id,NULL,share_id FROM share_daily_offers WHERE {ACTIVE_OFFER}
         )
         SELECT i.id,count(DISTINCT buyer_id),count(DISTINCT on_sale)
         FROM installations i LEFT JOIN uses ON uses.installation_id=i.id
         WHERE i.owner_verified_at IS NOT NULL AND lower(trim(i.owner_email))=lower(?1)
         GROUP BY i.id"
        ),
        params![owner.trim()],
        |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))),
    )?
    .into_iter()
    .collect())
}

/// Owner only. Include prepaid orders waiting for their first reset, without
/// projecting future renewals. Seat rentals have no daily period.
pub(crate) fn client_share_use(c: &Connection, installation: &str) -> Result<Option<Value>> {
    let shares = rows(
        c,
        "WITH live AS (SELECT * FROM online_client_share_buyers WHERE installation_id=?1)
         SELECT b.share_id,coalesce(s.subdomain,b.share_id),count(DISTINCT b.buyer_id),
                max(coalesce(d.period_first_day+d.period_days,(
                    SELECT max(first_day+days) FROM share_daily_lots
                    WHERE subscription_id=d.id AND kind='base' AND status IN ('scheduled','pending')
                )))*?2, max(d.trial_ends_ms), coalesce(max(o.status!='closed' AND (d.kind='trial'
                    OR (coalesce(d.next_daily_usd,1)>0 AND d.seller_declined=0))),0),
                (SELECT count(DISTINCT buyer_id) FROM live)
         FROM live b LEFT JOIN shares s ON s.share_id=b.share_id
         LEFT JOIN share_daily_subscriptions d ON d.id=b.daily_id
         LEFT JOIN share_daily_offers o ON o.id=d.offer_id
         GROUP BY b.share_id ORDER BY 2,1",
        params![installation, DAY_MS],
        |r| {
            let paid: Option<i64> = r.get(3)?;
            let trial: Option<i64> = r.get(4)?;
            Ok((
                r.get::<_, i64>(6)?,
                json!({
                    "shareId": r.get::<_,String>(0)?, "name": r.get::<_,String>(1)?,
                    "buyers": r.get::<_,i64>(2)?, "endsMs": paid.max(trial),
                    "trial": trial > paid, "renewable": r.get::<_,bool>(5)?,
                }),
            ))
        },
    )?;
    let Some(&(buyers, _)) = shares.first() else {
        return Ok(None);
    };
    Ok(Some(
        json!({"buyers": buyers, "shares": shares.into_iter().map(|(_,s)| s).collect::<Vec<_>>()}),
    ))
}

pub(super) fn candidates(
    c: &Connection,
    owner: &str,
    installation: Option<&str>,
    ts: i64,
) -> Result<Vec<Candidate>> {
    let shares: Vec<(String, bool, String)> = rows(
        c,
        "SELECT s.share_id,coalesce(l.state='listed',0),s.installation_id FROM shares s
         LEFT JOIN online_client_listings l ON l.installation_id=s.installation_id
         WHERE lower(s.owner_email)=lower(?1) AND (?2 IS NULL OR s.installation_id=?2)
         ORDER BY s.subdomain LIMIT CASE WHEN ?2 IS NULL THEN 200 ELSE -1 END",
        params![owner, installation],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut out = Vec::new();
    c.page_keys(By::Share, shares.iter().map(|r| r.0.as_str()));
    c.page_keys(By::Client, shares.iter().map(|r| r.2.as_str()));
    for (id, client_listed, _) in shares {
        out.extend(candidate(c, id, client_listed, ts)?);
    }
    Ok(out)
}

pub(super) fn candidate(
    c: &Connection,
    id: String,
    client_listed: bool,
    ts: i64,
) -> Result<Option<Candidate>> {
    let at = DateTime::from_timestamp_millis(ts).unwrap_or_else(Utc::now);
    let Some(share) = daily::share_tx(c, &id)? else {
        return Ok(None);
    };
    let shown = shown_from(c, &id, Some(&share), ts)?;
    let listed: Option<String> = c
        .batch_row(crate::db::By::Share,
            "SELECT id,share_id FROM share_daily_offers WHERE share_id IN (SELECT value FROM json_each(?1)) AND status!='closed'",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    let mut candidate = Candidate {
        supplier: crate::supplier_prices::Bindings::share(c, &id)?
            .get(&share.app)
            .map(String::from),
        view: json!({
            "shareId": id,
            "shareName": shown.name,
            "clientListed": client_listed,
            "appType": share.app,
            "providerType": offers::provider_type(share.capability.as_ref()),
            "provider": shown.provider,
            "providerIdentity": shown.identity,
            "subscriptionLevel": shown.subscription_level,
            "fixedModel": shown.fixed_model,
            "parallelLimit": share.parallel_limit,
            "offerId": listed,
            "capacity": usage::capacity(c, &id, ts)?,
            "plan": pools::plan_of(&share).filter(|_| !share.custom),
            "webSearch": shown.search,
            "blockedReason": offers::obstacle(c, &id, &share.installation, None, false)?,
            "wholeBlockedReason": offers::obstacle(c, &id, &share.installation, None, true)?,
            "currentIssue": daily::blocking_reason_tx(c, &id, &share.app, at)?,
            "ending": ending::date(&share, ts),
        }),
        share: id,
        installation: share.installation,
        models: shown.models,
    };
    if shown.limits.credits_used_up && candidate.view["currentIssue"] == "quota_blocked" {
        candidate.view["creditsUsedUp"] = json!(true);
    }
    if let Some(source) = shown.source {
        candidate.view["source"] = source;
    }
    Ok(Some(candidate))
}

pub(super) const PAYING_BUYERS: &str = "kind='paid' AND status IN ('active','renewing')";

pub(crate) fn affected_buyers_by_share(
    c: &Connection,
) -> Result<std::collections::HashMap<String, i64>> {
    Ok(rows(
        c,
        &format!(
            "SELECT share_id,COUNT(*) FROM share_daily_subscriptions
             JOIN shares USING(share_id,installation_id) WHERE {PAYING_BUYERS} GROUP BY share_id"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?
    .into_iter()
    .collect())
}

fn affected_buyers(
    c: &Connection,
    share: &str,
    installation: &str,
    offer: Option<&str>,
) -> Result<i64> {
    let rows = c.batch_rows(
        By::Share,
        &format!(
            "SELECT installation_id,offer_id,share_id FROM share_daily_subscriptions
         WHERE share_id IN (SELECT value FROM json_each(?1)) AND {PAYING_BUYERS}"
        ),
        params![share],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    Ok(rows
        .iter()
        .filter(|(i, o)| i == installation && offer.is_none_or(|id| id == o))
        .count() as i64)
}

/// A closed offer can still have paying buyers. Never forward the seller view
/// or its subscription details to the installation.
pub(super) fn client_sale(c: &Connection, candidate: &Candidate, policy: &Policy) -> Result<Value> {
    let mut daily = match candidate.view["offerId"].as_str() {
        Some(id) => {
            let o = offer(c, id)?;
            if o.installation != candidate.installation || o.share != candidate.share {
                return Err(missing("offer"));
            }
            let sold = sold(c, &o.share)?;
            let min = orders::choices(o.least(policy), o.total - sold)
                .last()
                .copied()
                .unwrap_or(o.min);
            json!({"status": o.status, "whole": o.whole, "totalDailyUsd": o.total,
                   "soldDailyUsd": sold, "minDailyUsd": min, "rateMilli": o.rate,
                   "startingPriceCents": monthly_price_cents(min, o.rate)})
        }
        None => json!({"status": "unlisted"}),
    };
    let reason = if !policy.sales_enabled {
        json!("DAILY_SALES_DISABLED")
    } else if daily["status"] != "unlisted" {
        json!("DAILY_OFFER_EXISTS")
    } else {
        candidate.view["blockedReason"].clone()
    };
    daily["canList"] = json!(reason.is_null());
    daily["blockedReason"] = reason;
    Ok(
        json!({"daily": daily, "affectedBuyers": affected_buyers(c, &candidate.share, &candidate.installation, None)?}),
    )
}

// Keep the seller and offer projections on the same ledger rows. A paid
// subscription can have a buyer before its first settlement. Covers can
// still be due after the entire day's service fee has been refunded.
const SELLING_INCOME: &str = "WITH income AS (
    SELECT s.id AS subscription_id,s.provider_user_id,s.offer_id,s.share_id,s.buyer_user_id,s.status,d.day,d.fee_units,x.cover_units,
        d.payout IN ('pending','disputed') OR x.status='pending' AS settling,
        CASE WHEN d.payout='refunded' THEN d.fee_units ELSE d.refund_units END AS refunded,
        CASE WHEN d.payout='credited' THEN d.commission_units ELSE 0 END AS commission,
        CASE WHEN d.payout='credited' THEN d.fee_units-d.refund_units-d.commission_units ELSE 0 END
            + CASE WHEN x.status='credited' THEN x.cover_units ELSE 0 END AS credited,
        CASE WHEN d.payout IN ('pending','disputed') THEN d.fee_units-d.refund_units-d.commission_units ELSE 0 END
            + CASE WHEN x.status='pending' THEN x.cover_units ELSE 0 END AS waiting
    FROM share_daily_subscriptions s
    LEFT JOIN share_daily_settlements d ON d.subscription_id=s.id
    LEFT JOIN share_daily_covers x ON x.lot_id=d.lot_id AND x.day=d.day AND x.status!='void'
    WHERE s.kind='paid'
)";

pub(super) fn selling_summary_sql() -> String {
    format!("{SELLING_INCOME}
        SELECT SUM(credited+waiting) FILTER (WHERE day BETWEEN unixepoch(?2*86400,'unixepoch','start of month')/86400 AND ?2),
               SUM(waiting),COUNT(DISTINCT buyer_user_id) FILTER (WHERE status!='ended'),
               SUM(refunded) FILTER (WHERE day BETWEEN ?2-29 AND ?2)
        FROM income WHERE provider_user_id=?1")
}

fn selling_summary(c: &Connection, seller: &str, ts: i64) -> crate::db::Result<Value> {
    c.query_row(&selling_summary_sql(), params![seller, day_of(ts)], |r| {
        Ok(
            json!({"monthNetUnits": number(r.get(0)?), "pendingUnits": number(r.get(1)?),
                  "buyers": r.get::<_, i64>(2)?, "refunded30dUnits": number(r.get(3)?)}),
        )
    })
}

// Every paid start has a base lot. Expansions can only follow it. Use the
// partial period index for eligibility, including lots already paid out.
const DEPARTED: &str = "s.provider_user_id=?1 AND s.kind='paid' AND s.status='ended'
    AND s.ended_ms BETWEEN ?2 AND ?3 AND EXISTS (
        SELECT 1 FROM share_daily_lots l INDEXED BY share_daily_record_period WHERE l.subscription_id=s.id AND l.kind='base'
        AND l.status IN ('active','closed') AND l.applied_ms IS NOT NULL)";

pub(super) fn departed_list_sql() -> String {
    format!("SELECT offer_id,COUNT(DISTINCT buyer_user_id) FILTER (WHERE ended_ms>=?4),
                    json_group_array(id) FILTER (WHERE pos<=50)
        FROM (SELECT s.offer_id,s.id,s.buyer_user_id,s.ended_ms,
                     row_number() OVER (PARTITION BY s.offer_id ORDER BY s.ended_ms DESC,s.id DESC) AS pos
              FROM share_daily_subscriptions s INDEXED BY share_daily_record_seller
              WHERE {DEPARTED} AND s.offer_id IN (SELECT value FROM json_each(?5))
              ORDER BY s.offer_id,s.ended_ms DESC,s.id DESC)
        GROUP BY offer_id")
}

fn departed_list(
    c: &Connection,
    seller: &str,
    offers: &[Offer],
    ts: i64,
) -> Result<HashMap<String, (i64, Value)>> {
    let ids: Vec<_> = offers.iter().map(|o| &o.id).collect();
    let list = rows(
        c,
        &departed_list_sql(),
        params![
            seller,
            ts - 90 * DAY_MS,
            ts,
            ts - 30 * DAY_MS,
            json!(ids).to_string()
        ],
        |r| {
            Ok((
                r.get(0)?,
                (
                    r.get(1)?,
                    serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                ),
            ))
        },
    )?;
    Ok(list.into_iter().collect())
}

pub(super) fn departed_detail_sql() -> String {
    // Limit before reading settlement history. Include expansion lots via
    // the buyer/request index, even when their first day has no ledger row.
    let exit = settle::exit_sql("r.id");
    format!("{SELLING_INCOME}, recent AS (
        SELECT s.id,s.buyer_user_id,s.buyer_email,s.current_daily_usd,s.whole,s.ended_ms,s.end_reason,
               count(*) OVER () AS total
        FROM share_daily_subscriptions s INDEXED BY idx_share_daily_sub_share
        WHERE {DEPARTED} AND s.offer_id=?4 AND s.share_id=?5
        ORDER BY s.ended_ms DESC,s.id DESC LIMIT 50
    )
    SELECT r.id,r.buyer_email,CASE WHEN NOT r.whole THEN r.current_daily_usd END,r.whole,
           (SELECT MIN(applied_ms) FROM share_daily_lots WHERE subscription_id=r.id
            AND kind='base' AND status IN ('active','closed')),r.ended_ms,r.end_reason,
           CASE WHEN r.end_reason='exit' THEN ({exit}) END,
           SUM(i.credited+i.waiting),SUM(i.refunded),
           COALESCE(MAX(i.settling),0) OR EXISTS (
             SELECT 1 FROM share_daily_lots l WHERE l.buyer_user_id=r.buyer_user_id
              AND l.subscription_id=r.id AND l.status NOT IN ('closed','failed')),r.total
    FROM recent r CROSS JOIN income i ON i.subscription_id=r.id
    GROUP BY r.id ORDER BY r.ended_ms DESC,r.id DESC")
}

fn departed_detail(c: &Connection, o: &Offer, ts: i64) -> Result<(Vec<Value>, i64)> {
    let mut total = 0;
    let items = rows(
        c,
        &departed_detail_sql(),
        params![o.seller, ts - 90 * DAY_MS, ts, o.id, o.share],
        |r| {
            let mut item = json!({
                "id": r.get::<_, String>(0)?, "buyerEmail": r.get::<_, String>(1)?,
                "dailyUsd": r.get::<_, Option<i64>>(2)?, "whole": r.get::<_, bool>(3)?,
                "startedMs": r.get::<_, i64>(4)?, "endedMs": r.get::<_, i64>(5)?,
                "reason": r.get::<_, Option<String>>(6)?,
                "earnedUnits": number(r.get(8)?), "refundedUnits": number(r.get(9)?),
                "settling": r.get::<_, bool>(10)?,
            });
            settle::attach_exit(&mut item, r.get(7)?);
            total = r.get(11)?;
            Ok(item)
        },
    )?;
    Ok((items, total))
}

pub(super) fn selling(c: &Connection, seller: &str, ts: i64) -> Result<Value> {
    let offers = rows(
        c,
        &format!(
            "SELECT {OFFER} FROM share_daily_offers WHERE provider_user_id=?1 ORDER BY status='closed',created_ms DESC LIMIT 200"
        ),
        params![seller],
        offer_row,
    )?;
    prepare_offers(c, &offers);
    content_notices::prepare_impact(c, &offers, ts)?;
    let mut market = listing_advice::Market::default();
    let policy = policy(c)?;
    let loads = load::Snapshot::read(c, seller, None, ts)?;
    let speeds = speed::selling(c, &offers, &policy, ts)?;
    let mut departed = departed_list(c, seller, &offers, ts)
        .inspect_err(|error| {
            tracing::warn!(%error, "could not load recent departures for listings");
        })
        .ok();
    if let Some(list) = &departed {
        c.page_keys(
            By::Subscription,
            list.values().filter_map(|(_, ids)| ids[0].as_str()),
        );
    }
    let items = offers
        .iter()
        .map(|o| {
            let mut item = offer_view(c, o, ts, market.review(c, o, ts)?, &loads, &policy, &speeds)?;
            item["steady"] = json!(item["uptimeMilli"].as_i64().is_none_or(|n| n >= STEADY));
            // As in buyers(), count the Share's live buyers, but link a
            // subscription only to its own offer when the Share was relisted.
            let mut live = c.batch_rows(crate::db::By::Share,
                "SELECT offer_id,id,CASE WHEN whole AND status='active' THEN period_first_day+period_days END,share_id
                 FROM share_daily_subscriptions WHERE share_id IN (SELECT value FROM json_each(?1)) AND kind='paid' AND status!='ended'",
                params![o.share],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?)),
            )?;
            item["buyers"] = json!(live.len());
            live.retain(|(id, _, _)| id == &o.id);
            if o.whole {
                item["rentedUntilMs"] = json!(live.iter().find_map(|v| v.2).map(|day| day * DAY_MS));
            }
            item["subscriptionIds"] = live.into_iter().map(|(_,id,_)| Value::String(id)).collect();
            if let Some(list) = &mut departed {
                let (count, ids) = list.remove(&o.id).unwrap_or_else(|| (0, json!([])));
                if item["shareName"].is_null() && let Some(id) = ids[0].as_str() {
                    item["shareName"] = subscription_name(c, id, None)?.into();
                }
                item["departed30d"] = json!(count);
                item["departedIds"] = ids;
            }
            Ok(item)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut view = json!({"policy": policy, "items": items, "sellerRecord": record::one(c, seller, ts)?,
        "approvalRequired": market_access::listed_share_needs_approval_tx(c, seller)?});
    // Totals cover even retired offers beyond the page. Failure must not
    // prevent the seller from managing the listings we already have.
    if let Ok(summary) = selling_summary(c, seller, ts) {
        view["summary"] = summary;
    }
    Ok(view)
}

/// Start with this seller's subscriptions on this Share. The event index
/// finds their orders by subject, then the lot is a primary-key lookup.
fn order_failure(c: &Connection, o: &Offer, ts: i64) -> Result<Value> {
    Ok(c.batch_row(crate::db::By::Share,
        "SELECT e.kind,e.created_ms,l.failure,l.amount_units,s.share_id
         FROM share_daily_subscriptions s INDEXED BY idx_share_daily_sub_share
         CROSS JOIN share_daily_events e ON e.subject=s.id
         CROSS JOIN share_daily_lots l ON l.id=e.detail_json->>'lotId'
         WHERE s.share_id IN (SELECT value FROM json_each(?1)) AND s.provider_user_id=?2 AND s.kind='paid'
           AND e.created_ms BETWEEN ?3 AND ?4
           AND (e.kind='lot_started' OR (e.kind='lot_failed' AND (l.kind='expand' OR l.period_seq=1)
                AND l.failure IN ('client_refused','client_silent','start_unavailable')))
         ORDER BY e.created_ms DESC,e.seq DESC",
        params![o.share, o.seller, ts - WEEK_MS, ts],
        |r| {
            if r.get::<_, String>(0)? == "lot_started" {
                return Ok(Value::Null);
            }
            Ok(
                json!({"atMs":r.get::<_, i64>(1)?, "reason":r.get::<_, String>(2)?,
                "amountUnits":units(r.get(3)?)}),
            )
        },
    )
    .optional()?
    .unwrap_or(Value::Null))
}

fn offer_view(
    c: &Connection,
    o: &Offer,
    ts: i64,
    advice: Value,
    loads: &load::Snapshot,
    policy: &Policy,
    speeds: &speed::Book,
) -> Result<Value> {
    let share = daily::share_tx(c, &o.share)?;
    let shown = shown_from(c, &o.share, share.as_ref(), ts)?;
    let (fees, refunds, commissions, credited, waiting, cover): (
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    ) = c.batch_row(By::Offer,
        &format!("{SELLING_INCOME}
            SELECT SUM(fee_units),SUM(refunded),SUM(commission),SUM(credited),SUM(waiting),SUM(cover_units),offer_id
            FROM income WHERE offer_id IN (SELECT value FROM json_each(?1))
              AND share_id=(SELECT share_id FROM share_daily_offers WHERE id=income.offer_id) GROUP BY offer_id"),
        params![o.id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    ).optional()?.unwrap_or_default();
    let uptime = outage::offer_uptime(c, o, ts)?;
    let (parts, capacity, load) = match loads.view(o, policy, !advice.is_null()) {
        Some((parts, capacity, load)) => (parts.to_vec(), capacity.clone(), load),
        None => (
            sold_parts(c, &o.share)?,
            usage::capacity(c, &o.share, ts)?,
            Value::Null,
        ),
    };
    let sold: i64 = parts.iter().sum();
    let outage = outage::current(c, &o.share)?;
    let reason = outage.as_ref().map(|(_, reason)| reason.as_str());
    let affected = if outage.is_some() {
        affected_buyers(c, &o.share, &o.installation, Some(&o.id))?
    } else {
        0
    };
    let mut view = json!({
        "id": o.id,
        "shareId": o.share,
        "shareName": shown.name,
        "appType": o.app,
        "providerType": o.provider_type,
        "provider": shown.provider,
        "providerIdentity": shown.identity,
        "subscriptionLevel": shown.subscription_level,
        "models": shown.models,
        "fixedModel": shown.fixed_model,
        "status": o.status,
        "revision": o.revision,
        "whole": o.whole,
        "allowSevenDays": o.allow_seven_days,
        "privateDays": whole::record(c, &o.seller, ts)?,
        "totalDailyUsd": o.total,
        "minDailyUsd": o.min,
        "rateMilli": o.rate,
        "trialEnabled": o.trial,
        "advice": advice,
        "contentImpact": content_notices::impact(c,o,ts)?,
        "soldDailyUsd": sold,
        "pressure": if o.whole {Value::Null} else {concurrency::pressure(c, &o.share, shown.parallel_limit, &parts, ts)?},
        "soldParts": parts,
        "availableDailyUsd": (o.total - sold).max(0),
        "capacity": capacity,
        "load": load,
        "uptimeMilli": uptime.milli,
        "uptimeDays": uptime.days,
        "outage": outage.is_some(),
        "outageReason": reason,
        "outageSinceMs": outage.as_ref().map(|(start, _)| start),
        "outageResetMs": shown.limits.reset.filter(|_| reason == Some("quota_blocked")),
        "affectedBuyers": affected,
        "settledUnits": number(fees),
        "refundedUnits": number(refunds),
        "commissionUnits": number(commissions),
        "creditedUnits": number(credited),
        "escrowUnits": number(waiting),
        "createdMs": o.created,
    });
    if o.status == "closed" && c.batch_scalar::<bool>(
        By::Offer,
        "SELECT EXISTS(SELECT 1 FROM share_daily_events WHERE subject=?1 AND kind='offer_status'
           AND created_ms>=?2 AND detail_json->>'reason'='client_gone')",
        params![o.id, ts.saturating_sub(30 * DAY_MS)],
    )? {
        view["closeReason"] = json!("client_gone");
    }
    view["watchedMs"] = json!(uptime.watched_ms);
    if let Some(source) = shown.source {
        view["source"] = source;
    }
    view["coverUnits"] = json!(number(cover));
    view["officialLimits"] = shown.limits.official;
    view["allowWebSearch"] = json!(o.allow_web_search);
    view["webSearch"] = json!(shown.search);
    let performance = speeds.get(&o.id);
    view["speed"] = json!(performance.and_then(|row| row.speed.as_ref()));
    view["failures"] = json!(performance.map_or(&[][..], |row| row.failures.as_slice()));
    view["orderFailure"] = order_failure(c, o, ts)?;
    if outage.is_some() {
        let mut waiting = starts::summary(c, &o.seller, &o.share, day_of(ts), Some(&o.id))?;
        if !waiting.is_null() && reason.is_some_and(outage::is_platform) {
            waiting["deadlineMs"] = Value::Null;
        }
        view["orderWaiting"] = waiting;
    }
    view["ending"] = match &share {
        Some(share) => ending::card(c, o, share, ts)?,
        None => Value::Null,
    };
    view["ownLimits"] = json!(performance.map_or(0, |row| row.own_limits));
    Ok(view)
}

pub(super) fn selling_detail(c: &Connection, o: &Offer, ts: i64) -> Result<Value> {
    let mut view = selling_offer(c, o, ts)?;
    match departed_detail(c, o, ts) {
        Ok((items, total)) => {
            if view["shareName"].is_null()
                && let Some(id) = items.first().and_then(|s| s["id"].as_str())
            {
                view["shareName"] = subscription_name(c, id, None)?.into();
            }
            view["departed"] = items.into();
            view["departedTotal"] = json!(total);
        }
        Err(error) => tracing::warn!(%error, "could not load recent departures for listing"),
    }
    Ok(view)
}

pub(super) fn selling_offer(c: &Connection, o: &Offer, ts: i64) -> Result<Value> {
    let subs = rows(
        c,
        &format!(
            "SELECT {SUB} FROM share_daily_subscriptions WHERE offer_id=?1 AND share_id=?2 AND status!='ended' ORDER BY created_ms DESC LIMIT 200"
        ),
        params![o.id, o.share],
        sub_row,
    )?;
    let loads = if o.whole {
        load::Snapshot::default()
    } else {
        load::Snapshot::read(c, &o.seller, Some(&o.share), ts)?
    };
    let policy = policy(c)?;
    let mut view = offer_view(
        c,
        o,
        ts,
        listing_advice::review(c, o, ts)?,
        &loads,
        &policy,
        &speed::selling(c, std::slice::from_ref(o), &policy, ts)?,
    )?;
    view["buyers"] = json!(buyers(c, &o.share)?);
    view["commissionBps"] = json!(crate::market_commission::terms_at_tx(c, &time(ts)?)?.rate_bps);
    let empty = load::Week::default();
    view["subscriptions"] = subs
        .iter()
        .map(|s| {
            summary(
                c,
                s,
                true,
                ts,
                None,
                Some(loads.subscriptions.get(&s.id).unwrap_or(&empty)),
                None,
            )
        })
        .collect::<Result<Vec<_>>>()?
        .into();
    Ok(view)
}

pub(super) fn admin(c: &Connection) -> Result<Value> {
    let mut claims = rows(
        c,
        "SELECT k.id,k.day,k.reason,k.opened_ms,k.resolution,k.note,k.resolved_ms,k.subscription_id,h.subdomain,
            (SELECT SUM(fee_units-refund_units) FROM share_daily_settlements d WHERE d.subscription_id=s.id AND d.day=k.day)
         FROM share_daily_claims k JOIN share_daily_subscriptions s ON s.id=k.subscription_id
         LEFT JOIN shares h ON h.share_id=s.share_id
         WHERE k.id IN (SELECT claim_id FROM market_claim_feedback WHERE market='share' AND closed_ms IS NULL
            UNION ALL SELECT id FROM (SELECT id FROM share_daily_claims WHERE resolved_ms IS NOT NULL ORDER BY opened_ms DESC LIMIT 200))
         ORDER BY k.resolved_ms IS NOT NULL,k.opened_ms DESC",
        [],
        |r| {
            let mut view = claim_row(r)?;
            view["subscriptionId"] = json!(r.get::<_, String>(7)?);
            view["share"] = json!(r.get::<_, Option<String>>(8)?);
            view["disputableUnits"] = json!(number(r.get(9)?));
            Ok(view)
        },
    )?;
    c.page_keys(
        By::Subscription,
        claims.iter().filter_map(|k| k["subscriptionId"].as_str()),
    );
    for claim in &mut claims {
        if claim["share"].is_null()
            && let Some(id) = claim["subscriptionId"].as_str()
        {
            claim["share"] = notice_label(subscription_name(c, id, None)?).into();
        }
        attach_claim(c, claim)?;
    }
    let count = |sql: &str| -> Result<i64> { Ok(c.query_row(sql, [], |r| r.get(0))?) };
    Ok(json!({
        "policy": policy(c)?,
        "claims": claims,
        "privateUse": whole::admin(c)?,
        "activeOffers": count("SELECT COUNT(*) FROM share_daily_offers WHERE status='active'")?,
        "paidSubscriptions": count("SELECT COUNT(*) FROM share_daily_subscriptions WHERE kind='paid' AND status!='ended'")?,
        "openOutages": count("SELECT COUNT(*) FROM share_daily_outages WHERE ended_ms IS NULL")?,
        "mismatches": rows(c, &format!("SELECT DISTINCT id FROM ({}) LIMIT 100", covers::MISMATCHES), [], |r| r.get::<_, String>(0))?,
    }))
}

/// The whole trail of one subscription, for deciding a claim.
pub(super) fn evidence(c: &Connection, id: &str, ts: i64) -> Result<Value> {
    let s = sub(c, id)?;
    let mut view = detail(c, &s, true, ts)?;
    view["sellerUserId"] = json!(s.seller);
    view["buyerUserId"] = json!(s.buyer);
    view["shareId"] = json!(s.share);
    view["events"] = rows(
        c,
        "SELECT actor,kind,detail_json,created_ms FROM share_daily_events WHERE subject=?1 ORDER BY seq DESC LIMIT 500",
        params![id],
        |r| {
            Ok(json!({"actor": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?,
                "detail": serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or_default(),
                "createdMs": r.get::<_, i64>(3)?}))
        },
    )?
    .into();
    Ok(view)
}
