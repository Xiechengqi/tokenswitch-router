//! Seller-only load. The last slot is today, never part of a completed-day statistic.
use super::*;
use std::collections::HashMap;

const TODAY: usize = WEEK_DAYS as usize;

#[derive(Default)]
pub(super) struct Week {
    paid: [bool; TODAY + 1],
    used: [i128; TODAY + 1],
    /// A buyer had quota that day, but no statement of it came.
    unread: [bool; TODAY + 1],
}

impl Week {
    fn add(&mut self, day: usize, paid: bool, used: Option<i128>) {
        self.paid[day] |= paid;
        self.used[day] = self.used[day].saturating_add(used.unwrap_or(0));
        self.unread[day] |= paid && used.is_none();
    }

    fn completed(&self) -> impl DoubleEndedIterator<Item = i128> + '_ {
        (0..TODAY).filter(|&d| self.paid[d]).map(|d| self.used[d])
    }

    fn average(&self) -> (usize, String) {
        let days = self.completed().count();
        let sum = self.completed().fold(0, i128::saturating_add);
        (days, (sum / days.max(1) as i128).to_string())
    }

    fn peak(&self) -> i128 {
        self.completed().max().unwrap_or(0)
    }

    pub(super) fn today(&self) -> String {
        self.used[TODAY].to_string()
    }

    pub(super) fn usage(&self) -> Value {
        let (days, avg) = self.average();
        let idle = (0..TODAY)
            .rev()
            .take_while(|&d| self.paid[d] && self.used[d] == 0)
            .count();
        json!({"avgPicos":avg, "days":days, "idleDays":idle})
    }
}

#[derive(Default)]
struct Account {
    shares: usize,
    sold: i64,
    listed: i64,
    committed: i64,
    capacity: Value,
    week: Week,
}

struct Stock {
    account: String,
    parts: Vec<i64>,
}

#[derive(Default)]
pub(super) struct Snapshot {
    stock: HashMap<String, Stock>,
    accounts: HashMap<String, Account>,
    offers: HashMap<String, Week>,
    pub(super) subscriptions: HashMap<String, Week>,
}

// A paid day counts once even where base lots overlap, hence DISTINCT. The left
// join keeps days with no statement. Trials contribute readings, not paid days.
pub(super) const HISTORY: &str = "
WITH RECURSIVE days(day) AS (
  SELECT ?2 UNION ALL SELECT day+1 FROM days WHERE day<?3
)
SELECT DISTINCT s.share_id,s.offer_id,s.id,d.day,s.kind='paid',u.used_picos
FROM share_daily_subscriptions s
LEFT JOIN share_daily_lots l ON l.subscription_id=s.id AND l.kind='base'
  AND l.status IN ('active','closed') AND l.first_day+l.days>?2 AND l.first_day<=?3
JOIN days d ON (d.day>=l.first_day AND d.day<l.first_day+l.days
  OR s.kind='trial' AND d.day BETWEEN s.created_ms/?4 AND (s.trial_ends_ms-1)/?4)
LEFT JOIN share_daily_usage u ON u.subscription_id=s.id AND u.day=d.day
WHERE s.share_id IN (SELECT value FROM json_each(?1)) AND s.provider_user_id=?5 AND s.whole=0
  AND (s.ended_ms IS NULL OR d.day*?4<s.ended_ms)";

