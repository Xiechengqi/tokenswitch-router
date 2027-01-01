//! Model links, the public preview and the sitemap share the same anonymous catalog.
use std::collections::BTreeMap;

use serde_json::Value;

use super::{bilingual_text, escape_html, item_list, model_name};

pub(super) const PATH: &str = "/token-market/";

// usage-view.ts: the first offer takes precedence, even over a model parameter.
pub(super) fn offer_from(query: Option<&str>) -> Option<String> {
    let params = url::form_urlencoded::parse(query?.as_bytes());
    let get = |name: &str| params.clone().find(|(k, _)| k == name).map(|(_, v)| v);
    get("offer")
        .map(|v| v.into_owned())
        .or_else(|| {
            get("model")
                .filter(|v| !v.is_empty())
                .map(|v| format!("_/{v}"))
        })
        .filter(|v| !v.is_empty())
}

pub(super) fn path(id: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("model", id)
        .finish();
    format!("{PATH}?{query}")
}

pub(super) fn link(id: &str) -> String {
    format!(r#"<a href="{}">{}</a>"#, path(id), escape_html(id))
}

// pricing.ts rate(): micros × ppm, no rounding, at least two decimal places.
fn usd(amount: u128) -> String {
    const SCALE: u128 = 1_000_000_000_000;
    let fraction = format!("{:012}", amount % SCALE);
    format!("${}.{:0<2}", amount / SCALE, fraction.trim_end_matches('0'))
}

struct Price {
    input: u128,
    output: u128,
    ppm: u64,
}

impl Price {
    fn read(row: &Value) -> Option<Self> {
        let base = &row["price"]["rates"]["standard/base"];
        let ppm = row["coefficientPpm"].as_u64().filter(|&v| v > 0)?;
        let rate = |key: &str| {
            let micros = base[key].as_str()?.parse::<u64>().ok()?;
            Some(u128::from(micros) * u128::from(ppm))
        };
        Some(Self {
            input: rate("input")?,
            output: rate("output")?,
            ppm,
        })
    }

    fn rates(&self) -> (String, String) {
        let (input, output) = (usd(self.input), usd(self.output));
        (
            format!("{input} in / {output} out per 1M tokens"),
            format!("每百万 Token 输入 {input} / 输出 {output}"),
        )
    }

    fn comparison(&self) -> (String, String) {
        let percent = self.ppm.abs_diff(1_000_000) as f64 / 10_000.0;
        match self.ppm {
            1_000_000 => ("List price".into(), "官方原价".into()),
            0..1_000_000 => (
                format!("{percent}% off list price"),
                format!("官方价 {} 折", self.ppm as f64 / 100_000.0),
            ),
            _ => (
                format!("{percent}% above list price"),
                format!("比官方价高 {percent}%"),
            ),
        }
    }
}

// offersByApi picks one endpoint per supplier, never summing its capacity or requests.
fn endpoint_rank(row: &Value) -> u8 {
    let positive = |key: &str| row[key].as_u64().is_some_and(|n| n > 0);
    if row["price"].is_object() && positive("available") {
        0
    } else if row["price"].is_object() && positive("busy") {
        1
    } else {
        2
    }
}

struct Offer<'a> {
    row: &'a Value,
    price: Option<Price>,
    ready: bool,
}

impl Offer<'_> {
    fn details(&self) -> String {
        let row = self.row;
        let supplier = row["supplier"].as_str().unwrap_or_default();
        let (zh, en) = crate::secret_protection::supplier_name(supplier);
        // Unrecognized suppliers fall back to internal IDs, which are not public labels.
        let mut facts = vec![if en == supplier {
            bilingual_text("Supplier", "供应商")
        } else if zh == en {
            escape_html(&en)
        } else {
            bilingual_text(&en, &zh)
        }];
        if !self.ready {
            facts.push(bilingual_text("Unavailable now", "暂不可用"));
        }
        if let Some(price) = &self.price {
            for (en, zh) in [price.rates(), price.comparison()] {
                facts.push(bilingual_text(&en, &zh));
            }
        }
        if let (Some(ok), Some(total)) = (row["successes"].as_u64(), row["requests"].as_u64()) {
            facts.push(bilingual_text(
                &format!("{ok} of {total} requests succeeded in 24h"),
                &format!("24 小时 {total} 次请求成功 {ok} 次"),
            ));
        }
        format!("<li>{}</li>", facts.join(" · "))
    }
}

struct Model<'a> {
    id: &'a str,
    offers: Vec<Offer<'a>>,
    trial: bool,
}

