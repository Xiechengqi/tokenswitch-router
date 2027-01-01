//! Buyer price changes, derived from signed-off order terms and real cap refusals.
//! No supply lookup or order history is added to admission.
use super::*;
use crate::{ServerState, market_notifications};
use std::collections::{BTreeMap, BTreeSet};

const DAY: i64 = 86_400_000;
const WEEK: i64 = 7 * DAY;

struct Change {
    model: String,
    before: i64,
    price: i64,
    since: i64,
    first: i64,
    last: i64,
    count: i64,
    paid: i64,
}

// The buyer/time index bounds the read even for a buyer with years of orders.
// The extra day covers admission before the settlement window. SQLite's single
// max() selects the rate on the last row (settlement_seq is unique).
fn changes(c: &Connection, buyer: &str, now: i64) -> Result<Vec<Change>> {
    Ok(c.prepare(
        "WITH paid AS MATERIALIZED (
           SELECT model,settlement_seq seq,settled_ms,paid_units,
                  json_extract(terms_json,'$.coefficientPpm') rate
           FROM token_market_orders INDEXED BY token_market_orders_buyer
           WHERE buyer=?1 AND started_ms>=?2 AND settled_ms>=?3 AND status='success'
             AND paid_units>0 AND payout IS NOT 'refunded'
        ), latest AS (
           SELECT model,rate,max(seq) last FROM paid WHERE rate>0 GROUP BY model
        ), prior AS (
           SELECT p.model,p.rate,max(p.seq) seq FROM paid p JOIN latest l USING(model)
           WHERE p.rate>0 AND p.rate<>l.rate GROUP BY p.model
        )
        SELECT p.model,b.rate,p.rate,min(p.settled_ms),min(p.seq),max(p.seq),count(*),sum(p.paid_units)
        FROM paid p JOIN prior b USING(model) WHERE p.seq>b.seq AND p.rate>0 GROUP BY p.model")?
        .query_map(params![buyer,now-WEEK-DAY,now-WEEK], |r| Ok(Change {
            model:r.get(0)?, before:r.get(1)?, price:r.get(2)?, since:r.get(3)?,
            first:r.get(4)?, last:r.get(5)?, count:r.get(6)?, paid:r.get(7)?,
        }))?.collect::<crate::db::Result<_>>()?)
}

pub(super) fn annotate(c: &Connection, buyer: &str, now: i64, summary: &mut [Value]) -> Result<()> {
    for change in changes(c, buyer, now)? {
        if let Some(row) = summary.iter_mut().find(|r| r["model"] == change.model) {
            row["priceChange"] =
                json!({"fromPpm":change.before,"toPpm":change.price,"sinceMs":change.since});
        }
    }
    Ok(())
}

pub(super) fn raised(price: i64, baseline: i64) -> bool {
    i128::from(price) * 5 > i128::from(baseline) * 6
}

fn has_live_key(c: &Connection, buyer: &str, now: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_keys k JOIN users u ON u.id=k.buyer
         WHERE k.buyer=?1 AND k.revoked_ms IS NULL AND NOT k.paused
         AND (k.expires_ms IS NULL OR k.expires_ms>?2) AND u.status='active' AND k.auth_version=u.auth_version)",
        params![buyer,now], |r|r.get(0))?)
}

// Usage identifies recipients only. A list price change need not have been
// charged yet and is independent of the key's coefficient cap.
pub(super) fn official_tx(
    c: &Connection,
    changes: &official_prices::Changes,
    seq: i64,
    now: i64,
) -> Result<()> {
    let mut recipients = BTreeMap::new();
    let mut paid = c.prepare(
        "SELECT DISTINCT buyer FROM token_market_orders INDEXED BY token_market_orders_product
        WHERE model=?1 AND supplier=?5 AND started_ms>=?2 AND settled_ms BETWEEN ?3 AND ?4 AND key_id!='web'
        AND status='success' AND paid_units>0 AND payout IS NOT 'refunded'",
    )?;
    for (model, change) in changes.iter().filter(|(_, v)| v.raised) {
        for buyer in paid.query_map(
            params![
                change.model,
                now - WEEK - DAY,
                now - WEEK,
                now,
                change.supplier
            ],
            |r| r.get::<_, String>(0),
        )? {
            recipients
                .entry(buyer?)
                .or_insert_with(BTreeMap::new)
                .insert(model, change);
        }
    }
    for (buyer, official) in recipients {
        if has_live_key(c, &buyer, now)? {
            market_notifications::enqueue_user_notification_tx(
                c,
                "buyer",
                &buyer,
                "token_price_up",
                "token_price",
                &seq.to_string(),
                &format!("token-list-price:{buyer}:{seq}"),
                json!({"official":official,"atMs":now}),
                &time(now)?,
            )?;
        }
    }
    Ok(())
}

