//! Discounts come from settings snapshots, list prices from Router observations.
//! One cursor and one seller notification cover both kinds of change.
use super::*;
use crate::{market_commission, market_notifications, models::ShareDescriptor as Share};
use std::collections::{BTreeMap, BTreeSet};
use supply::Product;

const WEEK: i64 = 7 * 86_400_000;
const DELAY: i64 = 10 * 60_000;
const KIND: &str = "token_offer_changed";
type Key = (String, String); // supplier, model
type Book = BTreeMap<Key, Quote>;

struct Quote {
    ppm: i64,
    apis: BTreeSet<Api>,
}

fn book(products: &[Product]) -> Book {
    let mut prices = Book::new();
    for p in products.iter().filter(|p| p.enabled) {
        for id in p.sources.keys() {
            if let Some(ppm) = p.coefficient(id) {
                prices.insert(
                    (id.clone(), p.model.clone()),
                    Quote {
                        ppm,
                        apis: p.effective.get(id).cloned().unwrap_or_default(),
                    },
                );
            }
        }
    }
    prices
}

// Ignore unrelated fields (in particular verification decisions).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    suppliers: BTreeMap<String, i64>,
    products: Vec<Product>,
    api_rules: routes::Rules,
}

fn snapshot(raw: &str) -> Option<Book> {
    let mut saved: Saved = serde_json::from_str(raw).ok()?;
    for p in &mut saved.products {
        p.configure(&saved.api_rules);
        p.rates = saved.suppliers.clone();
    }
    Some(book(&saved.products))
}

struct Edit {
    before: Quote,
    at: i64,
    fee: i64,
}

#[derive(Default)]
pub(super) struct History {
    live: Book,
    edits: BTreeMap<Key, Vec<Edit>>,
    official: official_prices::Changes,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    supplier: String,
    model: String,
    from_ppm: i64,
    to_ppm: Option<i64>,
    at_ms: i64,
    fee_bps: i64,
}

struct Impact {
    seller: String,
    share: String,
    label: String,
    changes: Vec<Change>,
    official: official_prices::Changes,
    still_selling: bool,
}

impl History {
    fn push(&mut self, c: &Connection, next: Book, at: i64) -> Result<()> {
        let mut fee = None;
        for (key, before) in std::mem::replace(&mut self.live, next) {
            if before.apis.is_empty() || self.live.get(&key).is_some_and(|v| v.ppm == before.ppm) {
                continue;
            }
            let fee = match fee {
                Some(v) => v,
                None => {
                    let v = market_commission::terms_at_tx(c, &time(at)?)?.rate_bps;
                    fee = Some(v);
                    v
                }
            };
            self.edits
                .entry(key)
                .or_default()
                .push(Edit { before, at, fee });
        }
        Ok(())
    }

    // Descend only to the cursor or the single predecessor of the seven-day
    // window. The predecessor can be months old, and is essential for a diff.
    fn read(c: &Connection, cursor: i64, since: i64) -> Result<(i64, Self)> {
        let mut q = c.prepare(
            "SELECT seq,created_ms,details_json FROM token_market_audit
            INDEXED BY token_market_audit_subject WHERE subject='market' AND action='settings'
            AND seq>=?1 ORDER BY seq DESC",
        )?;
        let mut frames = Vec::new();
        let mut last = cursor;
        for row in q.query_map(params![cursor], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (seq, at, raw) = row?;
            last = last.max(seq);
            // Never bridge a missing or unreadable snapshot with a guessed price.
            let Some(prices) = snapshot(&raw) else { break };
            frames.push((at, prices));
            if at <= since {
                break;
            }
        }
        let mut history = History::default();
        for (at, prices) in frames.into_iter().rev() {
            history.push(c, prices, at)?;
        }
        Ok((last, history))
    }

    pub(super) fn recent(c: &Connection, ts: i64) -> Result<Self> {
        let mut history = Self::read(c, 0, ts - WEEK)?.1;
        let products = supply::products(c)?;
        history.official = official_prices::read(c, &products, ts, None)?.1;
        if !history.official.is_empty() {
            history.live = book(&products);
        }
        Ok(history)
    }

