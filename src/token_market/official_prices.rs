//! Observed standard tariffs. Only adjacent Router observations can establish
//! an old price. Neither the catalog's historical lookup nor orders can do so.
use super::*;
use crate::{
    model_price_catalog::PricingCatalog, model_pricing::ServiceTier,
    share_value_pricing::ExecutionModelPrice as Price,
};
use std::collections::BTreeMap;
use supply::Product;

const WEEK: i64 = 7 * 86_400_000;

#[derive(Clone)]
pub(super) struct Watch {
    catalog: String,
    settings: i64,
    pub wake: i64,
}

impl Watch {
    pub fn current(&self, catalog: &PricingCatalog, settings: i64, ts: i64) -> bool {
        self.catalog == catalog.revision() && self.settings == settings && ts < self.wake
    }
}

#[cfg(test)]
fn tariff(catalog: &PricingCatalog, key: &str, ts: i64) -> Option<Price> {
    pricing::tariff(catalog, key, ServiceTier::Standard, ts).ok()
}

pub(crate) fn missing(c: &Connection, catalog: &PricingCatalog, ts: i64) -> Result<i64> {
    let mut count = 0;
    for p in supply::products(c)?.iter().filter(|p| p.enabled) {
        for supplier in sources(p) {
            if pricing::product_price(catalog, supplier, &p.model, &p.price_key, ts)
                .and_then(|v| pricing::tariff_model(v, ServiceTier::Standard).ok())
                .is_none()
            {
                count += 1;
            }
        }
    }
    Ok(count)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    price_key: String,
    price: Option<Price>,
    /// Only a verified move of the same derived alias can cross a key boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_price_key: Option<String>,
}

const HISTORY: &str = "SELECT seq,created_ms,details_json FROM token_market_audit
    INDEXED BY token_market_audit_subject WHERE subject=?1 AND actor='router'
    AND action='official_price'";

fn sources(p: &Product) -> impl Iterator<Item = &str> {
    p.sources
        .keys()
        .map(String::as_str)
        .chain(p.sources.is_empty().then_some(""))
}
fn subject(model: &str, supplier: &str) -> String {
    format!("official-price-by-supplier:{supplier}:{model}")
}
pub(super) fn for_source<'a>(
    changes: &'a Changes,
    model: &str,
    supplier: &str,
) -> Option<&'a Change> {
    changes
        .values()
        .find(|v| v.model == model && v.supplier == supplier)
}
fn label(p: &Product, supplier: &str) -> String {
    if p.sources.len() <= 1 {
        p.model.clone()
    } else {
        format!("{} ({supplier})", p.model)
    }
}

pub(crate) struct AliasChange {
    model: String,
    from: String,
    to: String,
}

/// Called before replacing the derived rows, in the catalog load transaction.
/// Never infer a mapping from the last path segment of a manually chosen key.
pub(crate) fn alias_changes<'a>(
    c: &Connection,
    aliases: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<AliasChange>> {
    let next: BTreeMap<_, _> = aliases.collect();
    let mut q = c.prepare(
        "SELECT p.model, p.price_key, a.pattern FROM token_market_products p
         JOIN model_price_aliases a ON a.pattern=lower(p.model) AND a.price_key=p.price_key
         WHERE a.source='derived' AND a.match_kind='exact' ORDER BY p.model",
    )?;
    let mut changes = Vec::new();
    for row in q.query_map([], |r| {
        Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })? {
        let (model, from, pattern) = row?;
        if let Some(&to) = next.get(pattern.as_str())
            && from != to
        {
            changes.push(AliasChange {
                model,
                from,
                to: to.into(),
            });
        }
    }
    Ok(changes)
}

