use super::*;
use crate::share_value_pricing::ValueTokens;
use std::collections::{BTreeMap, HashMap};

const DAY: i64 = 86_400_000;
const BATCH: usize = 256;

#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(super) struct Key {
    pub market: String,
    pub seller: String,
    pub source: String,
    pub model: String,
}

#[derive(Default)]
struct Volume {
    n: u64,
    first: Option<String>,
    multiple: bool,
    reported: f64,
    counted: f64,
    hidden: f64,
}
impl Volume {
    fn add(&mut self, buyer: &str, reported: u64, counted: u64) {
        self.n += 1;
        self.multiple |= self.first.get_or_insert_with(|| buyer.to_owned()) != buyer;
        self.reported += reported as f64;
        self.counted += counted as f64;
        self.hidden += reported.saturating_sub(counted) as f64;
    }
    fn enough(&self) -> bool {
        self.n >= 100 || (self.n >= 30 && self.multiple)
    }
    fn fraction(&self) -> Option<f64> {
        (self.reported > 0.).then(|| self.hidden / self.reported)
    }
    fn ratio(&self) -> Option<f64> {
        (self.counted > 0.).then(|| self.reported / self.counted)
    }
}

#[derive(Default)]
pub(super) struct Totals {
    pub order: String,
    listed: String,
    input: Volume,
    output: Volume,
    off: Volume,
    /// Reported input Tokens, by what each kind costs.
    fresh: f64,
    read: f64,
    write: f64,
}
/// The part of all output that may be hidden, given the peers' median.
fn hidden_limit(median: f64) -> f64 {
    (2.5 * median).max(median + 0.5)
}
/// Visible Tokens that may be hidden on top while thinking is off.
const OFF_LIMIT: f64 = 0.5;
impl Totals {
    fn add(&mut self, buyer: &str, input: u64, output: u64, counted: Input, visible: u64) {
        self.input.add(buyer, input, counted.count);
        self.output.add(buyer, output, visible);
        if counted.off {
            self.off.add(buyer, output, visible);
        }
    }
    fn paid(&mut self, tokens: &ValueTokens) {
        self.fresh += tokens.fresh_input as f64;
        self.read += tokens.cache_read as f64;
        self.write +=
            (tokens.cache_write5m + tokens.cache_write1h + tokens.cache_write_unknown) as f64;
    }
    /// The most input Tokens this traffic may report.
    fn input_limit(&self) -> f64 {
        self.input.counted * 1.5 + 4000. * self.input.n as f64
    }
    /// What the reported Tokens cost, and the part that stays within the limits
    /// `scores` decides by. Only a finding cuts anything, and always to the
    /// seller's advantage: what is allowed is the dearest input they reported.
    fn cost(&self, rates: &Rates, median: Option<f64>, input: bool, output: bool) -> (f64, f64) {
        let paid = self.fresh * rates.fresh + self.read * rates.read + self.write * rates.write;
        let allowed = if input {
            let mut kinds = [
                (rates.fresh, self.fresh),
                (rates.read, self.read),
                (rates.write, self.write),
            ];
            kinds.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut left = self.input_limit();
            kinds.iter().fold(0., |sum, (rate, tokens)| {
                let part = tokens.min(left);
                left -= part;
                sum + part * rate
            })
        } else {
            paid
        };
        let mut out = self.output.reported;
        if output {
            let seen = self.output.reported - self.output.hidden;
            if let Some(limit) = median.map(hidden_limit).filter(|limit| *limit < 1.) {
                out = out.min(seen / (1. - limit));
            }
            if self.off.enough() {
                let rest = self.output.reported - self.off.reported;
                let seen = self.off.reported - self.off.hidden;
                out = out.min(rest + seen + self.off.counted * OFF_LIMIT);
            }
        }
        (
            paid + self.output.reported * rates.output,
            allowed + out * rates.output,
        )
    }
    // Each score is relative to its own threshold. Both peer conditions must
    // hold: h > median*2.5 and h - median > 0.5 of all reported output.
    fn scores(&self, median: Option<f64>) -> (Option<f64>, Option<f64>) {
        if !self.input.enough() {
            return (None, None);
        }
        let input = self.input.reported / self.input_limit();
        let peer = median
            .zip(self.output.fraction())
            .map(|(m, h)| h / hidden_limit(m));
        let off = self.off.enough().then(|| {
            if self.off.counted > 0. {
                self.off.hidden / (self.off.counted * OFF_LIMIT)
            } else if self.off.hidden > 0. {
                f64::INFINITY
            } else {
                0.
            }
        });
        (
            Some(input),
            peer.into_iter().chain(off).max_by(f64::total_cmp),
        )
    }
}