impl Snapshot {
    // Read the seller's inventory once, or only the account behind a detail page.
    pub(super) fn read(c: &Connection, seller: &str, share: Option<&str>, ts: i64) -> Result<Self> {
        let mut snapshot = Self::default();
        let start = day_of(ts) - WEEK_DAYS;
        let stock = rows(c,
            "SELECT o.share_id,CASE WHEN h.capacity_pool_id!='' THEN 'pool:'||h.capacity_pool_id
                    ELSE 'share:'||o.share_id END,
                MAX(CASE WHEN o.status!='closed' THEN o.total_daily_usd ELSE 0 END)
             FROM share_daily_offers o LEFT JOIN shares h ON h.share_id=o.share_id
             WHERE o.provider_user_id=?1 AND o.whole=0
               AND (?2 IS NULL OR o.share_id=?2 OR (h.capacity_pool_id!='' AND
                  h.capacity_pool_id=(SELECT capacity_pool_id FROM shares WHERE share_id=?2)))
               AND (o.status!='closed' OR EXISTS (SELECT 1 FROM share_daily_subscriptions s
                  WHERE s.share_id=o.share_id AND s.offer_id=o.id AND (s.ended_ms IS NULL OR s.ended_ms>?3)))
             GROUP BY o.share_id",
            params![seller, share, start * DAY_MS],
            |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?, r.get::<_,i64>(2)?)))?;
        c.page_keys(By::Share, stock.iter().map(|(id, _, _)| id.as_str()));
        for (id, account, listed) in stock {
            let parts = sold_parts(c, &id)?;
            let sold = parts.iter().sum::<i64>();
            let pool = snapshot.accounts.entry(account.clone()).or_default();
            pool.shares += 1;
            pool.sold += sold;
            pool.listed += listed;
            pool.committed += listed.max(sold);
            // Never pool capacities by addition. Use the lower recent estimate.
            let capacity = usage::capacity(c, &id, ts)?;
            if let Some(daily) = capacity["dailyUsd"].as_i64()
                && pool.capacity["dailyUsd"].as_i64().is_none_or(|n| daily < n)
            {
                pool.capacity = capacity;
            }
            snapshot.stock.insert(id, Stock { account, parts });
        }
        if snapshot.stock.is_empty() {
            return Ok(snapshot);
        }
        let ids = json!(snapshot.stock.keys().collect::<Vec<_>>()).to_string();
        let mut statement = c.prepare(HISTORY)?;
        for row in statement.query_map(params![ids, start, day_of(ts), DAY_MS, seller], |r| {
            let used: Option<String> = r.get(5)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, bool>(4)?,
                used.and_then(|v| v.parse().ok()),
            ))
        })? {
            let (id, offer, sub, day, paid, used) = row?;
            let index = (day - start) as usize;
            snapshot
                .offers
                .entry(offer)
                .or_default()
                .add(index, paid, used);
            snapshot
                .subscriptions
                .entry(sub)
                .or_default()
                .add(index, paid, used);
            let key = &snapshot.stock[&id].account;
            snapshot
                .accounts
                .get_mut(key)
                .unwrap()
                .week
                .add(index, paid, used);
        }
        Ok(snapshot)
    }

    /// Dollars a day promised or on offer on one account, and what its buyers
    /// used on each of the seven complete days, oldest first. A day some
    /// statement is missing for has no figure.
    pub(super) fn promised(&self, account: &str) -> (i64, [Option<i128>; TODAY]) {
        let Some(account) = self.accounts.get(account) else {
            return (0, [Some(0); TODAY]);
        };
        let week = &account.week;
        let bought = std::array::from_fn(|day| (!week.unread[day]).then_some(week.used[day]));
        (account.committed, bought)
    }

    pub(super) fn view(
        &self,
        o: &Offer,
        policy: &Policy,
        idle: bool,
    ) -> Option<(&[i64], &Value, Value)> {
        let stock = self.stock.get(&o.share).filter(|_| !o.whole)?;
        let account = &self.accounts[&stock.account];
        let empty = Week::default();
        let week = self.offers.get(&o.id).unwrap_or(&empty);
        let (days, avg) = week.average();
        let sold = stock.parts.iter().sum();
        let peak = account.week.peak();
        let advice = account.advice(o, sold, o.least(policy), idle);
        Some((
            &stock.parts,
            &account.capacity,
            json!({
                "todayPicos":week.today(), "avgPicos":avg, "peakPicos":week.peak().to_string(), "days":days,
                "account":{"shares":account.shares,"soldDailyUsd":account.sold,
                    "listedDailyUsd":account.listed,"peakPicos":peak.to_string()},
                "advice":advice
            }),
        ))
    }
}

impl Account {
    fn advice(&self, o: &Offer, sold: i64, min: i64, idle: bool) -> Value {
        let Some(capacity) = self.capacity["dailyUsd"].as_i64() else {
            return Value::Null;
        };
        if self.week.peak() >= quota_picos(capacity) * 9 / 10 {
            return json!({"kind":"full"});
        }
        if self.sold > capacity {
            return json!({"kind":"over"});
        }
        // Another Share may still owe more than its seller now lists.
        let room = capacity - self.committed + (sold - o.total).max(0);
        if !idle && o.status != "closed" && room >= min.max(10) && sold * 5 >= o.total * 4 {
            let add = room.min(offers::MAX_TOTAL_USD - o.total) / STEP_USD * STEP_USD;
            if add > 0 {
                return json!({"kind":"room","addDailyUsd":add});
            }
        }
        Value::Null
    }
}