impl Change {
    fn typical(&self, c: &Connection, buyer: &str) -> Result<Option<i64>> {
        // Weight the mode by actual spend. Exclude the entire new run so its
        // first expensive request cannot move its own baseline. Ties go high.
        Ok(c.query_row(
            "SELECT json_extract(terms_json,'$.coefficientPpm') rate
             FROM token_market_orders INDEXED BY token_market_orders_buyer
             WHERE buyer=?1 AND model=?2 AND started_ms>=?3 AND settled_ms>=?4
               AND settlement_seq<?5 AND status='success' AND paid_units>0 AND payout IS NOT 'refunded'
             GROUP BY rate HAVING rate>0 ORDER BY sum(paid_units) DESC,rate DESC LIMIT 1",
            params![buyer,self.model,self.since-WEEK-DAY,self.since-WEEK,self.first],|r|r.get(0)).optional()?)
    }
}

#[derive(Default)]
pub(super) struct Batch {
    // First unprocessed settlement cursor for each buyer.
    pub paid: BTreeMap<String, i64>,
    // (buyer, key) -> refused model and the cap at that instant
    pub rejected: BTreeMap<(String, String), BTreeMap<String, i64>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    model: String,
    key_id: String,
    cap: Option<i64>,
    price: i64,
    previous: Option<i64>,
    label: String,
    subscription_id: Option<String>,
}

fn live_rules(
    c: &Connection,
    buyer: &str,
    id: &str,
    cap: Option<i64>,
    now: i64,
) -> Result<Option<keys::Rules>> {
    let live: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_keys k JOIN users u ON u.id=k.buyer
        WHERE k.id=?1 AND k.buyer=?2 AND k.revoked_ms IS NULL AND NOT k.paused
          AND (k.expires_ms IS NULL OR k.expires_ms>?3) AND k.max_coefficient_ppm IS ?4
          AND u.status='active' AND k.auth_version=u.auth_version)",
        params![id, buyer, now, cap],
        |r| r.get(0),
    )?;
    live.then(|| keys::usable_tx(c, id, now)).transpose()
}

impl Item {
    fn new(
        c: &Connection,
        key: &str,
        rules: &keys::Rules,
        model: &str,
        price: i64,
        previous: Option<i64>,
    ) -> Result<Self> {
        let subscription_id = overflow::subscription(c, key)?;
        let label = if subscription_id.is_some() {
            rules
                .label
                .strip_prefix("Share ")
                .filter(|s| !s.starts_with("sds_"))
                .unwrap_or_default()
        } else {
            &rules.label
        };
        Ok(Self {
            model: model.into(),
            key_id: key.into(),
            cap: rules.cap(),
            price,
            previous,
            label: label.into(),
            subscription_id,
        })
    }

    fn text(&self, zh: bool) -> String {
        let name = if self.subscription_id.is_some() {
            if zh {
                format!("{} 订阅的按量继续", self.label)
            } else {
                format!("{} subscription pay-as-you-go", self.label)
            }
        } else {
            self.label.clone()
        };
        let model = &self.model;
        let price = spend::discount(self.price, zh);
        if let Some(old) = self.previous {
            let before = spend::discount(old, zh);
            let cost = format!("{:.2}", self.price as f64 / old as f64);
            let cost = cost.trim_end_matches('0').trim_end_matches('.');
            if zh {
                format!(
                    "{name} · {model} 从 {before} 变成 {price}。同样的用量，以前 $1，现在约 ${cost}。"
                )
            } else {
                format!(
                    "{name} · {model} changed from {before} to {price}. The same usage that cost $1 now costs about ${cost}."
                )
            }
        } else {
            let cap = spend::discount(self.cap.unwrap_or_default(), zh);
            if zh {
                format!("{name} · {model} 现在最低 {price}，超过上限 {cap}，请求已被拒绝。")
            } else {
                format!(
                    "{name} · Requests for {model} were refused. The lowest price is now {price}, above the cap of {cap}."
                )
            }
        }
    }
}