/// USD per million Tokens at the official price.
struct Rates {
    fresh: f64,
    read: f64,
    write: f64,
    output: f64,
}
/// Without an official price: $1 per million input Tokens in the usual proportions,
/// so that a Share can add up models with and without one.
const USUAL: Rates = Rates {
    fresh: 1.,
    read: 0.1,
    write: 1.25,
    output: 5.,
};
impl Rates {
    fn official(price: &crate::model_pricing::ModelPrice) -> Option<Self> {
        let price =
            pricing::tariff_model(price, crate::model_pricing::ServiceTier::Standard).ok()?;
        let base = price.rates.get("standard/base")?;
        let usd = |raw: &Option<String>| Some(raw.as_deref()?.parse::<f64>().ok()? / 1e6);
        let fresh = usd(&base.input)?;
        Some(Self {
            fresh,
            read: usd(&base.cache_read)?,
            write: usd(&base.cache_write5m)
                .or_else(|| usd(&base.cache_write1h))
                .unwrap_or(fresh),
            output: usd(&base.output)?,
        })
    }
}

/// A finding stays finite when the Router counted nothing at all.
const MOST_BURN: f64 = 1000.;
fn burn(charged: f64, fair: f64) -> f64 {
    if charged <= 0. {
        1.
    } else {
        // Dividing by zero gives infinity, which is capped too.
        (charged / fair).clamp(1., MOST_BURN)
    }
}

#[derive(Default, Debug, PartialEq)]
struct Flag {
    high: bool,
    low_since: Option<i64>,
}
impl Flag {
    fn update(&mut self, score: Option<f64>, ts: i64) {
        if score.is_some_and(|s| s > 1.) {
            self.high = true;
        }
        if self.high && score.is_some_and(|s| s < 0.8) {
            if ts - *self.low_since.get_or_insert(ts) >= 2 * DAY {
                *self = Self::default();
            }
        } else {
            self.low_since = None;
        }
    }
}