    fn select(
        &self,
        applied: i64,
        net: bool,
        covers: impl Fn(&Key, &Quote) -> bool,
    ) -> Vec<Change> {
        self.edits
            .iter()
            .filter_map(|(key, edits)| {
                let latest = edits.last()?;
                let old = if net {
                    edits.iter().find(|v| v.at > applied)?
                } else {
                    latest
                };
                if old.at <= applied || !covers(key, &old.before) || !covers(key, &latest.before) {
                    return None;
                }
                let current = self.live.get(key);
                if current.is_some_and(|v| {
                    !covers(key, v) || v.ppm == old.before.ppm || (net && v.ppm > old.before.ppm)
                }) {
                    return None;
                }
                Some(Change {
                    supplier: key.0.clone(),
                    model: key.1.clone(),
                    from_ppm: old.before.ppm,
                    to_ppm: current.map(|v| v.ppm),
                    at_ms: latest.at,
                    fee_bps: latest.fee,
                })
            })
            .collect()
    }

    fn impact(
        &self,
        c: &Connection,
        market: &str,
        (install, s): &(String, Share),
        source: &admission::Source,
        ts: i64,
        net: bool,
    ) -> Result<Option<Impact>> {
        let listing = &source.listing;
        let Some(applied) = listing.applied.filter(|_| listing.current) else {
            return Ok(None);
        };
        if (self.edits.is_empty() && self.official.is_empty())
            || admission::issue(s, market, ts).is_some()
            || authority::state(
                c,
                install,
                &s.share_id,
                s.owner_email.as_deref().unwrap_or_default(),
                market,
            )?
            .is_some()
        {
            return Ok(None);
        }
        let covers_api = |(supplier, model): &Key, api: Api| {
            listing.covers(s, api, supplier, model)
                && source.route(s, api, model, ts) == Some(supplier.as_str())
                && api.enabled(s)
                && api
                    .provider(s)
                    .is_some_and(|v| v.enabled && supply::allowed(model, v))
        };
        let covers = |key: &Key, quote: &Quote| quote.apis.iter().any(|&api| covers_api(key, api));
        let changes = self.select(applied, net, covers);
        let mut official = official_prices::Changes::new();
        if !self.official.is_empty()
            && (!net
                || schedule::read(c, install, s, market, ts)?
                    .reason(ts)
                    .is_none())
        {
            for (k, q) in &self.live {
                if let Some(v) = q
                    .apis
                    .iter()
                    .filter(|&&api| covers_api(k, api))
                    .find_map(|&api| {
                        let key = api
                            .provider(s)
                            .and_then(|p| crate::supplier_prices::provider_key(p, api.source(s)))
                            .filter(|id| id.split_once('@').is_some_and(|(base, _)| base == k.0));
                        official_prices::for_source(
                            &self.official,
                            &k.1,
                            key.as_deref().unwrap_or(&k.0),
                        )
                    })
                    && v.at_ms > applied
                    && (!net || v.lower)
                {
                    official.insert(k.1.clone(), v.clone());
                }
            }
        }
        if changes.is_empty() && official.is_empty() {
            return Ok(None);
        }
        let still_selling = self.live.iter().any(|(k, q)| covers(k, q));
        Ok(Some(Impact {
            seller: listing.seller.clone(),
            share: s.share_id.clone(),
            label: listing_notices::share_label(&s.share_name, &s.subdomain),
            changes,
            official,
            still_selling,
        }))
    }

    pub(super) fn annotate(
        &self,
        c: &Connection,
        market: &str,
        item: &(String, Share),
        source: &admission::Source,
        seller: &str,
        ts: i64,
        summary: &mut Value,
    ) -> Result<()> {
        if source.listing.seller == seller
            && let Some(v) = self.impact(c, market, item, source, ts, false)?
        {
            if !v.changes.is_empty() {
                summary["offerChanges"] = json!(v.changes);
            }
            if !v.official.is_empty() {
                summary["officialChanges"] = json!(v.official);
            }
        }
        Ok(())
    }