pub(crate) fn follow_aliases(
    c: &Connection,
    changes: Vec<AliasChange>,
    before: &PricingCatalog,
    after: &PricingCatalog,
    ts: i64,
) -> Result<()> {
    c.execute(
        "UPDATE token_market_settings SET revision=revision+1 WHERE id=1",
        [],
    )?;
    let revision: i64 = c.query_row(
        "SELECT revision FROM token_market_settings WHERE id=1",
        [],
        |r| r.get(0),
    )?;
    let products = supply::products(c)?;
    for AliasChange { model, from, to } in changes {
        // Observe both real tariffs even if the worker has not scanned this
        // product yet. Leave its notification cursor and frozen orders alone.
        let Some(p) = products.iter().find(|p| p.model == model) else {
            continue;
        };
        for supplier in sources(p) {
            observe(c, &model, supplier, &from, before, ts, None)?;
        }
        c.execute("UPDATE token_market_products SET price_key=?1,revision=?2 WHERE model=?3 AND price_key=?4",
            params![to, revision, model, from])?;
        audit(
            c,
            "router",
            "price_alias_changed",
            &model,
            json!({"from":from, "to":to, "revision":revision}),
            ts,
        )?;
        for supplier in sources(p) {
            observe(c, &model, supplier, &to, after, ts, Some(from.clone()))?;
        }
    }
    Ok(())
}

