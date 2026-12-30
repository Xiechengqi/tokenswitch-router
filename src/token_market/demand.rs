//! Successful orders from the speed refresh, before any streaming or sample limits.
use super::*;
use std::collections::{BTreeMap, HashMap};

pub(super) const DAY_MS: i64 = 86_400_000;

#[derive(Default)]
pub(super) struct Book {
    markets: HashMap<(String, String), Market>, // model, API
}

#[derive(Default)]
struct Market {
    requests: u64,
    counts: HashMap<(speed::Share, String, Option<(i64, i128)>), [u64; 7]>,
}

impl Book {
    pub fn observe(
        &mut self,
        key: &speed::Endpoint,
        share: &speed::Share,
        rate: Option<(i64, i128)>,
        age: i64,
    ) {
        let (model, supplier, api) = key;
        let market = self
            .markets
            .entry((model.clone(), api.clone()))
            .or_default();
        // The scan includes the instant exactly seven days ago.
        let day = ((age - 1).max(0) / DAY_MS) as usize;
        market.requests += 1;
        market
            .counts
            .entry((share.clone(), supplier.clone(), rate))
            .or_default()[day] += 1;
    }

    pub fn apply(
        &self,
        c: &Connection,
        seller: &str,
        rows: &mut [Value],
        schedules: &mut serde_json::Map<String, Value>,
        at: i64,
    ) -> Result<()> {
        let mut selected = HashMap::<_, Vec<_>>::new();
        for row in rows {
            let (Some(model), Some(api)) = (row["model"].as_str(), row["api"].as_str()) else {
                continue;
            };
            let market = self.markets.get(&(model.into(), api.into()));
            row["requests7d"] = json!(market.map_or(0, |m| m.requests));
            if row["selected"] == true
                && let (Some(id), Some(m)) = (row["shareId"].as_str(), market)
            {
                selected.entry(id).or_default().push((
                    m,
                    row["supplier"].as_str(),
                    row["outputCost"].as_str().and_then(|v| v.parse().ok()),
                ));
            }
        }
        for (id, schedule) in schedules {
            if schedule["confirmed"] != true {
                continue;
            }
            let days = listed_days(c, seller, id, at)?;
            let markets = selected.remove(id.as_str()).unwrap_or_default();
            schedule["demand"] = summary(markets, seller, id, days);
            schedule["dailyListed"] = json!(crate::share_daily::occupies_share_tx(c, id)?);
        }
        Ok(())
    }
}

/// Each market comes with the source and the price of this listing.
type Selling<'a> = (&'a Market, Option<&'a str>, Option<i128>);

fn summary(markets: Vec<Selling<'_>>, seller: &str, id: &str, days: usize) -> Value {
    let (mut requests, mut mine, mut lower, mut same) = (0, 0, 0, 0);
    let mut cheaper = BTreeMap::<&str, BTreeMap<i64, u64>>::new();
    for (market, source, current) in markets {
        for ((owner, supplier, paid), counts) in &market.counts {
            let n = counts[..days].iter().sum::<u64>();
            if n == 0 {
                continue;
            }
            requests += n;
            if owner.0 == seller && owner.1 == id {
                mine += n;
            } else if source == Some(supplier) {
                // The price of a source may change, but never between its Shares.
                same += n;
            } else if let (Some((rate, cost)), Some(price)) = (*paid, current) {
                if cost < price {
                    lower += n;
                    *cheaper
                        .entry(supplier)
                        .or_default()
                        .entry(rate)
                        .or_default() += n;
                } else if cost == price {
                    same += n;
                }
            }
        }
    }
    // A source can have several prices. Attribute only orders at the displayed price.
    let top = cheaper
        .iter()
        .max_by_key(|(_, rates)| rates.values().sum::<u64>())
        .and_then(|(supplier, rates)| {
            let (rate, n) = rates.iter().max_by_key(|(_, n)| **n)?;
            Some(json!({"supplier":supplier, "coefficientPpm":rate, "requests":n}))
        });
    json!({"days":days, "requests":requests, "mine":mine, "lower":lower, "topLower":top,
           "same":same, "other":requests-mine-lower-same})
}