    fn affected(
        &self,
        c: &Connection,
        market: &str,
        items: &[(String, Share)],
        ts: i64,
    ) -> Result<Vec<Impact>> {
        let mut impacts = Vec::new();
        if self.edits.is_empty() && self.official.is_empty() {
            return Ok(impacts);
        }
        for item @ (install, s) in items {
            if admission::grant(s, market).is_none() {
                continue;
            }
            let source = admission::Source::load(c, install, s, market)?;
            if let Some(v) = self.impact(c, market, item, &source, ts, true)? {
                impacts.push(v);
            }
        }
        Ok(impacts)
    }
}

fn summary(impacts: &[Impact]) -> Value {
    let count = |stopped: bool| {
        let mut sellers = BTreeSet::new();
        let mut shares = BTreeSet::new();
        let mut rates = BTreeSet::new();
        for i in impacts {
            for v in &i.changes {
                if v.to_ppm.is_none() == stopped {
                    sellers.insert(&i.seller);
                    shares.insert(&i.share);
                    rates.insert((v.from_ppm, v.to_ppm, v.fee_bps));
                }
            }
        }
        let mut value = json!({"sellers":sellers.len(),"shares":shares.len()});
        if !stopped
            && rates.len() == 1
            && let Some((from, to, fee)) = rates.first()
        {
            value["fromPpm"] = json!(from);
            value["toPpm"] = json!(to);
            value["feeBps"] = json!(fee);
        }
        value
    };
    json!({"lower":count(false),"stopped":count(true)})
}

pub(super) fn preview(
    c: &Connection,
    market: &str,
    items: &[(String, Share)],
    old: &[Product],
    next: &[Product],
    ts: i64,
) -> Result<Value> {
    let mut history = History {
        live: book(old),
        ..Default::default()
    };
    history.push(c, book(next), ts)?;
    Ok(summary(&history.affected(c, market, items, ts)?))
}

fn payload(impacts: &[Impact]) -> Value {
    let mut groups = BTreeMap::new();
    let mut official = BTreeMap::new();
    for i in impacts {
        for (model, price) in &i.official {
            let (_, shares) = official
                .entry(model)
                .or_insert_with(|| (price, BTreeSet::new()));
            shares.insert(&i.label);
        }
        for v in &i.changes {
            // Same source and net transition, even across different Shares.
            // Keep individual model names for a partial stop.
            let key = (
                &v.supplier,
                v.from_ppm,
                v.to_ppm,
                v.at_ms,
                v.fee_bps,
                v.to_ppm.is_none().then_some(&v.model),
            );
            let (_, models, shares) = groups
                .entry(key)
                .or_insert_with(|| (v, BTreeSet::new(), BTreeSet::new()));
            models.insert(&v.model);
            shares.insert(&i.label);
        }
    }
    let more = groups.len().saturating_sub(5);
    let items: Vec<_> = groups
        .into_values()
        .take(5)
        .map(|(v, models, shares)| {
            let mut item = json!(v);
            if models.iter().any(|m| official.contains_key(m)) {
                item["officialChanged"] = json!(true);
            }
            item["modelCount"] = json!(models.len());
            item["shares"] = json!(shares);
            item
        })
        .collect();
    let prices = official.into_iter().map(|(model, (price, shares))| {
        let discount_changed = impacts.iter().flat_map(|i| &i.changes)
            .any(|v| &v.model == model && v.to_ppm.is_some());
        json!({"model":model,"official":price,"shares":shares,"discountChanged":discount_changed})
    }).collect::<Vec<_>>();
    json!({"items":items,"more":more,"prices":prices})
}

fn enqueue(c: &Connection, impacts: Vec<Impact>, seq: i64, ts: i64) -> Result<()> {
    let mut sellers = BTreeMap::<_, Vec<_>>::new();
    // The listing monitor handles losing the last selected offer.
    for i in impacts.into_iter().filter(|i| i.still_selling) {
        sellers.entry(i.seller.clone()).or_default().push(i);
    }
    for (seller, items) in sellers {
        market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            &seller,
            KIND,
            "token_offer",
            &seq.to_string(),
            &format!("token-offer:{seller}:{seq}"),
            payload(&items),
            &time(ts)?,
        )?;
    }
    Ok(())
}