fn observe(
    c: &Connection,
    model: &str,
    supplier: &str,
    key: &str,
    catalog: &PricingCatalog,
    ts: i64,
    previous_price_key: Option<String>,
) -> Result<Option<i64>> {
    let resolved = pricing::product_price(catalog, supplier, model, key, ts);
    let (start, end) = catalog.price_boundaries(resolved.map_or(key, |p| &p.price_key), ts / 1000);
    let (_, scheduled) = catalog.price_boundaries(&model.to_ascii_lowercase(), ts / 1000);
    let end = scheduled.into_iter().chain(end).min();
    let id = subject(model, supplier);
    let sql = format!("{HISTORY} ORDER BY seq DESC LIMIT 1");
    let last = c
        .query_row(&sql, params![id], |r| {
            Ok((r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })
        .optional()?;
    let old = last
        .as_ref()
        .and_then(|(_, raw)| serde_json::from_str::<Record>(raw).ok());
    let price = resolved.and_then(|p| pricing::tariff_model(p, ServiceTier::Standard).ok());
    // Seed the per-source stream once from an existing pre-upgrade observation.
    if last.is_none()
        && let Some((at, raw)) = c
            .query_row(&sql, params![format!("official-price:{model}")], |r| {
                Ok((r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
            })
            .optional()?
        && let Ok(record) = serde_json::from_str::<Record>(&raw)
    {
        let same = record.price_key == key && record.price == price;
        audit(c, "router", "official_price", &id, json!(record), at)?;
        if same {
            return Ok(end);
        }
    }
    if old.is_some_and(|v| v.price_key == key && v.price == price) {
        return Ok(end);
    }
    // A derived change starts on observation, even when the new target
    // already had an active admin price before this product followed it.
    let at = start
        .map(|s| s.saturating_mul(1000))
        .filter(|&s| {
            previous_price_key.is_none() && last.as_ref().is_some_and(|(prev, _)| s > *prev)
        })
        .unwrap_or(ts);
    audit(
        c,
        "router",
        "official_price",
        &id,
        json!(Record {
            price_key: key.into(),
            price,
            previous_price_key
        }),
        at,
    )?;
    Ok(end)
}

pub(super) fn record(
    c: &Connection,
    products: &[Product],
    catalog: &PricingCatalog,
    settings: i64,
    ts: i64,
) -> Result<Watch> {
    let mut wake = i64::MAX;
    for (p, supplier) in products
        .iter()
        .flat_map(|p| sources(p).map(move |s| (p, s)))
    {
        if let Some(end) = observe(c, &p.model, supplier, &p.price_key, catalog, ts, None)? {
            wake = wake.min(end.saturating_mul(1000));
        }
    }
    Ok(Watch {
        catalog: catalog.revision().into(),
        settings,
        wake,
    })
}

type Values = BTreeMap<String, String>;
pub(super) type Changes = BTreeMap<String, Change>;

// Only changed price fields and the time cross the public API boundary.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Change {
    #[serde(skip)]
    pub model: String,
    #[serde(skip)]
    pub supplier: String,
    from: Values,
    to: Values,
    pub at_ms: i64,
    #[serde(skip)]
    pub lower: bool,
    #[serde(skip)]
    pub raised: bool,
}

fn dollars(micros: &Option<String>) -> String {
    let Some(n) = micros.as_deref().and_then(|s| s.parse::<i64>().ok()) else {
        return "—".into();
    };
    format!("${}.{:06}", n / 1_000_000, n % 1_000_000)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

pub(super) fn effective_time(ms: i64, zh: bool, external: bool) -> Option<String> {
    let at = DateTime::from_timestamp_millis(ms)?;
    let format = match (zh, external) {
        (true, true) => "%Y-%m-%d %H:%M UTC 起生效",
        (true, false) => "%-m月%-d日 %H:%M（UTC）起生效",
        (false, true) => "%Y-%m-%d %H:%M UTC",
        (false, false) => "%b %-d at %H:%M UTC",
    };
    Some(at.format(format).to_string())
}

impl Change {
    fn between(before: &Price, after: &Price, at_ms: i64) -> Option<Self> {
        let mut v = Self {
            model: String::new(),
            supplier: String::new(),
            from: Values::new(),
            to: Values::new(),
            at_ms,
            lower: false,
            raised: false,
        };
        for (tier, key) in [("standard/base", "base"), ("standard/long", "long")] {
            let old = before.rates.get(tier);
            let new = after.rates.get(tier);
            if old == new {
                continue;
            }
            let pair = |r: &crate::share_value_pricing::ExecutionRates| {
                format!("{} / {}", dollars(&r.input), dollars(&r.output))
            };
            if old.map(pair) != new.map(pair) {
                v.from
                    .insert(key.into(), old.map(pair).unwrap_or_else(|| "—".into()));
                v.to.insert(key.into(), new.map(pair).unwrap_or_else(|| "—".into()));
            }
            let (Some(a), Some(b)) = (old, new) else {
                continue;
            };
            for (field, x, y) in [
                ("", &a.input, &b.input),
                ("", &a.output, &b.output),
                ("read", &a.cache_read, &b.cache_read),
                ("5m", &a.cache_write5m, &b.cache_write5m),
                ("1h", &a.cache_write1h, &b.cache_write1h),
            ] {
                if x == y {
                    continue;
                }
                if !field.is_empty() {
                    v.from.insert(format!("{key}/{field}"), dollars(x));
                    v.to.insert(format!("{key}/{field}"), dollars(y));
                }
                if let (Some(x), Some(y)) = (x, y) {
                    let (x, y) = (x.parse().ok()?, y.parse().ok()?);
                    v.lower |= y < x;
                    v.raised |= field.is_empty() && price_notices::raised(y, x);
                }
            }
        }
        (!v.from.is_empty()).then_some(v)
    }
}

// For display take the previous price. For notifications walk back to the
// cursor. A price that was missing for a while is compared with the last one
// before the gap. An unreadable record or a manual rekey ends the walk.
pub(super) fn read(
    c: &Connection,
    products: &[Product],
    ts: i64,
    cursor: Option<i64>,
) -> Result<(i64, Changes)> {
    let mut through = cursor.unwrap_or(0);
    let mut changes = Changes::new();
    // Two gaps are never adjacent, so three records hold the previous price.
    let limit = if cursor.is_some() { -1 } else { 3 };
    let subjects: Vec<_> = products
        .iter()
        .flat_map(|p| sources(p).map(|s| subject(&p.model, s)))
        .collect();
    c.page_keys(crate::db::By::Price, subjects.iter().map(String::as_str));
    for (p, supplier) in products
        .iter()
        .flat_map(|p| sources(p).map(move |s| (p, s)))
    {
        let mut rows = c
            .batch_rows(
                crate::db::By::Price,
                "SELECT a.seq,a.created_ms,a.details_json,k.value FROM json_each(?1) k
             JOIN token_market_audit a ON a.seq IN (
               SELECT seq FROM token_market_audit INDEXED BY token_market_audit_subject
               WHERE subject=k.value AND actor='router' AND action='official_price'
                 AND (?2 IS NULL OR seq>=coalesce((SELECT max(seq) FROM token_market_audit
                   WHERE subject=k.value AND action='official_price' AND actor='router' AND seq<=?2
                   AND json_extract(details_json,'$.price') IS NOT NULL),0))
               ORDER BY seq DESC LIMIT ?3)
             ORDER BY a.seq DESC",
                params![subject(&p.model, supplier), cursor, limit],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )?
            .into_iter();
        let Some((seq, at, raw)) = rows.next() else {
            continue;
        };
        through = through.max(seq);
        if cursor.is_some_and(|n| seq <= n) || (cursor.is_none() && at <= ts - WEEK) {
            continue;
        }
        let mut expected = p.price_key.clone();
        let mut parse = |raw: &str| {
            let record = serde_json::from_str::<Record>(raw).ok()?;
            if record.price_key != expected {
                return None;
            }
            if let Some(previous) = record.previous_price_key {
                expected = previous;
            }
            Some(record.price)
        };
        let Some(Some(new)) = parse(&raw) else {
            continue;
        };
        let mut old = None;
        for (seq, _, raw) in rows {
            let Some(record) = parse(&raw) else { break };
            let Some(price) = record else { continue };
            old = Some(price);
            if cursor.is_none_or(|n| seq <= n) {
                break;
            }
        }
        if let Some(mut v) = old.and_then(|price| Change::between(&price, &new, at)) {
            v.model = p.model.clone();
            v.supplier = supplier.into();
            changes.insert(label(p, supplier), v);
        }
    }
    Ok((through, changes))
}

impl Change {
    pub fn line(
        &self,
        model: &str,
        zh: bool,
        seller: bool,
        discount_changed: bool,
        external: bool,
    ) -> Option<String> {
        let when = effective_time(self.at_ms, zh, external)?;
        let value = |values: &Values| {
            values
                .iter()
                .map(|(key, v)| {
                    let long = if !key.starts_with("long") {
                        ""
                    } else if zh {
                        "长上下文"
                    } else {
                        "long context "
                    };
                    let label = match (key.split_once('/').map(|(_, field)| field), zh) {
                        (Some("read"), true) => "缓存读取",
                        (Some("read"), false) => "cache read ",
                        (Some("5m"), true) => "缓存写入 5 分钟",
                        (Some("5m"), false) => "5m cache write ",
                        (Some("1h"), true) => "缓存写入 1 小时",
                        (Some("1h"), false) => "1h cache write ",
                        _ => "",
                    };
                    format!("{long}{label}{v}")
                })
                .collect::<Vec<_>>()
                .join(if zh { "、" } else { ", " })
        };
        let (old, new) = (value(&self.from), value(&self.to));
        Some(if zh {
            let verb = if seller { "降到" } else { "涨到" };
            let effect = match (seller, discount_changed) {
                (true, true) => "到手按新官方价算。",
                (true, false) => "你的折扣不变，到手按新官方价算。",
                (false, _) => "折扣不变，同样的用量会更贵。",
            };
            format!("{model} 官方价从 {old} {verb} {new}，{when}。{effect}")
        } else {
            let verb = if seller { "fell" } else { "rose" };
            let effect = match (seller, discount_changed) {
                (true, true) => "Your earnings use the new list price.",
                (true, false) => {
                    "Your discount is unchanged. Your earnings use the new list price."
                }
                (false, _) => "With the same discount, the same usage costs more.",
            };
            format!("The list price for {model} {verb} from {old} to {new} on {when}. {effect}")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_pricing::{ContextTier, ModelPrice, RateSet};

    const T: i64 = 1_800_000_000_000;
    fn catalog(input: i64, read: i64) -> PricingCatalog {
        let rates = RateSet {
            input_micros_per_1m: input,
            output_micros_per_1m: 20_000_000,
            cache_read_micros_per_1m: read,
            cache_write_5m_micros_per_1m: 1000000,
            cache_write_1h_micros_per_1m: Some(2000000),
        };
        PricingCatalog::for_tests(vec![ModelPrice {
            price_key: "private-key".into(),
            display_name: "seller@example.org".into(),
            long_context_threshold: Some(1000),
            long_context_inclusive: true,
            supports_cache_breakdown: true,
            rates: [
                ((ServiceTier::Standard, ContextTier::Base), rates.clone()),
                ((ServiceTier::Standard, ContextTier::Long), rates),
            ]
            .into(),
        }])
    }
    #[test]
    fn exact_threshold_and_cache_changes_are_distinct() {
        let price = |n| tariff(&catalog(n, 500000), "private-key", T).unwrap();
        let old = price(5000000);
        let change = |new: &Price| Change::between(&old, new, T).unwrap();
        assert!(!change(&price(6000000)).raised);
        assert!(change(&price(6000001)).raised);
        let mut cache = old.clone();
        cache.rates.get_mut("standard/long").unwrap().cache_write1h = Some("1000000".into());
        let change = change(&cache);
        assert!(change.lower && !change.raised);
        assert_eq!(
            json!(change),
            json!({"from":{"long/1h":"$2"},"to":{"long/1h":"$1"},"atMs":T})
        );
    }

    #[test]
    fn public_changes_have_only_prices_and_time_and_bridge_a_gap_but_not_a_rekey() {
        let c = crate::test_support::database().unwrap();
        let mut p:Product = serde_json::from_value(json!({"model":"sol","priceKey":"private-key","sources":{"supplier":null},"enabled":false})).unwrap();
        let update = |p: &Product, input, read, ts| {
            let products = std::slice::from_ref(p);
            record(&c, products, &catalog(input, read), 1, ts).unwrap();
            read_prices(&c, products, ts)
        };
        fn read_prices(c: &Connection, products: &[Product], ts: i64) -> Value {
            json!(read(c, products, ts, None).unwrap().1)
        }
        assert_eq!(update(&p, 4000000, 500000, T), json!({}));
        let row = update(&p, 5000000, 500000, T + 1);
        assert_eq!(
            row["sol"],
            json!({"from":{"base":"$4 / $20","long":"$4 / $20"},
            "to":{"base":"$5 / $20","long":"$5 / $20"},"atMs":T+1})
        );
        let public = row.to_string();
        for secret in [
            "@",
            "private-key",
            "supplier",
            "seller",
            "buyer",
            "userId",
            "priceKey",
            "lower",
            "raised",
        ] {
            assert!(!public.contains(secret));
        }
        assert_eq!(
            read_prices(&c, std::slice::from_ref(&p), T + 1 + WEEK),
            json!({})
        );
        assert_eq!(update(&p, 5000000, 0, T + 2), json!({}));
        assert_eq!(update(&p, 5000000, 500000, T + 3), json!({}));
        assert_eq!(update(&p, 5000000, 0, T + 3), json!({}));
        // The cursor may already be past the gap when the price returns.
        let cursor = c
            .query_row("SELECT max(seq) FROM token_market_audit", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        let row = update(&p, 8000000, 500000, T + 3);
        assert_eq!(row["sol"]["from"]["base"], "$5 / $20");
        assert_eq!(row["sol"]["to"]["base"], "$8 / $20");
        let products = std::slice::from_ref(&p);
        assert!(read(&c, products, T + 3, Some(cursor)).unwrap().1["sol"].raised);
        p.price_key = "another".into();
        assert_eq!(update(&p, 9000000, 500000, T + 4), json!({}));
        p.price_key = "private-key".into();
        assert_eq!(update(&p, 3000000, 500000, T + 5), json!({}));
        assert!(read(&c, &[p], T + 5, Some(1)).unwrap().1.is_empty());
    }
}