impl Batch {
    pub(super) fn scan_tx(
        self,
        c: &Connection,
        now: i64,
        book: impl FnOnce(&BTreeSet<String>) -> Result<supply::PriceBook>,
    ) -> Result<()> {
        let mut notices = BTreeMap::<String, Vec<Item>>::new();
        let mut blocked = Vec::new();
        let mut models = BTreeSet::new();
        for ((buyer, key), refused) in self.rejected {
            let used = keys::recent_models(c, &key, now)?;
            let Some(&cap) = used.iter().find_map(|m| refused.get(m)) else {
                continue;
            };
            let Some(rules) = live_rules(c, &buyer, &key, Some(cap), now)? else {
                continue;
            };
            models.extend(used.iter().cloned());
            blocked.push((buyer, key, rules, used, cap));
        }
        if !models.is_empty() {
            let prices = book(&models)?;
            for (buyer, key, rules, used, cap) in blocked {
                let rates = keys::scoped_prices(&prices, &rules);
                if used
                    .iter()
                    .all(|m| rates.get(m).is_some_and(|r| r.ppm > cap))
                {
                    for m in used {
                        notices.entry(buyer.clone()).or_default().push(Item::new(
                            c,
                            &key,
                            &rules,
                            &m,
                            rates[&m].ppm,
                            None,
                        )?);
                    }
                }
            }
        }
        for (buyer, cursor) in self.paid {
            for change in changes(c, &buyer, now)? {
                if change.last <= cursor
                    || change.price <= change.before
                    || (change.count < 3 && change.paid < billing::MINIMUM)
                {
                    continue;
                }
                let Some(old) = change
                    .typical(c, &buyer)?
                    .filter(|&old| raised(change.price, old))
                else {
                    continue;
                };
                let mut keys=c.prepare("SELECT key_id,max_coefficient_ppm,max(settlement_seq) FROM token_market_orders
                    INDEXED BY token_market_buyer_history WHERE buyer=?1 AND settlement_seq BETWEEN ?2 AND ?3
                    AND model=?4 AND status='success' AND paid_units>0 AND payout IS NOT 'refunded' GROUP BY key_id")?;
                let rows = keys.query_map(
                    params![buyer, change.first, change.last, change.model],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
                )?;
                for row in rows {
                    let (key, cap) = row?;
                    let Some(rules) = live_rules(c, &buyer, &key, cap, now)? else {
                        continue;
                    };
                    notices.entry(buyer.clone()).or_default().push(Item::new(
                        c,
                        &key,
                        &rules,
                        &change.model,
                        change.price,
                        Some(old),
                    )?);
                }
            }
        }
        for (buyer, items) in notices {
            enqueue(c, &buyer, items, now)?;
        }
        Ok(())
    }
}

fn enqueue(c: &Connection, buyer: &str, mut items: Vec<Item>, now: i64) -> Result<()> {
    // One outbox row covers both kinds and every channel. Its snapshots are the
    // persistent high-water mark per model for a week.
    let mut stmt = c.prepare(
        "SELECT payload_json FROM market_notification_outbox
        WHERE recipient_user_id=?1 AND event_kind IN ('token_price_blocked','token_price_up')
        AND delivered_channels IS NOT 'superseded' ORDER BY created_at DESC",
    )?;
    for row in stmt.query_map(params![buyer], |r| r.get::<_, String>(0))? {
        let previous: Value = decode(&row?)?;
        if previous.get("official").is_some() {
            continue;
        }
        let age = now - previous["atMs"].as_i64().unwrap_or_default();
        // A price that fell and rose again a week later is news again.
        if age >= WEEK {
            break;
        }
        if age < DAY {
            return Ok(());
        }
        if let Some(sent) = previous["items"].as_array() {
            items.retain(|item| {
                !sent.iter().any(|p| {
                    p["model"] == item.model && p["price"].as_i64().is_some_and(|n| n >= item.price)
                })
            });
        }
        if items.is_empty() {
            return Ok(());
        }
    }
    let Some(first) = items.first() else {
        return Ok(());
    };
    let kind = if first.previous.is_none() {
        "token_price_blocked"
    } else {
        "token_price_up"
    };
    let payload = json!({"keyId":first.key_id,"subscriptionId":first.subscription_id,"items":items,"atMs":now});
    market_notifications::enqueue_user_notification_tx(
        c,
        "buyer",
        buyer,
        kind,
        "token_price",
        &first.key_id,
        &format!("token_price:{buyer}:{now}"),
        payload,
        &time(now)?,
    )
}

fn items(payload: &Value) -> Result<Vec<Item>> {
    serde_json::from_value(payload["items"].clone()).map_err(|_| invalid("invalid price notice"))
}

#[cfg(test)]
pub(crate) fn copy(event: &str, payload: &Value) -> Option<market_notifications::LocalizedCopy> {
    copy_for(event, payload, false)
}

pub(crate) fn copy_for(
    event: &str,
    payload: &Value,
    external: bool,
) -> Option<market_notifications::LocalizedCopy> {
    let kind = market_notifications::kind(event)?;
    if let Some(official) = payload.get("official") {
        let changes: official_prices::Changes = serde_json::from_value(official.clone()).ok()?;
        let lines = |zh| {
            let mut lines: Vec<_> = changes
                .iter()
                .take(5)
                .filter_map(|(model, v)| v.line(model, zh, false, false, external))
                .collect();
            if let Some(n) = changes.len().checked_sub(5).filter(|&n| n > 0) {
                lines.push(if zh {
                    format!("另有 {n} 个模型的官方价也涨了。")
                } else {
                    format!("List prices also rose for {n} more.")
                });
            }
            lines.join(if zh { "" } else { " " })
        };
        return Some(market_notifications::LocalizedCopy {
            title_zh: "Token 市场官方价上涨".into(),
            title_en: "Token Market list price increase".into(),
            zh: lines(true),
            en: lines(false),
        });
    }
    let items = items(payload).unwrap_or_default();
    let summary = |zh| {
        let mut lines: Vec<_> = items.iter().take(5).map(|i| i.text(zh)).collect();
        if items.len() > lines.len() {
            let more = items.len() - lines.len();
            lines.push(if zh {
                format!("另有 {more} 项。")
            } else {
                format!("{more} more.")
            });
        }
        if payload["tokenActions"] != false
            && items.first().is_some_and(|i| i.subscription_id.is_none())
        {
            lines.push(
                match (zh, event == "token_price_blocked") {
                    (true, true) => "可提高上限，或换一个模型。",
                    (true, false) => "可为 Key 设置最高价格。",
                    (false, true) => "Raise the cap or choose another model.",
                    (false, false) => "You can set a price cap for this API key.",
                }
                .into(),
            );
        }
        lines.join(if zh { "" } else { " " })
    };
    Some(market_notifications::LocalizedCopy {
        title_zh: kind.subject_zh.into(),
        title_en: kind.subject_en.into(),
        zh: summary(true),
        en: summary(false),
    })
}

// A settled fallback is real even when a cheaper supplier is still listed.
// Compare the *paid supplier's* current terms and the latest paid order.
pub(crate) fn current_tx(c: &Connection, buyer: &str, payload: &Value, now: i64) -> Result<bool> {
    if let Some(official) = payload.get("official") {
        if !has_live_key(c, buyer, now)? {
            return Ok(false);
        }
        let Some(rows) = official.as_object().filter(|rows| !rows.is_empty()) else {
            return Ok(false);
        };
        let products = supply::products(c)?
            .into_iter()
            .filter(|p| p.enabled)
            .collect::<Vec<_>>();
        let (_, recent) = official_prices::read(c, &products, now, None)?;
        // Drop the notice only when every price in it has moved on. One model
        // that changed again must not silence the others.
        return Ok(rows
            .iter()
            .any(|(m, v)| recent.get(m).is_some_and(|r| v["atMs"] == r.at_ms)));
    }
    let items = items(payload)?;
    let products = if items.iter().any(|i| i.previous.is_some()) {
        supply::products(c)?
    } else {
        vec![]
    };
    for item in &items {
        let Some(rules) = live_rules(c, buyer, &item.key_id, item.cap, now)? else {
            return Ok(false);
        };
        if item.previous.is_none() {
            continue;
        }
        let last:Option<(String,i64)>=c.query_row(
            "SELECT supplier,json_extract(terms_json,'$.coefficientPpm') FROM token_market_orders
             WHERE buyer=?1 AND key_id=?2 AND model=?3 AND status='success'
               AND paid_units>0 AND payout IS NOT 'refunded' AND settled_ms>=?4
             ORDER BY settlement_seq DESC LIMIT 1",params![buyer,item.key_id,item.model,now-WEEK],
             |r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((supplier, paid)) = last else {
            return Ok(false);
        };
        let live = products
            .iter()
            .find(|p| p.enabled && p.model == item.model)
            .and_then(|p| p.coefficient(&supplier));
        if paid != item.price
            || live.is_none_or(|n| n < paid)
            || rules
                .scope
                .is_some_and(|s| !s.allows(&supplier, &item.model))
        {
            return Ok(false);
        }
    }
    Ok(!items.is_empty())
}

pub(crate) async fn blocked_live(
    state: &ServerState,
    buyer: &str,
    payload: &Value,
) -> Result<bool> {
    let items = items(payload)?;
    let network = supply::Snapshot::new(state).await;
    let c = state.store.conn.lock().await;
    let ts = now();
    let prices = supply::price_book(&c, &state.store, &network, ts, |m| {
        items.iter().any(|i| i.previous.is_none() && i.model == m)
    })?;
    blocked_current_tx(&c, buyer, &items, ts, &prices)
}

fn blocked_current_tx(
    c: &Connection,
    buyer: &str,
    items: &[Item],
    ts: i64,
    prices: &supply::PriceBook,
) -> Result<bool> {
    for item in items.iter().filter(|i| i.previous.is_none()) {
        let Some(rules) = live_rules(c, buyer, &item.key_id, item.cap, ts)? else {
            return Ok(false);
        };
        if keys::scoped_prices(prices, &rules)
            .get(&item.model)
            .map(|p| p.ppm)
            != Some(item.price)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_sync_with_many_raised_models_stays_one_short_message() {
        let official: serde_json::Map<String, Value> = (0..30)
            .map(|n| {
                let row = json!({"from":{"base":"$4 / $20"},"to":{"base":"$5 / $30"},"atMs":0});
                (format!("m{n:02}"), row)
            })
            .collect();
        let copy = copy("token_price_up", &json!({"official":official,"atMs":0})).unwrap();
        assert_eq!(copy.zh.matches("官方价从").count(), 5);
        assert!(copy.zh.ends_with("另有 25 个模型的官方价也涨了。"));
        assert!(copy.en.ends_with("List prices also rose for 25 more."));
        let prices: Vec<_> = official
            .iter()
            .map(|(m, v)| json!({"model":m,"official":v,"shares":["s"]}))
            .collect();
        let (zh, en) = offer_changes::text(&json!({"items":[],"more":2,"prices":prices}));
        assert_eq!(zh.matches("官方价从").count(), 5);
        assert!(zh.contains("另有 27 项。") && en.contains("27 more."));
    }

    #[test]
    fn a_return_to_the_cap_retracts_the_unsent_notice() {
        let c = crate::test_support::database().unwrap();
        let ts = 1_800_000_000_000;
        let at = time(ts).unwrap();
        c.execute(
            "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
            VALUES('b','b@example.org',?1,?1,?1)",
            params![at],
        )
        .unwrap();
        c.execute("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,max_coefficient_ppm)
            VALUES('k','b','digest','Main','abcd',0,?1,100000)",params![ts]).unwrap();
        let rules = keys::usable_tx(&c, "k", ts).unwrap();
        let items = [Item::new(&c, "k", &rules, "m", 500000, None).unwrap()];
        let current = |ppm| {
            let prices = [(
                "m".into(),
                [(
                    "codex".into(),
                    supply::Price {
                        ppm,
                        ready: true,
                        cost: ppm.into(),
                    },
                )]
                .into(),
            )]
            .into();
            blocked_current_tx(&c, "b", &items, ts, &prices).unwrap()
        };
        assert!(current(500000));
        assert!(!current(100000));
    }
}