// Keep both sequences on the pre-change records until the batch settles.
// The worker only installs the returned wake-up time after the transaction commits.
pub(super) fn scan_tx(
    c: &Connection,
    market: &str,
    booted: i64,
    ts: i64,
    catalog: &crate::model_price_catalog::PricingCatalog,
    previous: Option<&official_prices::Watch>,
    shares: impl FnOnce() -> Result<Vec<(String, Share)>>,
) -> Result<official_prices::Watch> {
    let (revision, enabled) = c.query_row(
        "SELECT revision,enabled FROM token_market_settings WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get::<_, bool>(1)?)),
    )?;
    if let Some(watch) = previous.filter(|w| w.current(catalog, revision, ts)) {
        return Ok(watch.clone());
    }
    let products = supply::products(c)?;
    let mut watch = official_prices::record(c, &products, catalog, revision, ts)?;
    let mark = |seq, price| {
        audit(
            c,
            "router",
            "offer_notice_cursor",
            "offer-changes",
            json!({"through":seq,"official":price}),
            ts,
        )
    };
    let prior:Option<(i64,i64)> = c.query_row("SELECT json_extract(details_json,'$.through'),coalesce(json_extract(details_json,'$.official'),0)
        FROM token_market_audit INDEXED BY token_market_audit_subject WHERE subject='offer-changes' AND action='offer_notice_cursor'
        ORDER BY seq DESC LIMIT 1",[],|r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    let (cursor, official) = match prior {
        Some(pair) => pair,
        None => {
            let seq = c.query_row("SELECT seq FROM token_market_audit INDEXED BY token_market_audit_subject
                WHERE subject='market' AND action='settings' AND created_ms<?1 ORDER BY seq DESC LIMIT 1",
                params![booted], |r|r.get::<_,i64>(0)).optional()?.unwrap_or(0);
            (seq, 0)
        }
    };
    let (price_seq, mut prices) = official_prices::read(c, &products, ts, Some(official))?;
    let (seq, mut history) = History::read(c, cursor, 0)?;
    if seq == cursor && price_seq == official {
        if prior.is_none() {
            mark(cursor, official)?;
        }
        return Ok(watch);
    }
    let latest = history
        .edits
        .values()
        .filter_map(|edits| edits.last().map(|v| v.at))
        .chain(prices.values().map(|v| v.at_ms))
        .max();
    if let Some(due) = latest.map(|at| at + DELAY).filter(|&due| due > ts) {
        if prior.is_none() {
            mark(cursor, official)?;
        }
        watch.wake = watch.wake.min(due);
        return Ok(watch);
    }
    if !prices.is_empty() {
        prices.retain(|_, v| products.iter().any(|p| p.enabled && p.model == v.model));
        price_notices::official_tx(c, &prices, price_seq, ts)?;
        if enabled {
            prices.retain(|_, v| v.lower);
            history.official = prices;
            if history.live.is_empty() {
                history.live = book(&products);
            }
        }
    }
    if !history.edits.is_empty() || !history.official.is_empty() {
        enqueue(
            c,
            history.affected(c, market, &shares()?, ts)?,
            seq.max(price_seq),
            ts,
        )?;
    }
    mark(seq, price_seq)?;
    Ok(watch)
}

fn supplier_name(id: &str, zh: bool) -> &str {
    if id == admission::VERIFIED {
        return if zh {
            "自定义来源"
        } else {
            "Custom source"
        };
    }
    static NAMES: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../frontend/lib/generated/token-market-suppliers.json"
        ))
        .unwrap()
    });
    let entry = &NAMES[id];
    entry[if zh { "zh" } else { "en" }]
        .as_str()
        .or_else(|| entry["en"].as_str())
        .unwrap_or(id)
}

