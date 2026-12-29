use super::*;
use crate::share_value_pricing::ValueTokens;
use std::collections::BTreeMap;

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
}
impl Totals {
    fn add(&mut self, buyer: &str, input: u64, output: u64, counted: Input, visible: u64) {
        self.input.add(buyer, input, counted.count);
        self.output.add(buyer, output, visible);
        if counted.off {
            self.off.add(buyer, output, visible);
        }
    }
    // Each score is relative to its own threshold. Both peer conditions must
    // hold: h > median*2.5 and h - median > 0.5 of all reported output.
    fn scores(&self, median: Option<f64>) -> (Option<f64>, Option<f64>) {
        if !self.input.enough() {
            return (None, None);
        }
        let input = self.input.reported / (self.input.counted * 1.5 + 4000. * self.input.n as f64);
        let peer = median
            .zip(self.output.fraction())
            .map(|(m, h)| h / (2.5 * m).max(m + 0.5));
        let off = self.off.enough().then(|| {
            if self.off.counted > 0. {
                self.off.hidden / (self.off.counted * 0.5)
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
    report: Option<(u64, u64)>,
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
                .and_then(|t| Some((t.raw_input().ok()?, t.output)))
        } else if let Some(input) = r.get::<_, Option<u64>>(13)? {
            Some((
                input.saturating_add(r.get(14)?).saturating_add(r.get(15)?),
                r.get(16)?,
            ))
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

fn publish(c: &Connection, k: &Key, v: &Totals, median: Option<f64>, ts: i64) -> Result<()> {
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
        ratio = if v.off.enough() && v.off.hidden > v.off.counted * 0.5 {
            v.off.ratio()
        } else {
            v.output.ratio()
        };
    }
    c.execute("INSERT INTO usage_comparisons VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
        ON CONFLICT(market,seller,source,model) DO UPDATE SET
        listed_model=?5,hidden=?6,input_high=?7,output_high=?8,input_low_ms=?9,output_low_ms=?10,ratio=?11,episode=?12,checked_ms=?13",
        params![k.market,k.seller,k.source,k.model,v.listed,v.output.fraction(),input.high,output.high,input.low_since,output.low_since,ratio,episode,ts])?;
    if new {
        let usage = if input.high {
            &v.input
        } else if v.off.enough() && v.off.hidden > v.off.counted * 0.5 {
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

pub(crate) async fn refresh(conn: &crate::database_lock::DatabaseLock, ts: i64) -> Result<()> {
    let mut groups = Groups::new();
    let mut cursor = (ts - 7 * DAY, i64::MAX);
    loop {
        let rows = page(&*conn.lock().await, cursor, ts)?;
        let last = rows.len() < BATCH;
        for row in rows {
            cursor = row.cursor;
            if let Some((input, output)) = row.report
                && row.buyer != row.key.seller
                && !row.key.model.is_empty()
            {
                let v = groups.entry(row.key).or_default();
                v.order = row.id;
                v.listed = row.listed;
                v.add(&row.buyer, input, output, row.input, row.visible);
            }
        }
        if last {
            break;
        }
        tokio::task::yield_now().await;
    }
    let peers = peers(&groups);
    for (k, v) in groups {
        let median = peers.get(&k.model).and_then(|p| p.median(&k.seller));
        let c = conn.lock().await;
        atomic(&c, |c| publish(c, &k, &v, median, ts))?;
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
    let row=c.query_row("SELECT model,hidden,input_high,output_high,ratio FROM usage_comparisons
        WHERE market=?1 AND source=?2 AND (?3 IS NULL OR listed_model=?3) AND (?4 IS NULL OR seller=?4)
        ORDER BY episode IS NOT NULL DESC,ratio DESC,hidden DESC LIMIT 1",
        params![market,source,model,seller],|r| Ok(json!({"model":r.get::<_,String>(0)?,
            "hidden":r.get::<_,Option<f64>>(1)?,"inputHigh":r.get::<_,bool>(2)?,
            "outputHigh":r.get::<_,bool>(3)?,"ratio":r.get::<_,Option<f64>>(4)?}))).optional()?;
    Ok(row)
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
}
