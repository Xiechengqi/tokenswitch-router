//! Seller-only comparisons. Share names and seller identities never leave this snapshot.
use super::*;
use crate::token_market::usage_check::{Burns, real};

pub(super) const IDLE_MS: i64 = 3 * DAY_MS;

/// Only the first successful charge starts a paid subscription. Creating a
/// reservation, growing it and renewing it do not start this clock.
fn last_sale(c: &Connection, o: &Offer) -> Result<Option<i64>> {
    Ok(c.batch_scalar(By::Offer,
        "SELECT MAX(l.applied_ms) FROM share_daily_subscriptions s
         JOIN share_daily_lots l ON l.subscription_id=s.id
         WHERE s.share_id=(SELECT share_id FROM share_daily_offers WHERE id=?1) AND s.offer_id=?1 AND s.kind='paid'
           AND l.kind='base' AND l.period_seq=1 AND l.status!='failed'",
        params![o.id],
    )?)
}

struct Listing {
    offer: Offer,
    family: String,
    level: Option<String>,
    uptime: Option<i64>,
    burn: Option<i64>,
    min: i64,
    left: i64,
}

impl Listing {
    fn steady(&self) -> bool {
        self.uptime.is_none_or(|n| n >= views::STEADY)
    }

    fn peer(&self, other: &Self) -> bool {
        self.offer.seller != other.offer.seller
            && self.family == other.family
            && self.offer.whole == other.offer.whole
            && (!self.offer.whole || (self.level.is_some() && self.level == other.level))
            && other.steady()
            && other.burn.is_none()
    }
}

/// Same inventory and price order as the shop, independent of any one buyer's
/// requested amount. The entire remaining block is always a valid choice.
fn inventory(c: &Connection, ts: i64) -> Result<Vec<Listing>> {
    let policy = policy(c)?;
    let burns = Burns::read(c, "share")?;
    let mut items = Vec::new();
    for o in views::active(c, &policy)? {
        let parts = sold_parts(c, &o.share)?;
        let left = o.total - parts.iter().sum::<i64>();
        let min = o.least(&policy);
        if left < min || parts.len() as i64 >= policy.max_buyers || (o.whole && !parts.is_empty()) {
            continue;
        }
        let share = match offers::ready(c, &o, ts) {
            Ok(share) => share,
            Err(AppError::Coded { .. }) => continue,
            Err(e) => return Err(e),
        };
        let family = match share.identity().category {
            unknown if unknown == "unknown" => o.provider_type.clone(),
            category => category,
        };
        items.push(Listing {
            family,
            level: share.level().map(str::to_owned),
            uptime: outage::uptime(c, &o.share, o.created, ts)?,
            burn: burns.get(&o.seller, &o.share, ""),
            min,
            left,
            offer: o,
        });
    }
    Ok(items)
}

fn price(c: &Connection, listing: &Listing, rate: i64, ts: i64) -> Result<Value> {
    let o = &listing.offer;
    let bps = crate::market_commission::terms_at_tx(c, &time(ts)?)?.rate_bps;
    let income = |daily, rate| {
        let fee = day_fee(daily, rate);
        (fee - commission(fee, bps)) * PERIOD_DAYS
    };
    let gain = income(listing.left, rate);
    // A price already fixed for next period is unaffected by editing today.
    let subs = c.batch_rows(By::Offer,
        &format!(
            "SELECT {SUB},offer_id FROM share_daily_subscriptions WHERE offer_id IN (SELECT value FROM json_each(?1))
         AND share_id=(SELECT share_id FROM share_daily_offers WHERE id=offer_id)
         AND status='active' AND kind='paid' AND renewal_rate_milli IS NULL"
        ),
        params![o.id],
        sub_row,
    )?;
    let mut count = 0;
    let mut loss = 0;
    for s in &subs {
        if renewal::refusal(c, s, o, ts)?.is_some() {
            continue;
        }
        count += 1;
        loss += income(s.next(), o.rate) - income(s.next(), rate);
    }
    Ok(
        json!({"kind":"price","cheapestRateMilli":rate,"monthlyGainUnits":units(gain),
        "renewalLossUnits":units(loss),"renewingBuyers":count,"worth":gain > loss}),
    )
}

/// Load only for the first idle offer, then reuse for the entire seller page or batch.
#[derive(Default)]
pub(super) struct Market(Option<Vec<Listing>>);

impl Market {
    pub(super) fn review(&mut self, c: &Connection, o: &Offer, ts: i64) -> Result<Value> {
        if o.status != "active" || ts - o.updated < IDLE_MS {
            return Ok(Value::Null);
        }
        let last = last_sale(c, o)?;
        let since = last.unwrap_or(o.updated).max(o.updated);
        if ts - since < IDLE_MS {
            return Ok(Value::Null);
        }
        let items = match &self.0 {
            Some(items) => items,
            None => self.0.insert(inventory(c, ts)?),
        };
        let Some(me) = items.iter().find(|p| p.offer.id == o.id) else {
            return Ok(Value::Null);
        };
        let peers: Vec<_> = items.iter().filter(|p| me.peer(p)).collect();
        // The shop goes by the actual price, which only a finding changes.
        let mine = views::real_rate(o.rate, me.burn);
        let rank = 1 + peers
            .iter()
            .filter(|p| views::real_rate(p.offer.rate, None) < mine)
            .count();
        let mut reasons = Vec::new();
        if me.burn.is_some() {
            reasons.push(
                json!({"kind":"usage","rateMilli":o.rate,"actualRateMilli":real(o.rate, me.burn)}),
            );
        }
        if !me.steady() {
            reasons.push(json!({"kind":"unsteady","uptimeMilli":me.uptime}));
        } else if me.burn.is_none()
            && let Some(first) = peers.first()
            && first.offer.rate < o.rate
        {
            // Both modes store a validated rate in 1..=1000. Match it exactly.
            reasons.push(price(c, me, first.offer.rate, ts)?);
        }
        if !o.whole && !peers.is_empty() {
            let mut mins: Vec<_> = peers.iter().map(|p| p.min).collect();
            mins.sort_unstable();
            // The upper median is an actual $5 step and requires a strict majority.
            let median = mins[mins.len() / 2];
            if me.min > median
                && peers
                    .iter()
                    .any(|p| p.min < me.min && (p.left < me.min || p.left >= 2 * p.min))
            {
                reasons
                    .push(json!({"kind":"minimum","minDailyUsd":me.min,"medianDailyUsd":median}));
            }
            if !o.trial && peers.iter().filter(|p| p.offer.trial).count() * 2 >= peers.len() {
                reasons.push(json!({"kind":"noTrial"}));
            }
        }
        Ok(
            json!({"idleDays":(ts-since)/DAY_MS,"everSold":last.is_some(),
            "rank":rank,"peers":peers.len(),"reasons":reasons}),
        )
    }
}

pub(super) fn review(c: &Connection, o: &Offer, ts: i64) -> Result<Value> {
    Market::default().review(c, o, ts)
}
