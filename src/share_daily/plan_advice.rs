//! What a Token buyer's own last days would have cost on a daily-quota Share.
use super::*;
use crate::share_market::{ShareMarketAppCapability, daily};
use std::collections::{BTreeMap, BTreeSet};

const WINDOW: i64 = 14;
const USD: i64 = 100 * crate::market_common::MONEY_UNITS_PER_MINOR;

/// One day of one model at one discount, in wallet units.
struct Use {
    day: i64,
    model: String,
    paid: i64,
    /// The same calls at the official price: what a daily quota counts.
    official: i64,
}

struct Candidate {
    offer: Value,
    serves: ShareMarketAppCapability,
    amounts: Vec<i64>,
}

/// Suppliers may put a vendor prefix before the same model name.
fn leaf(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

/// Successful orders of finished UTC days, without the pay-as-you-go orders
/// of the buyer's Share subscriptions: a larger quota is the answer to those.
fn history(c: &Connection, buyer: &str, today: i64) -> Result<(i64, Vec<Use>)> {
    const OWN: &str = "buyer=?1 AND status='success' AND trial_value_units IS NULL AND payout IS NOT 'refunded' AND key_id NOT IN
         (SELECT subject FROM token_market_audit WHERE action='share_daily_overflow')";
    let first: Option<i64> = c.query_row(
        &format!("SELECT min(started_ms)/?2 FROM token_market_orders WHERE {OWN}"),
        params![buyer, DAY_MS],
        |r| r.get(0),
    )?;
    let start = first.unwrap_or(today).max(today - WINDOW);
    let uses = rows(
        c,
        &format!(
            "SELECT started_ms/?4,model,json_extract(terms_json,'$.coefficientPpm'),sum(paid_units)
             FROM token_market_orders
             WHERE {OWN} AND paid_units>0 AND started_ms>=?2 AND started_ms<?3 GROUP BY 1,2,3"
        ),
        params![buyer, start * DAY_MS, today * DAY_MS, DAY_MS],
        |r| {
            let (ppm, paid) = (r.get::<_, i64>(2)?.max(1), r.get::<_, i64>(3)?);
            Ok(Use {
                day: r.get(0)?,
                model: leaf(&r.get::<_, String>(1)?).to_owned(),
                paid,
                official: (i128::from(paid) * 1_000_000 / i128::from(ppm)) as i64,
            })
        },
    )?;
    Ok((today - start, uses))
}

/// Whether a buyer of this Share gets this model for the quota.
pub(super) fn serves(share: &ShareMarketAppCapability, model: &str) -> bool {
    let model = leaf(model);
    if share.model_mode == "fixed" {
        return share.upstream_model.as_deref().map(leaf) == Some(model);
    }
    let refused = (share.request_filter.as_ref()).is_some_and(|filter| !filter.allows(model))
        || share.legacy_blocked_models.iter().any(|m| leaf(m) == model);
    // A Share that publishes no list passes on whatever its provider has.
    let listed = if share.models.is_empty() {
        crate::market_guide::model_family(model) == Some(share.provider_family.as_str())
    } else {
        share.models.iter().any(|m| leaf(m) == model)
    };
    listed && !refused
}

/// Shares this buyer can pay for right now, as the shop shows them.
fn candidates(c: &Connection, buyer: &orders::Buyer, ts: i64) -> Result<Vec<Candidate>> {
    let mut catalog = views::catalog(c, Some(buyer), 30, None, ts)?;
    let mut out = Vec::new();
    for item in catalog["items"].as_array_mut().into_iter().flatten() {
        if item["whole"] != false
            || item["own"] != false
            || item["steady"] != true
            // The quota would not last as long as the replay assumes.
            || !item["burnMilli"].is_null()
            || !item["subscriptionId"].is_null()
            // The Token price it is compared with comes from a known source.
            || item["source"]["custom"] == true
        {
            continue;
        }
        let Some(amounts) = views::catalog_choices(item) else {
            continue;
        };
        let share = offer(c, item["id"].as_str().unwrap_or_default())?.share;
        if let Some(serves) = daily::share_tx(c, &share)?.and_then(|share| share.capability) {
            out.push(Candidate {
                serves,
                amounts,
                offer: item.take(),
            });
        }
    }
    Ok(out)
}

/// Replays the days on one Share and one quota. What does not fit keeps its
/// Token price. Returns the 30-day saving and what to tell the buyer.
fn replay(uses: &[Use], days: i64, on: &Candidate, daily: i64) -> Option<(i64, Value)> {
    let month =
        |units: i64| (i128::from(units) * i128::from(PERIOD_DAYS) / i128::from(days)) as i64;
    let mut by_day = BTreeMap::<i64, (i64, i64)>::new();
    let (mut token, mut extra) = (0, 0);
    let mut uncovered = BTreeSet::new();
    for u in uses {
        token += u.paid;
        if serves(&on.serves, &u.model) {
            let day = by_day.entry(u.day).or_default();
            day.0 += u.paid;
            day.1 += u.official;
        } else {
            uncovered.insert(u.model.as_str());
            extra += u.paid;
        }
    }
    let mut over = 0;
    for (paid, official) in by_day.into_values() {
        let beyond = official - daily * USD;
        if beyond > 0 {
            over += 1;
            extra += (i128::from(paid) * i128::from(beyond) / i128::from(official)) as i64;
        }
    }
    let plan = day_fee(daily, on.offer["rateMilli"].as_i64()?) * PERIOD_DAYS;
    let (token30, extra30) = (month(token), month(extra));
    let saving = token30 - plan - extra30;
    if saving < 5 * USD || saving * 5 < token30 {
        return None;
    }
    let advice = json!({
        "days": days,
        "tokenUnits": units(token),
        "monthlyTokenUnits": units(token30),
        "dailyUsd": daily,
        "offerId": on.offer["id"],
        "shareName": on.offer["shareName"],
        "monthlyPlanUnits": units(plan),
        "monthlyExtraUnits": units(extra30),
        "savingUnits": units(saving),
        "overDays": over,
        "uncoveredModels": uncovered,
    });
    Some((saving, advice))
}

fn best(uses: Vec<Use>, days: i64, offers: &[Candidate]) -> Value {
    let mut families = BTreeMap::<&str, Vec<Use>>::new();
    for u in uses {
        if let Some(family) = crate::market_guide::model_family(&u.model) {
            families.entry(family).or_default().push(u);
        }
    }
    let mut best: Option<(i64, Value)> = None;
    for (family, uses) in families {
        if uses.iter().map(|u| u.day).collect::<BTreeSet<_>>().len() < 5 {
            continue;
        }
        for offer in offers {
            for daily in &offer.amounts {
                if let Some((saving, mut advice)) = replay(&uses, days, offer, *daily)
                    && best.as_ref().is_none_or(|(top, _)| saving > *top)
                {
                    advice["family"] = family.into();
                    best = Some((saving, advice));
                }
            }
        }
    }
    best.map_or(Value::Null, |(_, advice)| advice)
}

/// The Share that would have saved this buyer the most, or null.
pub(crate) fn review(c: &Connection, buyer: &orders::Buyer, ts: i64) -> Result<Value> {
    let (days, uses) = history(c, &buyer.id, day_of(ts))?;
    if days < 7 || uses.len() < 5 {
        return Ok(Value::Null);
    }
    Ok(best(uses, days, &candidates(c, buyer, ts)?))
}

/// Register all referenced offers before the first buyability check. The
/// page connection loads one batch for the offer IDs, then one per dependency.
pub(crate) fn prepare_rechecks<'a>(
    c: &Connection,
    ids: impl Iterator<Item = &'a str>,
) -> Result<BTreeSet<String>> {
    let ids = ids.collect::<BTreeSet<_>>();
    c.page_keys(By::Offer, ids.iter().copied());
    let mut offers = Vec::new();
    for id in ids {
        match offer(c, id) {
            Ok(o) => offers.push(o),
            Err(AppError::NotFound(_)) => continue,
            Err(e) => return Err(e),
        }
    }
    views::prepare_offers(c, &offers);
    Ok(offers.into_iter().map(|o| o.id).collect())
}

/// A notice may be read much later: drop advice the buyer can no longer take.
pub(crate) fn recheck(c: &Connection, buyer: &str, payload: &mut Value, ts: i64) -> Result<()> {
    let Some(id) = payload["planAdvice"]["offerId"].as_str() else {
        return Ok(());
    };
    let daily = payload["planAdvice"]["dailyUsd"].as_i64().unwrap_or(0);
    if crate::market_payments::rentals_paused_tx(c)? || !views::buyable(c, buyer, id, daily, ts)? {
        payload["planAdvice"].take();
    }
    Ok(())
}