// The unfiltered keyset page bounds the time spent holding the shared
// connection even when receipts are late or all calls failed.
struct Row {
    cursor: (i64, i64),
    key: Key,
    id: String,
    listed: String,
    buyer: String,
    input: Input,
    visible: u64,
    report: Option<ValueTokens>,
}
fn page(c: &Connection, cursor: (i64, i64), end: i64) -> Result<Vec<Row>> {
    let mut stmt=c.prepare("SELECT x.observed_ms,x.rowid,x.market,x.seller,coalesce(o.supplier,x.share_id),
        lower(coalesce(nullif(trim(receipt.actual_model),''),nullif(x.actual,''),o.model,nullif(trim(l.actual_model),''),trim(l.model),'')),
        x.request_id,coalesce(o.model,''),x.buyer,x.input_count,x.thinking_off,x.output_count,
        coalesce(t.decision_json->>'usage',o.usage_json),l.input_tokens,l.cache_read_tokens,l.cache_creation_tokens,l.output_tokens
        FROM usage_observations x INDEXED BY usage_observations_time
        LEFT JOIN token_market_orders o ON x.market='token' AND o.id=x.request_id
          AND o.status='success' AND o.buyer=x.buyer AND o.seller=x.seller
        LEFT JOIN token_market_contracts t ON t.order_id=o.id AND t.version=2
        LEFT JOIN share_request_logs receipt ON receipt.request_id=o.attempt_id
          AND receipt.share_id=x.share_id AND receipt.installation_id=x.installation AND receipt.request_model=o.model
        LEFT JOIN users b ON x.market='share' AND b.id=x.buyer
        LEFT JOIN share_request_logs l ON x.market='share' AND l.request_id=x.request_id
          AND l.share_id=x.share_id AND l.installation_id=x.installation AND lower(l.user_email)=b.email_normalized
          AND l.is_health_check=0 AND l.status_code BETWEEN 200 AND 299 AND l.request_kind='text'
          AND l.usage_estimated=0 AND l.usage_state='observed'
        WHERE (x.observed_ms,x.rowid)>(?1,?2) AND x.observed_ms<=?3
        ORDER BY x.observed_ms,x.rowid LIMIT ?4")?;
    let rows = stmt.query_map(params![cursor.0, cursor.1, end, BATCH as i64], |r| {
        let report = if let Some(raw) = r.get::<_, Option<String>>(12)? {
            serde_json::from_str::<ValueTokens>(&raw)
                .ok()
                .filter(|t| t.raw_input().is_ok())
        } else if let Some(fresh_input) = r.get::<_, Option<u64>>(13)? {
            Some(ValueTokens {
                fresh_input,
                cache_read: r.get(14)?,
                cache_write_unknown: r.get(15)?,
                output: r.get(16)?,
                ..Default::default()
            })
        } else {
            None
        };
        Ok(Row {
            cursor: (r.get(0)?, r.get(1)?),
            key: Key {
                market: r.get(2)?,
                seller: r.get(3)?,
                source: r.get(4)?,
                model: r.get(5)?,
            },
            id: r.get(6)?,
            listed: r.get(7)?,
            buyer: r.get(8)?,
            input: Input {
                count: r.get(9)?,
                off: r.get(10)?,
                pdf: false,
            },
            visible: r.get(11)?,
            report,
        })
    })?;
    Ok(rows.collect::<crate::db::Result<_>>()?)
}

type Groups = BTreeMap<Key, Totals>;
// Combine a seller's Shares and suppliers first. A second route is not an
// independent peer. Sorted ranks allow exclusion without a copy per group.
#[derive(Default)]
struct Peers {
    sorted: Vec<(f64, String)>,
    ranks: BTreeMap<String, usize>,
}
impl Peers {
    fn median(&self, seller: &str) -> Option<f64> {
        let rank = self.ranks.get(seller);
        let n = self.sorted.len() - usize::from(rank.is_some());
        let at = |i: usize| self.sorted[i + usize::from(rank.is_some_and(|&pos| pos <= i))].0;
        (n >= 2).then(|| (at((n - 1) / 2) + at(n / 2)) / 2.)
    }
}
fn peers(groups: &Groups) -> BTreeMap<String, Peers> {
    let mut totals = BTreeMap::new();
    for (k, v) in groups {
        let pair = totals.entry((&k.model, &k.seller)).or_insert((0., 0., 0));
        pair.0 += v.output.hidden;
        pair.1 += v.output.reported;
        pair.2 += v.output.n;
    }
    let mut out = BTreeMap::<String, Peers>::new();
    for ((model, seller), (h, n, calls)) in totals {
        // A handful of calls says nothing about how a model behaves.
        if n > 0. && calls >= 30 {
            out.entry(model.clone())
                .or_default()
                .sorted
                .push((h / n, seller.clone()));
        }
    }
    for v in out.values_mut() {
        v.sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.ranks = v
            .sorted
            .iter()
            .enumerate()
            .map(|(i, (_, seller))| (seller.clone(), i))
            .collect();
    }
    out
}

fn publish(
    c: &Connection,
    k: &Key,
    v: &Totals,
    median: Option<f64>,
    rates: &Rates,
    ts: i64,
) -> Result<()> {
    let (mut input, mut output, mut ratio, mut episode) = c
        .query_row(
            "SELECT input_high,input_low_ms,output_high,output_low_ms,ratio,episode
        FROM usage_comparisons WHERE market=?1 AND seller=?2 AND source=?3 AND model=?4",
            params![k.market, k.seller, k.source, k.model],
            |r| {
                Ok((
                    Flag {
                        high: r.get(0)?,
                        low_since: r.get(1)?,
                    },
                    Flag {
                        high: r.get(2)?,
                        low_since: r.get(3)?,
                    },
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?
        .unwrap_or_default();
    let (i, o) = v.scores(median);
    input.update(i, ts);
    output.update(o, ts);
    let high = input.high || output.high;
    let new = high && episode.is_none();
    if new {
        episode = Some(Uuid::new_v4().to_string());
    }
    if !high {
        if let Some(id) = episode.take() {
            super::notices::resolve(c, k, &id, ts)?;
        }
        ratio = None;
    } else if i.is_some_and(|n| n > 1.) {
        ratio = v.input.ratio();
    } else if o.is_some_and(|n| n > 1.) {
        ratio = if v.off.enough() && v.off.hidden > v.off.counted * OFF_LIMIT {
            v.off.ratio()
        } else {
            v.output.ratio()
        };
    }
    let (charged, fair) = v.cost(rates, median, input.high, output.high);
    let burn = episode.is_some().then(|| burn(charged, fair));
    c.execute("INSERT INTO usage_comparisons(market,seller,source,model,listed_model,hidden,input_high,output_high,
            input_low_ms,output_low_ms,ratio,episode,checked_ms,burn,charged,fair)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
        ON CONFLICT(market,seller,source,model) DO UPDATE SET
        listed_model=?5,hidden=?6,input_high=?7,output_high=?8,input_low_ms=?9,output_low_ms=?10,ratio=?11,episode=?12,checked_ms=?13,
        burn=?14,charged=?15,fair=?16",
        params![k.market,k.seller,k.source,k.model,v.listed,v.output.fraction(),input.high,output.high,input.low_since,output.low_since,ratio,episode,ts,burn,charged,fair])?;
    if new {
        let usage = if input.high {
            &v.input
        } else if v.off.enough() && v.off.hidden > v.off.counted * OFF_LIMIT {
            &v.off
        } else {
            &v.output
        };
        let facts = json!({"model":k.model,"input":input.high,"output":output.high,
            "reported":usage.reported as u64,"counted":usage.counted as u64,"ratio":ratio});
        super::notices::notify(c, k, &v.order, episode.as_deref().unwrap(), facts, ts)?;
    }
    Ok(())
}

pub(crate) async fn refresh(
    conn: &crate::database_lock::DatabaseLock,
    catalog: &crate::model_price_catalog::PricingCatalog,
    ts: i64,
) -> Result<()> {
    let mut groups = Groups::new();
    let mut cursor = (ts - 7 * DAY, i64::MAX);
    loop {
        let rows = page(&*conn.lock().await, cursor, ts)?;
        let last = rows.len() < BATCH;
        for row in rows {
            cursor = row.cursor;
            if let Some(tokens) = row.report
                && let Ok(input) = tokens.raw_input()
                && row.buyer != row.key.seller
                && !row.key.model.is_empty()
            {
                let v = groups.entry(row.key).or_default();
                v.order = row.id;
                v.listed = row.listed;
                v.add(&row.buyer, input, tokens.output, row.input, row.visible);
                v.paid(&tokens);
            }
        }
        if last {
            break;
        }
        tokio::task::yield_now().await;
    }
    let peers = peers(&groups);
    let keys: HashMap<_, _> = supply::products(&*conn.lock().await)?
        .into_iter()
        .map(|p| (p.model, p.price_key))
        .collect();
    for (k, v) in groups {
        let price = if k.market == "token" {
            let key = keys.get(&v.listed).map_or("", String::as_str);
            pricing::product_price(catalog, &k.source, &v.listed, key, ts)
        } else {
            catalog.lookup(&k.model, ts / 1000).map(|(_, price)| price)
        };
        let rates = price.and_then(Rates::official).unwrap_or(USUAL);
        let median = peers.get(&k.model).and_then(|p| p.median(&k.seller));
        let c = conn.lock().await;
        atomic(&c, |c| publish(c, &k, &v, median, &rates, ts))?;
    }
    // No call in seven days leaves nothing to compare, so a flag ends too.
    let c = conn.lock().await;
    atomic(&c, |c| {
        let ended = c
            .prepare(
                "SELECT market,seller,source,model,episode FROM usage_comparisons
                WHERE checked_ms<?1 AND episode IS NOT NULL",
            )?
            .query_map(params![ts], |r| {
                Ok((
                    Key {
                        market: r.get(0)?,
                        seller: r.get(1)?,
                        source: r.get(2)?,
                        model: r.get(3)?,
                    },
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<crate::db::Result<Vec<_>>>()?;
        for (k, episode) in ended {
            super::notices::resolve(c, &k, &episode, ts)?;
        }
        c.execute(
            "DELETE FROM usage_comparisons WHERE checked_ms<?1",
            params![ts],
        )?;
        Ok(())
    })
}

pub(crate) fn public(
    c: &Connection,
    market: &str,
    source: &str,
    model: Option<&str>,
    seller: Option<&str>,
) -> Result<Option<Value>> {
    Ok(c.batch_row(crate::db::By::Comparison,
        "SELECT u.model,u.hidden,u.input_high,u.output_high,u.ratio,u.burn,k.value
         FROM json_each(?1) k JOIN usage_comparisons u ON u.market=?2 AND u.source=k.value->>0
         WHERE (k.value->>1 IS NULL OR u.listed_model=k.value->>1)
           AND (k.value->>2 IS NULL OR u.seller=k.value->>2)
         ORDER BY u.episode IS NOT NULL DESC,u.burn DESC,u.ratio DESC,u.hidden DESC",
        params![json!([source,model,seller]).to_string(),market], |r| Ok(json!({"model":r.get::<_,String>(0)?,
            "hidden":r.get::<_,Option<f64>>(1)?,"inputHigh":r.get::<_,bool>(2)?,
            "outputHigh":r.get::<_,bool>(3)?,"ratio":r.get::<_,Option<f64>>(4)?,"burn":r.get::<_,Option<f64>>(5)?}))).optional()?)
}

/// How much faster than by the Router's own count an offer uses up quota or
/// balance, per mille, for the offers with a finding. Orders and
/// labels use it, nothing is charged by it. Read once for a whole list.
#[derive(Default)]
pub(crate) struct Burns(HashMap<(String, String, String), i64>);

/// Below 1.05 times there is nothing worth showing.
const LEAST_BURN: i64 = 1050;

impl Burns {
    pub(crate) fn read(c: &Connection, market: &str) -> Result<Self> {
        // A Share is bought as a whole. One finding prices in all its models.
        let rows = c
            .prepare(
                "SELECT u.seller,u.source,u.listed_model,sum(u.charged),sum(u.fair)
                FROM (SELECT DISTINCT seller,source,listed_model FROM usage_comparisons
                      WHERE market=?1 AND episode IS NOT NULL AND burn IS NOT NULL) f
                JOIN usage_comparisons u ON u.market=?1 AND u.source=f.source
                  AND u.listed_model=f.listed_model AND u.seller=f.seller
                GROUP BY 1,2,3",
            )?
            .query_map(params![market], |r| {
                Ok((
                    (r.get(0)?, r.get(1)?, r.get(2)?),
                    burn(r.get(3)?, r.get(4)?),
                ))
            })?
            .collect::<crate::db::Result<Vec<_>>>()?;
        Ok(Self(
            rows.into_iter()
                .map(|(key, burn)| (key, (burn * 1000.).round() as i64))
                .filter(|(_, milli)| *milli >= LEAST_BURN)
                .collect(),
        ))
    }
    /// `model` is the one an order names, and empty for a Share.
    pub(crate) fn get(&self, seller: &str, source: &str, model: &str) -> Option<i64> {
        if self.0.is_empty() {
            return None;
        }
        let key = (seller.to_owned(), source.to_owned(), model.to_owned());
        self.0.get(&key).copied()
    }
}

/// A list price with what the finding adds to it.
pub(crate) fn real(price: i64, burn: Option<i64>) -> i64 {
    burn.map_or(price, |b| (i128::from(price) * i128::from(b) / 1000) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: u64, second: bool, reported: u64, visible: u64, off: bool) -> Totals {
        let mut v = Totals::default();
        for i in 0..n {
            v.add(
                if second && i == 0 { "other" } else { "one" },
                reported,
                1000,
                Input {
                    count: 10_000,
                    off,
                    pdf: false,
                },
                visible,
            );
        }
        v
    }

    #[test]
    fn minimum_buyers_volume_and_strict_input_boundary() {
        for (n, two, eligible) in [
            (29, true, false),
            (30, false, false),
            (30, true, true),
            (99, false, false),
            (100, false, true),
        ] {
            let (score, _) = sample(n, two, 30_000, 900, false).scores(None);
            assert_eq!(score.is_some_and(|i| i > 1.), eligible);
        }
        assert_eq!(
            sample(30, true, 19_000, 900, false).scores(None).0,
            Some(1.)
        );
        assert!(sample(30, true, 19_001, 900, false).scores(None).0.unwrap() > 1.);
    }

    #[test]
    fn ordinary_cached_tool_image_and_reasoning_traffic_is_not_high() {
        let mut v = Totals::default();
        for i in 0..200 {
            let doc = json!({"input":"a".repeat(if i%2==0 {200_000} else {400}),
                "tools":[{"name":"lookup","parameters":{"type":"object"}}],
                "image_url":"data:image/png;base64,AAAA"});
            let counted = Input::new(&doc);
            let usage = ValueTokens {
                fresh_input: counted.count / 2,
                cache_read: counted.count / 4,
                cache_write5m: counted.count / 8,
                cache_write1h: counted.count / 8,
                output: 1000,
                ..Default::default()
            };
            v.add(
                "one",
                usage.raw_input().unwrap(),
                usage.output,
                counted,
                500,
            );
        }
        let (i, o) = v.scores(Some(0.45));
        assert!(i.unwrap() < 1. && o.unwrap() < 1.);
    }

    #[test]
    fn peer_median_excludes_self_and_combines_routes_for_each_seller() {
        let mut groups = Groups::new();
        let add = |groups: &mut Groups, seller: &str, source: &str, visible| {
            groups.insert(
                Key {
                    seller: seller.into(),
                    model: "m".into(),
                    source: source.into(),
                    market: "share".into(),
                },
                sample(30, true, 10000, visible, false),
            );
        };
        add(&mut groups, "a", "x", 100);
        add(&mut groups, "b", "y", 1000);
        add(&mut groups, "b", "z", 800);
        let v = sample(30, true, 10_000, 100, false);
        assert_eq!(v.output.fraction(), Some(0.9));
        assert_eq!(v.scores(peers(&groups)["m"].median("a")).1, None);
        let few = Key {
            seller: "new".into(),
            model: "m".into(),
            source: "n".into(),
            market: "share".into(),
        };
        groups.insert(few, sample(29, true, 10_000, 10_000, false));
        assert_eq!(peers(&groups)["m"].median("a"), None);
        add(&mut groups, "c", "x", 700);
        let median = peers(&groups)["m"].median("a");
        assert_eq!(median, Some(0.2));
        assert!(v.scores(median).1.unwrap() > 1.);
        assert_eq!(
            sample(30, true, 10_000, 300, false).scores(median).1,
            Some(1.)
        );
        assert_eq!(
            sample(30, true, 10_000, 0, false).scores(Some(0.4)).1,
            Some(1.)
        );
        assert!(sample(30, true, 10_000, 600, true).scores(None).1.unwrap() > 1.);
        assert!(sample(30, true, 10_000, 700, true).scores(None).1.unwrap() < 1.);
    }

    #[test]
    fn recovery_requires_two_uninterrupted_days_below_eighty_percent() {
        let mut f = Flag::default();
        f.update(Some(1.), 0);
        assert!(!f.high);
        f.update(Some(1.01), 1);
        f.update(Some(0.7), 2);
        f.update(Some(0.8), DAY);
        assert!(f.high && f.low_since.is_none());
        f.update(Some(0.79), 2 * DAY);
        f.update(Some(0.79), 4 * DAY - 1);
        assert!(f.high);
        f.update(Some(0.79), 4 * DAY);
        assert_eq!(f, Flag::default());
    }

    /// 30 requests of two buyers that count `counted` Tokens each.
    fn traffic(counted: u64, tokens: ValueTokens, visible: u64, off: bool) -> Totals {
        let mut v = Totals::default();
        for i in 0..30 {
            let input = Input {
                count: counted,
                off,
                pdf: false,
            };
            let who = if i == 0 { "other" } else { "one" };
            v.add(
                who,
                tokens.raw_input().unwrap(),
                tokens.output,
                input,
                visible,
            );
            v.paid(&tokens);
        }
        v
    }
    /// The factor a first finding would get, or nothing without a finding.
    fn found(v: &Totals, median: Option<f64>) -> Option<f64> {
        let (i, o) = v.scores(median);
        let high = |score: Option<f64>| score.is_some_and(|s| s > 1.);
        let (charged, fair) = v.cost(&USUAL, median, high(i), high(o));
        (high(i) || high(o)).then(|| burn(charged, fair))
    }

    #[test]
    fn honest_traffic_has_no_factor_at_all() {
        let usage = |fresh_input, cache_read, cache_write5m, output| ValueTokens {
            fresh_input,
            cache_read,
            cache_write5m,
            output,
            ..Default::default()
        };
        for (what, counted, tokens, visible) in [
            ("long context", 200_000, usage(260_000, 0, 0, 900), 850),
            ("cache", 100_000, usage(2_000, 110_000, 10_000, 900), 850),
            ("tools and images", 1_500, usage(4_800, 0, 0, 300), 290),
            (
                "a system prompt of its own",
                500,
                usage(4_500, 0, 0, 200),
                190,
            ),
            ("reasoning", 1_000, usage(1_100, 0, 0, 5_000), 2_000),
        ] {
            let v = traffic(counted, tokens, visible, false);
            assert_eq!(found(&v, Some(0.45)), None, "{what}");
            let (charged, fair) = v.cost(&USUAL, Some(0.45), false, false);
            assert_eq!(charged, fair, "{what}");
        }
    }

    #[test]
    fn extra_input_counts_by_what_it_costs() {
        let usage = |fresh_input, cache_read| ValueTokens {
            fresh_input,
            cache_read,
            output: 500,
            ..Default::default()
        };
        // 300k reported for 100k counted, of which 154k may be reported.
        let fresh = found(&traffic(100_000, usage(300_000, 0), 490, false), None).unwrap();
        assert!((1.9..2.).contains(&fresh), "{fresh}");
        // The same Tokens cost far less when they come from the cache.
        let cached = traffic(100_000, usage(150_000, 150_000), 490, false);
        assert_eq!(cached.input.ratio(), Some(3.));
        let cached = found(&cached, None).unwrap();
        assert!((1. ..1.1).contains(&cached), "{cached}");
        let most = found(&traffic(100_000, usage(50_000, 250_000), 490, false), None).unwrap();
        assert!((1.2..1.3).contains(&most), "{most}");
        // Cheap or not, five times the cache reads are paid for: an allowance at
        // the full input price would hide them all.
        let read = found(&traffic(100_000, usage(10_000, 490_000), 490, false), None).unwrap();
        assert!((2.2..2.4).contains(&read), "{read}");
        // A few cheap Tokens beside a long answer change nothing.
        let mut long = usage(3_000, 6_000);
        long.output = 20_000;
        let long = found(&traffic(100, long, 20_000, false), None).unwrap();
        assert!((1. ..1.01).contains(&long), "{long}");
    }

    #[test]
    fn a_model_without_a_price_is_on_the_scale_of_one_that_has_it() {
        use crate::model_pricing::{ContextTier, ModelPrice, RateSet, ServiceTier};
        let price = ModelPrice {
            price_key: "k".into(),
            display_name: "K".into(),
            long_context_threshold: None,
            long_context_inclusive: false,
            supports_cache_breakdown: true,
            rates: [(
                (ServiceTier::Standard, ContextTier::Base),
                RateSet {
                    input_micros_per_1m: 2_000_000,
                    output_micros_per_1m: 10_000_000,
                    cache_read_micros_per_1m: 200_000,
                    cache_write_5m_micros_per_1m: 2_500_000,
                    cache_write_1h_micros_per_1m: None,
                },
            )]
            .into(),
        };
        let usage = ValueTokens {
            fresh_input: 300_000,
            output: 500,
            ..Default::default()
        };
        let v = traffic(100_000, usage, 490, false);
        let official = Rates::official(&price).unwrap();
        let (known, _) = v.cost(&official, None, true, false);
        let (usual, _) = v.cost(&USUAL, None, true, false);
        assert!((1.9..2.1).contains(&(known / usual)), "{known} {usual}");
    }

    #[test]
    fn extra_output_is_cut_at_the_limit_of_the_finding() {
        let usage = ValueTokens {
            output: 1_000,
            ..Default::default()
        };
        // Peers hide 20%, so up to 70% may be hidden: 100 seen allow 333.
        let peers = found(&traffic(0, usage.clone(), 100, false), Some(0.2)).unwrap();
        assert!((peers - 3.).abs() < 1e-9, "{peers}");
        // With thinking off half of what is seen may come on top.
        let off = found(&traffic(0, usage.clone(), 400, true), None).unwrap();
        assert!((off - 1000. / 600.).abs() < 1e-9, "{off}");
        // Nothing seen at all still gives a number.
        for (off, median) in [(true, None), (false, Some(0.2))] {
            let v = traffic(0, usage.clone(), 0, off);
            assert_eq!(found(&v, median), Some(MOST_BURN));
        }
        assert_eq!(burn(0., 0.), 1.);
    }

    #[test]
    fn one_finding_prices_in_every_model_of_a_share_until_it_ends() {
        let c = crate::test_support::database().unwrap();
        let read = || Burns::read(&c, "share").unwrap();
        let row =
            |model: &str, burn| super::super::test_finding(&c, "share", "s", "x", model, burn);
        row("bad", Some(4.));
        assert_eq!(read().get("s", "x", ""), Some(4000));
        // Three times as much traffic on a model without a finding.
        row("good", None);
        c.execute(
            "UPDATE usage_comparisons SET charged=3,fair=3 WHERE model='good'",
            [],
        )
        .unwrap();
        assert_eq!(read().get("s", "x", ""), Some(1750));
        for (seller, source, model) in [("other", "x", ""), ("s", "y", ""), ("s", "x", "bad")] {
            assert_eq!(read().get(seller, source, model), None);
        }
        assert_eq!(Burns::read(&c, "token").unwrap().get("s", "x", ""), None);
        // Under 5% in all is not worth a word.
        c.execute(
            "UPDATE usage_comparisons SET charged=100,fair=100 WHERE model='good'",
            [],
        )
        .unwrap();
        assert_eq!(read().get("s", "x", ""), None);
        row("bad", None);
        assert_eq!(read().get("s", "x", ""), None);
        assert_eq!((real(220, None), real(220, Some(2400))), (220, 528));
    }
}