fn listed_days(c: &Connection, seller: &str, share: &str, at: i64) -> Result<usize> {
    let mut stmt = c.prepare(
        "SELECT created_ms,applied_ms,retired_ms,expires_ms,reason FROM token_market_listings
         WHERE share_id=?1 AND seller=?2 AND applied_ms IS NOT NULL AND (retired_ms IS NULL OR retired_ms>=?3)
         ORDER BY created_ms DESC,rowid DESC",
    )?;
    let mut since = at;
    let mut next_edit = None;
    for row in stmt.query_map(params![share, seller, at - 7 * DAY_MS], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })? {
        let (created, applied, retired, expires, reason) = row?;
        // Publishing the new Share can retire its predecessor just before acknowledgement.
        // Only an edit already in progress, confirmed before expiry, bridges that gap.
        if let Some(edit) = next_edit
            && (reason.as_deref() != Some("replaced")
                || retired.is_none_or(|end| end < edit)
                || expires.is_some_and(|end| end <= since))
        {
            break;
        }
        since = applied;
        next_edit = Some(created);
        if since <= at - 7 * DAY_MS {
            return Ok(7);
        }
    }
    Ok(((at - since).max(0) / DAY_MS) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_confirmed_replacements_before_expiry_keep_the_original_start() {
        let c = crate::test_support::database().unwrap();
        let edit = 4 * DAY_MS;
        c.execute(
            "INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,
                created_ms,applied_ms,retired_ms,reason,expires_ms) VALUES
             ('first','s','i','o','me','m','p','[]',0,?1,?2-1,'replaced',?2+1),
             ('draft','s','i','o','me','m','p','[]',?1+1,NULL,?1+2,'rejected',NULL),
             ('now','s','i','o','me','m','p','[]',?2-10,?2,NULL,NULL,NULL)",
            params![DAY_MS, edit],
        ).unwrap();
        let days = |at| listed_days(&c, "me", "s", at).unwrap();
        assert_eq!(days(edit + DAY_MS - 1), 3);
        assert_eq!(days(edit + 10 * DAY_MS), 7);
        c.execute(
            "UPDATE token_market_listings SET expires_ms=?1 WHERE operation='first'",
            params![edit],
        )
        .unwrap();
        assert_eq!(days(edit + DAY_MS - 1), 0);
        c.execute("UPDATE token_market_listings SET reason='withdrawn',expires_ms=NULL WHERE operation='first'", []).unwrap();
        assert_eq!(days(edit + DAY_MS), 1);
    }

    #[test]
    fn rolling_days_compare_each_model_at_its_current_price() {
        let mut book = Book::default();
        let share = ("me".into(), "another".into());
        for (model, source, rate, age) in [
            ("a", "one", 20, 0),
            ("a", "one", 20, DAY_MS),
            ("a", "one", 10, DAY_MS - 1),
            ("a", "two", 10, 10),
            ("b", "one", 20, 10),
            ("b", "one", 10, DAY_MS + 1),
        ] {
            book.observe(
                &(model.into(), source.into(), "chat".into()),
                &share,
                Some((rate, rate.into())),
                age,
            );
        }
        let market = |model: &str| &book.markets[&(model.into(), "chat".into())];
        let demand = |days| {
            summary(
                vec![
                    (market("a"), Some("three"), Some(30)),
                    (market("b"), Some("three"), Some(20)),
                ],
                "me",
                "s",
                days,
            )
        };
        assert_eq!(demand(0)["requests"], 0);
        assert_eq!(
            demand(1),
            json!({"days":1,"requests":5,"mine":0,"lower":4,"same":1,"other":0,
            "topLower":{"supplier":"one","coefficientPpm":20,"requests":2}})
        );
        assert_eq!(demand(2)["requests"], 6);
        // Orders from before a price rise did not go to a cheaper source.
        let own = summary(vec![(market("a"), Some("one"), Some(30))], "me", "s", 1);
        assert_eq!((&own["same"], &own["lower"]), (&json!(3), &json!(1)));
    }
}