// Match sellerPrice, including fractional ppm after the fee.
fn proceeds(ppm: i64, fee: i64, zh: bool) -> String {
    let net = ppm * (10_000 - fee);
    if net == 10_000_000_000 {
        return spend::discount(1_000_000, zh);
    }
    if net > 10_000_000_000 {
        let extra = (net - 10_000_000_000) as f64 / 100_000_000.;
        return if zh {
            format!("溢价 {extra}%")
        } else {
            format!("{extra}% above list")
        };
    }
    if zh {
        format!("{} 折", net as f64 / 1_000_000_000.)
    } else {
        format!("{}% of list", net as f64 / 100_000_000.)
    }
}

fn line(item: &Value, zh: bool) -> Option<String> {
    let model = item["model"].as_str()?;
    let shares = item["shares"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(if zh { "、" } else { ", " });
    if let Some(value) = item.get("official") {
        let change: official_prices::Change = serde_json::from_value(value.clone()).ok()?;
        let text = change.line(model, zh, true, item["discountChanged"] == true)?;
        return Some(if zh {
            format!("{text}涉及 {shares}。")
        } else {
            format!("{text} Affected Shares include {shares}.")
        });
    }
    let Some(to) = item["toPpm"].as_i64() else {
        return Some(if zh {
            format!("站长停售了 {model}，{shares} 不再接这个模型的订单，其他模型照常。")
        } else {
            format!(
                "The site admin stopped sales of {model}. Affected Shares ({shares}) still take orders for other models."
            )
        });
    };
    let source = supplier_name(item["supplier"].as_str()?, zh);
    let count = item["modelCount"].as_u64()?;
    let what = match (count, zh) {
        (1, _) => format!("{source} · {model}"),
        (_, true) => format!("{source}的 {count} 个模型"),
        (_, false) => format!("{source} · {count} models"),
    };
    let from = item["fromPpm"].as_i64()?;
    let fee = item["feeBps"].as_i64()?;
    let at = DateTime::from_timestamp_millis(item["atMs"].as_i64()?)?;
    let amount = format!("${:.2}", to as f64 / from as f64);
    let (old, new) = (proceeds(from, fee, zh), proceeds(to, fee, zh));
    // A rate ratio alone no longer estimates a dollar payout when the list price moved too.
    if item["officialChanged"] == true {
        return Some(if zh {
            format!(
                "{what}到手从 {old}变成 {new}，{}（UTC）起生效。涉及 {shares}。",
                at.format("%-m月%-d日 %H:%M")
            )
        } else {
            format!(
                "Your rate for {what} fell from {old} to {new} on {}. Affected Shares include {shares}.",
                at.format("%b %-d at %H:%M UTC")
            )
        });
    }
    Some(if zh {
        let when = at.format("%-m月%-d日 %H:%M");
        format!(
            "{what}到手从 {old}变成 {new}，{when}（UTC）起生效。同样的用量，以前到手 $1，现在约 {amount}。涉及 {shares}。"
        )
    } else {
        let when = at.format("%b %-d at %H:%M UTC");
        format!(
            "{what}: your rate fell from {old} to {new} on {when}. The same usage that earned $1 now earns about {amount}. Affected Shares: {shares}."
        )
    })
}

pub(crate) fn text(p: &Value) -> (String, String) {
    let body = |zh| {
        let mut lines: Vec<_> = p["items"]
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .filter_map(|item| line(item, zh))
            .collect();
        let prices = p["prices"].as_array().map_or(&[][..], Vec::as_slice);
        lines.extend(prices.iter().take(5).filter_map(|v| line(v, zh)));
        let more = p["more"].as_u64().unwrap_or(0) + prices.len().saturating_sub(5) as u64;
        if let Some(n) = Some(more).filter(|&n| n > 0) {
            lines.push(if zh {
                format!("另有 {n} 项。")
            } else {
                format!("{n} more.")
            });
        }
        lines.push(
            if zh {
                "不想按新价接单，可以在挂售页下架。"
            } else {
                "If the new price doesn't work for you, unlist your Share on the selling page."
            }
            .into(),
        );
        lines.join(if zh { "" } else { " " })
    };
    (body(true), body(false))
}

#[cfg(test)]
mod tests;