fn models(catalog: &Value) -> Vec<Model<'_>> {
    let open = catalog["enabled"] == true && catalog["open"] == true;
    let mut groups = Vec::new();
    let mut indices = BTreeMap::new();
    for row in catalog["models"].as_array().into_iter().flatten() {
        let Some(id) = row["model"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let index = *indices.entry(id).or_insert_with(|| {
            groups.push(Model {
                id,
                offers: vec![],
                trial: false,
            });
            groups.len() - 1
        });
        let group = &mut groups[index];
        let Some(supplier) = row["supplier"].as_str() else {
            continue;
        };
        let price = Price::read(row);
        let ready = open
            && endpoint_rank(row) == 0
            && price.is_some()
            && row["quote"].as_str().is_some_and(|s| !s.is_empty());
        group.trial |= ready && row["trialAvailable"] == true;
        let offer = Offer { row, price, ready };
        if let Some(prev) = group
            .offers
            .iter_mut()
            .find(|o| o.row["supplier"] == supplier)
        {
            if endpoint_rank(row) < endpoint_rank(prev.row) {
                *prev = offer;
            }
        } else {
            group.offers.push(offer);
        }
    }
    // modelGroups: ready first, then actualCost and first-token latency. burnMilli
    // only affects ordering, never the rate displayed or charged to the buyer.
    for group in &mut groups {
        group.offers.sort_by_key(|o| {
            let burn = o.row["burnMilli"].as_u64().unwrap_or(1000);
            let cost = o
                .price
                .as_ref()
                .map_or(u128::MAX, |p| p.output.saturating_mul(burn.into()));
            (
                !o.ready,
                cost,
                o.row["speed"]["firstMsP50"].as_u64().unwrap_or(u64::MAX),
            )
        });
    }
    groups
}

pub(super) fn on_sale(catalog: &Value) -> impl Iterator<Item = &str> {
    models(catalog)
        .into_iter()
        .filter(|m| m.best().is_some())
        .map(|m| m.id)
}

impl Model<'_> {
    fn best(&self) -> Option<&Offer<'_>> {
        self.offers.first().filter(|o| o.ready)
    }

    fn suppliers(&self) -> (String, String) {
        let n = self.offers.iter().filter(|o| o.ready).count();
        let en = if n == 1 {
            "1 supplier".into()
        } else {
            format!("{n} suppliers")
        };
        (en, format!("{n} 家在售"))
    }

    fn metadata(&self, supplier: &str) -> (String, String, bool) {
        let name = model_name(self.id);
        let selected = if supplier == "_" {
            self.best()
        } else {
            self.offers
                .iter()
                .find(|o| o.ready && o.row["supplier"] == supplier)
        };
        let Some(Offer {
            row,
            price: Some(price),
            ..
        }) = selected
        else {
            let subject = if self.best().is_some() {
                format!("This {name} offer")
            } else {
                name.clone()
            };
            return (
                format!("{name} | TokenSwitch"),
                format!(
                    "{subject} is unavailable right now. See other models on the Token Market."
                ),
                false,
            );
        };
        let from = if supplier == "_" { "from " } else { "" };
        let title = format!("{name} API, {from}{} | TokenSwitch", price.rates().0);
        let mut description = format!(
            "{name} API · {} · {}",
            price.comparison().0,
            self.suppliers().0
        );
        // Use the Share market's minimum sample for a public success rate.
        if let (Some(ok), Some(n)) = (row["successes"].as_u64(), row["requests"].as_u64())
            && n >= 20
            && ok <= n
        {
            description.push_str(&format!(
                " · {:.1}% success in 24h",
                100.0 * ok as f64 / n as f64
            ));
        }
        description.push_str(". Pay as you go through one OpenAI-compatible endpoint.");
        if self.trial {
            description.push_str(" Try it free first.");
        }
        (title, description, true)
    }

    fn summary(&self) -> String {
        let facts = if let Some(price) = self.best().and_then(|o| o.price.as_ref()) {
            let (en, zh) = price.rates();
            let (sellers, count) = self.suppliers();
            bilingual_text(
                &format!("From {en} · {sellers}"),
                &format!("{zh} 起 · {count}"),
            )
        } else {
            bilingual_text("Not on sale right now", "暂未在售")
        };
        format!(
            "<li><article><h2>{}</h2><p>{facts}</p></article></li>",
            link(self.id)
        )
    }
}

// Unknown links and failed catalog reads retain the generic metadata and noindex.
pub(super) fn render(
    shell: &mut String,
    out: &mut String,
    catalog: Option<&Value>,
    offer: Option<&str>,
) -> (Option<String>, Option<&'static str>) {
    let mut robots = offer.map(|_| "noindex");
    let mut canonical = None;
    let Some(catalog) = catalog else {
        return (canonical, robots);
    };
    let groups = models(catalog);
    if let Some((supplier, id)) = offer.and_then(|id| id.split_once('/'))
        && !supplier.is_empty()
        && let Some(group) = groups.iter().find(|m| m.id == id)
    {
        let (title, description, ready) = group.metadata(supplier);
        super::replace_metadata(shell, &super::PAGES[PATH], &title, &description);
        canonical = group.best().map(|_| group.id.to_owned());
        robots = (!ready).then_some("noindex");
        out.push_str(&format!(
            "<section><h2>{}</h2><ul>",
            escape_html(&model_name(group.id))
        ));
        for offer in &group.offers {
            out.push_str(&offer.details());
        }
        out.push_str("</ul></section>");
    }
    if groups.is_empty() {
        out.push_str(&format!(
            "<p>{}</p>",
            bilingual_text("No models published yet.", "暂时没有已发布的模型。")
        ));
    } else {
        out.push_str("<ul>");
        let mut names = Vec::new();
        for group in groups.iter().take(50) {
            out.push_str(&group.summary());
            names.push(group.id.to_owned());
        }
        out.push_str("</ul>");
        out.push_str(&item_list(&names));
    }
    (canonical, robots)
}
