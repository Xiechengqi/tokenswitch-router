//! The public home-page market guide. It is a visitor's projection of the
//! three markets, cached briefly so a busy landing page cannot fan out into
//! repeated catalog reads.
use crate::{ServerState, error::AppError};
use axum::{Json, Router, extract::State, routing::get};
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub(crate) mod plans;

const GUIDE_TTL: Duration = Duration::from_secs(30);
const DAILY_TIERS: [i64; 4] = [15, 30, 60, 120];

pub(crate) fn router() -> Router<ServerState> {
    // Other sites, such as tokenswitch.org, read what is in stock from the browser.
    Router::new().route(
        "/v1/market-guide",
        get(guide).layer(crate::api::public_cors_layer()),
    )
}

async fn guide(State(state): State<ServerState>) -> Json<Value> {
    Json(cached_guide(&state).await)
}

/// Holding the slot while rebuilding makes concurrent misses wait for the one
/// recomputation, the same shape as the Token Market catalog cache.
pub(crate) async fn cached_guide(state: &ServerState) -> Value {
    let mut cached = state.store.market_guide.lock().await;
    if let Some((at, value)) = cached.as_ref()
        && at.elapsed() < GUIDE_TTL
    {
        return value.clone();
    }
    let value = build_guide(state).await;
    *cached = Some((Instant::now(), value.clone()));
    value
}

async fn build_guide(state: &ServerState) -> Value {
    let token = token_part(state).await;
    if let Err(error) = &token {
        tracing::warn!(error = %error, "market guide token section failed");
    }
    let share = share_part(state).await;
    if let Err(error) = &share {
        tracing::warn!(error = %error, "market guide share section failed");
    }
    let client = client_part(state).await;
    if let Err(error) = &client {
        tracing::warn!(error = %error, "market guide client section failed");
    }
    let families = match (&token, &share) {
        (Ok(token), Ok(share)) => comparison_families(token, share),
        _ => Vec::new(),
    };
    let plans = {
        let c = state.store.conn.lock().await;
        plans::read(
            &c,
            Utc::now().timestamp_millis(),
            share.as_ref().ok(),
            token.as_ref().ok(),
        )
    }
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "market guide plans section failed");
        Vec::new()
    });
    json!({
        "token": token.as_ref().map(TokenGuide::json).unwrap_or(Value::Null),
        "share": share.as_ref().map(ShareGuide::json).unwrap_or(Value::Null),
        "client": client.as_ref().map(ClientGuide::json).unwrap_or(Value::Null),
        "families": families,
        "plans": plans,
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct TokenGuide {
    open: bool,
    apps: BTreeSet<&'static str>,
    models: usize,
    lowest_ppm: Option<i64>,
    trial: Option<Value>,
    families: BTreeMap<&'static str, i64>,
}

impl TokenGuide {
    fn json(&self) -> Value {
        json!({"open": self.open, "apps": self.apps, "models": self.models, "lowestPpm": self.lowest_ppm, "trial": self.trial})
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ShareStock {
    items: Vec<Value>,
    apps: BTreeSet<&'static str>,
    listed: BTreeSet<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ShareGuide {
    open: bool,
    offers: usize,
    from30: Option<i64>,
    steady30: Option<bool>,
    trial: Option<Value>,
    rates: BTreeMap<String, i64>,
    stock: Option<ShareStock>,
    families: BTreeMap<String, BTreeMap<i64, Option<SharePrice>>>,
}

impl ShareGuide {
    fn json(&self) -> Value {
        let stock = self.stock.as_ref();
        json!({
            "open": self.open, "offers": self.offers, "from30": self.from30,
            "steady30": self.steady30, "items": stock.map_or(&[][..], |s| &s.items), "trial": self.trial,
            "apps": stock.map(|s| &s.apps), "listed": stock.map(|s| &s.listed),
        })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ClientGuide {
    available: usize,
    from_cents: Option<i64>,
    approval: bool,
}

impl ClientGuide {
    fn json(&self) -> Value {
        json!({"available": self.available, "fromCents": self.from_cents, "approval": self.approval})
    }
}

async fn token_part(state: &ServerState) -> Result<TokenGuide, AppError> {
    Ok(token_guide(
        &crate::token_market::control::cached_catalog(state).await?,
    ))
}

async fn share_part(state: &ServerState) -> Result<ShareGuide, AppError> {
    let ts = Utc::now().timestamp_millis();
    let mut catalogs = BTreeMap::new();
    let mut shares = BTreeMap::new();
    for daily in DAILY_TIERS {
        let catalog = {
            let c = state.store.conn.lock().await;
            if daily == 30 {
                shares = crate::share_daily::views::offer_shares(&c)?;
            }
            crate::share_daily::views::catalog(&c, None, daily, None, ts)?
        };
        catalogs.insert(daily, catalog);
    }
    let mut guide = share_guide_from_catalogs(&catalogs);
    guide.stock = share_stock(
        &catalogs[&30],
        &shares,
        crate::share_market::public_catalog_value(state),
    )
    .await
    .inspect_err(|error| tracing::warn!(%error, "market guide seat catalog failed"))
    .ok();
    Ok(guide)
}

async fn client_part(state: &ServerState) -> Result<ClientGuide, AppError> {
    Ok(client_guide(
        &crate::online_client_market::public_listings_value(state).await?,
    ))
}

/// The product family of a model, by the part after its last slash. Custom
/// suppliers can resell the same model names, so the supplier never decides.
pub(crate) fn model_family(model: &str) -> Option<&'static str> {
    let leaf = model.rsplit_once('/').map_or(model, |(_, leaf)| leaf);
    if leaf.starts_with("claude-") {
        Some("anthropic")
    } else if leaf.starts_with("gpt-")
        || leaf.starts_with("codex-")
        || leaf
            .as_bytes()
            .get(1)
            .is_some_and(|digit| leaf.as_bytes()[0] == b'o' && digit.is_ascii_digit())
    {
        Some("openai")
    } else if leaf.starts_with("gemini-") {
        Some("google")
    } else if leaf.starts_with("grok-") {
        Some("xai")
    } else {
        None
    }
}

/// The list price of the cheapest offer. As in the Share shop, offers with a
/// usage finding compare by their actual price and only among themselves.
fn token_lowest<'a>(rows: impl Iterator<Item = &'a Value>) -> Option<(&'a Value, i64)> {
    rows.filter_map(|row| {
        let ppm = row["coefficientPpm"].as_i64()?;
        Some((row, ppm))
    })
    .min_by_key(|&(row, ppm)| (actual(row, ppm), ppm))
}

/// Sorts what has a usage finding after everything else, then by actual price.
fn actual(row: &Value, price: i64) -> (bool, i64) {
    let burn = row["burnMilli"].as_i64();
    (burn.is_some(), price * burn.unwrap_or(1000))
}

/// "Which is cheaper" compares list prices for the same use, which an offer
/// with a usage finding does not give.
fn comparable(row: &Value) -> bool {
    row["burnMilli"].is_null()
}

fn token_guide(catalog: &Value) -> TokenGuide {
    use crate::token_market::routes::Api;
    let open =
        catalog["enabled"].as_bool() == Some(true) && catalog["open"].as_bool() == Some(true);
    let mut names = BTreeSet::new();
    let mut apps = BTreeSet::new();
    let mut rows = Vec::new();
    let mut by_family: BTreeMap<&'static str, Vec<&Value>> = BTreeMap::new();
    for row in catalog["models"].as_array().into_iter().flatten() {
        if row["available"].as_i64().unwrap_or(0) <= 0 {
            continue;
        }
        if !row["price"].is_null()
            && let Some(api) = Api::ALL.into_iter().find(|api| row["api"] == api.id())
        {
            apps.insert(api.app());
        }
        rows.push(row);
        let Some(model) = row["model"].as_str() else {
            continue;
        };
        names.insert(model.to_owned());
        if let Some(family) = model_family(model).filter(|_| comparable(row)) {
            by_family.entry(family).or_default().push(row);
        }
    }
    let lowest_ppm = token_lowest(rows.iter().copied()).map(|(_, ppm)| ppm);
    let trial = token_lowest(rows.into_iter().filter(|row| {
        row["trialAvailable"] == true && row["model"].is_string() && row["supplier"].is_string()
    }))
    .map(|(row, _)| json!({"model": row["model"], "supplier": row["supplier"]}));
    let families = by_family
        .into_iter()
        .filter_map(|(family, rows)| Some((family, token_lowest(rows.into_iter())?.1)))
        .collect();
    if !open {
        return TokenGuide {
            open,
            ..TokenGuide::default()
        };
    }
    TokenGuide {
        open,
        apps,
        models: names.len(),
        lowest_ppm,
        trial,
        families,
    }
}

fn monthly_price_cents(item: &Value) -> Option<i64> {
    item["monthlyUnits"]
        .as_str()
        .and_then(|units| units.parse::<i64>().ok())
        .map(crate::share_daily::monthly_units_to_cents)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SharePrice {
    pub cents: i64,
    steady: bool,
}

/// The shop's lowest price, among the offers it may be taken from.
pub(crate) fn lowest(items: &[&Value]) -> Option<SharePrice> {
    let (cohort, steady) = crate::share_daily::views::comparable(items);
    cohort
        .iter()
        .filter_map(|item| {
            let cents = monthly_price_cents(item)?;
            Some((actual(item, cents), cents))
        })
        .min()
        .map(|(_, cents)| SharePrice { cents, steady })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ShareTier {
    offers: usize,
    lowest: Option<SharePrice>,
    families: BTreeMap<String, Option<SharePrice>>,
}

fn share_tier(catalog: &Value) -> ShareTier {
    let mut buyable = Vec::new();
    let mut families: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for item in catalog["items"].as_array().into_iter().flatten() {
        if item["whole"].as_bool() == Some(true) || !item["blockedReason"].is_null() {
            continue;
        }
        buyable.push(item);
        let family = crate::market_alerts::worker::share_item_family(item);
        if !family.is_empty() && comparable(item) {
            families.entry(family.to_owned()).or_default().push(item);
        }
    }
    ShareTier {
        offers: buyable.len(),
        lowest: lowest(&buyable),
        families: families
            .into_iter()
            .map(|(family, items)| (family, lowest(&items)))
            .collect(),
    }
}

async fn share_stock(
    catalog: &Value,
    shares: &BTreeMap<String, String>,
    seats: impl Future<Output = Result<Value, AppError>>,
) -> Result<ShareStock, AppError> {
    if catalog["policy"]["salesEnabled"] == true {
        Ok(share_cards(catalog, shares))
    } else {
        Ok(seat_stock(&seats.await?, catalog["rentalsPaused"] == true))
    }
}

/// What each Share's card on the home page quotes: its smallest order,
/// independent of the $30 floor.
fn share_cards(catalog: &Value, shares: &BTreeMap<String, String>) -> ShareStock {
    let mut stock = ShareStock::default();
    if catalog["policy"]["salesEnabled"] != true {
        return stock;
    }
    for item in catalog["items"].as_array().into_iter().flatten() {
        let Some(share) = item["id"].as_str().and_then(|id| shares.get(id)) else {
            continue;
        };
        if catalog["rentalsPaused"] != true
            && let Some(card) = share_card(item, share)
        {
            stock.items.push(card);
            stock.apps.extend(market_app(&item["appType"]));
        } else {
            stock.listed.insert(share.clone());
        }
    }
    stock
}

fn market_app(value: &Value) -> Option<&'static str> {
    ["claude", "codex", "gemini"]
        .into_iter()
        .find(|&app| value == app)
}

fn seat_stock(catalog: &Value, paused: bool) -> ShareStock {
    let mut stock = ShareStock::default();
    for listing in catalog["listings"].as_array().into_iter().flatten() {
        let rentable = listing["seats"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|seat| {
                seat["publiclyAvailable"] == true && seat["sellerApprovalRequired"] != true
            });
        if rentable && !paused {
            stock.apps.extend(
                listing["supportedApps"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(market_app),
            );
        } else if let Some(id) = listing["shareId"].as_str() {
            stock.listed.insert(id.to_owned());
        }
    }
    stock
}

fn smallest_order(item: &Value) -> Option<(i64, bool)> {
    let amounts = crate::share_daily::views::catalog_choices(item)?;
    Some((*amounts.last()?, amounts.len() > 1))
}

fn share_card(item: &Value, share: &str) -> Option<Value> {
    let id = item["id"].as_str()?;
    let (daily, more) = smallest_order(item)?;
    let cents = crate::share_daily::monthly_price_cents(daily, item["rateMilli"].as_i64()?);
    Some(json!({
        "shareId": share, "offerId": id,
        "dailyUsd": daily, "monthlyCents": cents, "more": more,
        "whole": item["whole"], "trial": item["trial"],
    }))
}

fn share_trial(catalog: &Value) -> Option<Value> {
    if catalog["rentalsPaused"] == true {
        return None;
    }
    let micros = catalog["policy"]["trialUsdMicros"].as_i64()?;
    let mut count = 0;
    let (_, id, daily) = catalog["items"]
        .as_array()?
        .iter()
        .filter(|item| item["trial"] == true && item["whole"] != true)
        .filter_map(|item| {
            let (daily, _) = smallest_order(item)?;
            let price = actual(item, item["rateMilli"].as_i64()?);
            Some((price, item["id"].as_str()?, daily))
        })
        .inspect(|_| count += 1)
        .min_by_key(|row| row.0)?;
    Some(json!({"offerId": id, "dailyUsd": daily, "usdMicros": micros, "count": count}))
}

fn share_guide_from_catalogs(catalogs: &BTreeMap<i64, Value>) -> ShareGuide {
    let mut guide = ShareGuide::default();
    for daily in DAILY_TIERS {
        let Some(catalog) = catalogs.get(&daily) else {
            continue;
        };
        let tier = share_tier(catalog);
        if daily == 30 {
            guide.open = catalog["policy"]["salesEnabled"].as_bool() == Some(true);
            if guide.open {
                guide.trial = share_trial(catalog);
                guide.rates = plans::share_rates(catalog);
            }
            guide.offers = tier.offers;
            guide.from30 = tier.lowest.map(|price| price.cents);
            guide.steady30 = tier.lowest.map(|price| price.steady);
        }
        for (family, price) in tier.families {
            guide
                .families
                .entry(family)
                .or_default()
                .insert(daily, price);
        }
    }
    guide
}

fn client_guide(value: &Value) -> ClientGuide {
    let stock = value["listings"]
        .as_array()
        .map(|listings| crate::online_client_market::rental_stock(listings.iter()))
        .unwrap_or_default();
    ClientGuide {
        available: stock.available,
        from_cents: stock.from_cents,
        approval: stock.approval,
    }
}

fn share_prices_json(prices: &BTreeMap<i64, Option<SharePrice>>) -> Value {
    let mut out = serde_json::Map::new();
    for daily in DAILY_TIERS {
        let price = prices.get(&daily).copied().flatten();
        out.insert(
            daily.to_string(),
            price.map_or(Value::Null, |price| json!(price.cents)),
        );
    }
    Value::Object(out)
}

fn share_steady_json(prices: &BTreeMap<i64, Option<SharePrice>>) -> Value {
    let mut out = serde_json::Map::new();
    for daily in DAILY_TIERS {
        let price = prices.get(&daily).copied().flatten();
        out.insert(
            daily.to_string(),
            price.map_or(Value::Null, |price| json!(price.steady)),
        );
    }
    Value::Object(out)
}

fn comparison_families(token: &TokenGuide, share: &ShareGuide) -> Vec<Value> {
    if !token.open || !share.open {
        return Vec::new();
    }
    token
        .families
        .iter()
        .filter_map(|(key, token_ppm)| {
            let prices = share.families.get(*key)?;
            if !prices.values().any(Option::is_some) {
                return None;
            }
            Some(json!({
                "key": key,
                "tokenPpm": token_ppm,
                "share": share_prices_json(prices),
                "steady": share_steady_json(prices),
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_models_are_classified_by_the_name_after_the_last_slash() {
        for (model, family) in [
            ("claude-sonnet-4", Some("anthropic")),
            ("bedrock/claude-opus-4.1", Some("anthropic")),
            ("gpt-6.3-astra", Some("openai")),
            ("openai/gpt-5", Some("openai")),
            ("codex-mini-latest", Some("openai")),
            ("o3", Some("openai")),
            ("azure/o12-mini", Some("openai")),
            ("gemini-3-pro", Some("google")),
            ("grok-4", Some("xai")),
            ("router/moonshot-k2", None),
            ("openai", None),
            ("o-pro", None),
        ] {
            assert_eq!(model_family(model), family, "{model}");
        }
    }

    #[test]
    fn token_summary_counts_distinct_available_models_and_family_floors() {
        let guide = token_guide(&json!({
            "enabled": true,
            "open": true,
            "models": [
                {"model": "gpt-6.3-astra", "coefficientPpm": 100000, "available": 2},
                {"model": "gpt-6.3-astra", "coefficientPpm": 90000, "available": 1},
                {"model": "claude-sonnet-4", "coefficientPpm": 200000, "available": 0},
                {"model": "grok-4", "coefficientPpm": 150000, "available": 1},
                {"model": "moonshot-k2", "coefficientPpm": 50000, "available": 1}
            ]
        }));
        assert_eq!(guide.models, 3);
        assert_eq!(guide.lowest_ppm, Some(50000));
        assert_eq!(guide.families.get("openai"), Some(&90000));
        assert_eq!(guide.families.get("xai"), Some(&150000));
        assert!(!guide.families.contains_key("anthropic"));
    }

    #[test]
    fn token_apps_use_only_priced_in_stock_endpoints_while_open() {
        let mut catalog = json!({"enabled": true, "open": true, "models": [
            {"api":"gemini","available":1,"price":{}},
            {"api":"chat","available":2,"price":{}},
            {"api":"messages","available":1,"price":{}},
            {"api":"responses","available":1,"price":{}},
            {"api":"unknown","available":1,"price":{}}
        ]});
        let apps = |c: &Value| token_guide(c).json()["apps"].clone();
        assert_eq!(apps(&catalog), json!(["claude", "codex", "gemini"]));
        for field in ["enabled", "open"] {
            catalog[field] = json!(false);
            assert_eq!(apps(&catalog), json!([]));
            catalog[field] = json!(true);
        }
        catalog["models"][0]["available"] = json!(0);
        catalog["models"][2]["price"] = Value::Null;
        for i in [1, 3] {
            catalog["models"][i]["price"] = Value::Null;
            assert_eq!(apps(&catalog), json!(["codex"]));
            catalog["models"][i]["price"] = json!({});
        }
        catalog["models"][1]["price"] = Value::Null;
        catalog["models"][3]["available"] = json!(0);
        assert_eq!(apps(&catalog), json!([]));
    }

    #[test]
    fn token_trial_requires_an_open_market_and_an_available_trial_supplier() {
        let mut catalog = json!({"enabled": true, "open": true, "models": [
            {"model":"a", "supplier":"paid", "available":1, "coefficientPpm":10, "trialAvailable":false},
            {"model":"a", "supplier":"full", "available":0, "coefficientPpm":20, "trialAvailable":true}
        ]});
        let trial = |c: &Value| token_guide(c).json()["trial"].clone();
        assert_eq!(trial(&catalog), Value::Null);
        let row = |supplier: &str, ppm: i64, burn: Option<i64>| {
            json!({
                "model":"a", "supplier":supplier, "available":1, "coefficientPpm":ppm,
                "trialAvailable":true, "burnMilli":burn
            })
        };
        let rows = catalog["models"].as_array_mut().unwrap();
        rows.extend([row("high", 30, Some(4000)), row("low", 50, Some(1200))]);
        assert_eq!(trial(&catalog)["supplier"], "low");
        catalog["models"]
            .as_array_mut()
            .unwrap()
            .extend([row("other", 100, None), row("best", 90, None)]);
        assert_eq!(trial(&catalog), json!({"model":"a", "supplier":"best"}));
        for field in ["open", "enabled"] {
            catalog[field] = json!(false);
            assert_eq!(trial(&catalog), Value::Null);
            catalog[field] = json!(true);
        }
    }

    #[test]
    fn a_closed_token_market_has_no_models_floor_or_comparison_families() {
        let guide = token_guide(&json!({
            "enabled": false,
            "open": true,
            "models": [
                {"model": "gpt-6.3-astra", "coefficientPpm": 100000, "available": 2},
                {"model": "grok-4", "coefficientPpm": 150000, "available": 1}
            ]
        }));
        assert!(!guide.open);
        assert_eq!(guide.models, 0);
        assert_eq!(guide.lowest_ppm, None);
        assert!(guide.families.is_empty());
    }

    #[test]
    fn a_usage_finding_never_sets_the_lowest_price_while_another_offer_has_none() {
        let row = |model: &str, ppm: i64, burn: Option<i64>| json!({"model": model, "coefficientPpm": ppm, "available": 1, "burnMilli": burn});
        let guide = |models: Vec<Value>| {
            token_guide(&json!({"enabled": true, "open": true, "models": models}))
        };
        let got = guide(vec![
            row("gpt-6.3-astra", 20_000, Some(1100)),
            row("gpt-6.3-astra", 90_000, None),
            row("grok-4", 30_000, Some(4000)),
            row("grok-4", 50_000, Some(1200)),
        ]);
        assert_eq!(got.models, 2);
        assert_eq!(got.lowest_ppm, Some(90_000));
        assert_eq!(got.families["openai"], 90_000);
        // Only findings in this family: nothing to compare with Share.
        assert_eq!(got.families.get("xai"), None);
        // Only findings: the cheapest in actual price, 0.6.
        let all = guide(vec![
            row("grok-4", 30_000, Some(4000)),
            row("grok-4", 50_000, Some(1200)),
        ]);
        assert_eq!(all.lowest_ppm, Some(50_000));

        let mut cheap = share_item("openai", 1_000, true, None, false);
        cheap["burnMilli"] = json!(5000);
        let honest = share_item("openai", 3_000, true, None, false);
        let down = share_item("openai", 2_000, false, None, false);
        let low = |items: Vec<Value>| {
            let price = share_tier(&share_catalog(true, items)).lowest.unwrap();
            (price.cents, price.steady)
        };
        assert_eq!(
            low(vec![cheap.clone(), honest, down.clone()]),
            (3_000, true)
        );
        assert_eq!(low(vec![cheap.clone(), down]), (2_000, false));
        let mut less = share_item("openai", 2_000, true, None, false);
        less["burnMilli"] = json!(1500);
        assert_eq!(low(vec![cheap.clone(), less]), (2_000, true));
        assert_eq!(low(vec![cheap.clone()]), (1_000, true));
        assert!(
            share_tier(&share_catalog(true, vec![cheap]))
                .families
                .is_empty()
        );
    }

    fn share_item(
        family: &str,
        monthly_cents: i64,
        steady: bool,
        blocked: Option<&str>,
        whole: bool,
    ) -> Value {
        json!({
            "providerIdentity": {"category": family},
            "providerType": "raw_provider",
            "monthlyUnits": (monthly_cents * 86_400).to_string(),
            "steady": steady,
            "blockedReason": blocked,
            "whole": whole,
        })
    }

    fn share_catalog(open: bool, items: Vec<Value>) -> Value {
        json!({"policy": {"salesEnabled": open}, "items": items})
    }

    fn daily_item(min: i64, left: i64, blocked: Option<&str>) -> Value {
        json!({
            "id": "offer-a", "whole": false, "trial": true,
            "minDailyUsd": min, "availableDailyUsd": left, "blockedReason": blocked,
            "rateMilli": 28, "monthlyUnits": "217728000", "steady": true,
            "providerIdentity": {"category": "openai"},
        })
    }

    fn cards(catalog: &Value) -> Vec<Value> {
        let shares = ["a", "b", "c"].map(|n| (format!("offer-{n}"), format!("share-{n}")));
        share_cards(catalog, &shares.into()).items
    }

    #[test]
    fn share_stock_uses_card_choices_and_only_lists_blocked_public_ids() {
        let mut shares = BTreeMap::new();
        let mut items = Vec::new();
        for (id, app, reason) in [
            ("a", "gemini", Some("not_enough")),
            ("b", "claude", None),
            ("c", "claude", None),
            ("d", "codex", Some("sold_out")),
            ("e", "codex", Some("buyers_full")),
            ("f", "codex", Some("not_for_you")),
            ("g", "codex", Some("maintenance")),
        ] {
            let mut item = daily_item(15, 15, reason);
            item["id"] = json!(id);
            item["appType"] = json!(app);
            items.push(item);
            shares.insert(id.to_owned(), format!("share-{id}"));
        }
        shares.insert("hidden".into(), "unlisted".into());
        let guide = ShareGuide {
            stock: Some(share_cards(&share_catalog(true, items), &shares)),
            ..Default::default()
        }
        .json();
        assert_eq!(guide["items"].as_array().unwrap().len(), 3);
        assert_eq!(guide["apps"], json!(["claude", "gemini"]));
        assert_eq!(
            guide["listed"],
            json!(["share-d", "share-e", "share-f", "share-g"])
        );
    }

    #[tokio::test]
    async fn a_rental_pause_leaves_listings_but_nothing_to_buy_or_try() {
        let shares = BTreeMap::from([("a".to_owned(), "share-a".to_owned())]);
        let mut item = daily_item(15, 90, None);
        item["id"] = json!("a");
        item["appType"] = json!("codex");
        let seats = json!({"listings":[{"shareId":"share-a","supportedApps":["codex"],"seats":[{"publiclyAvailable":true}]}]});
        for open in [true, false] {
            let mut catalog = share_catalog(open, vec![item.clone()]);
            catalog["policy"]["trialUsdMicros"] = json!(1_000_000);
            for paused in [false, true] {
                catalog["rentalsPaused"] = json!(paused);
                let seats = async { Ok(seats.clone()) };
                let stock = share_stock(&catalog, &shares, seats).await.unwrap();
                assert_eq!(stock.items.is_empty(), paused || !open);
                assert_eq!(stock.apps.is_empty(), paused);
                assert_eq!(stock.listed.contains("share-a"), paused);
                assert_eq!(share_trial(&catalog).is_none(), paused);
            }
        }
    }

    #[tokio::test]
    async fn only_the_seat_shop_counts_publicly_rentable_seats() {
        let seats = async {
            Ok(json!({"listings":[
                {"shareId":"a","supportedApps":["gemini","codex"],"seats":[{"publiclyAvailable":false},{"publiclyAvailable":true}]},
                {"shareId":"b","supportedApps":["claude"],"seats":[{"publiclyAvailable":false}]},
                {"shareId":"c","supportedApps":["claude"],"seats":[{"publiclyAvailable":true,"sellerApprovalRequired":true}]}
            ]}))
        };
        let shares = BTreeMap::new();
        let stock = share_stock(&share_catalog(false, vec![]), &shares, seats)
            .await
            .unwrap();
        assert_eq!(json!(stock.apps), json!(["codex", "gemini"]));
        assert_eq!(json!(stock.listed), json!(["b", "c"]));
        assert!(stock.items.is_empty());
        let daily = share_stock(&share_catalog(true, vec![]), &shares, async {
            panic!("daily sales must skip the seat shop")
        })
        .await
        .unwrap();
        assert_eq!(daily, ShareStock::default());
    }

    #[test]
    fn seller_profiles_do_not_change_the_share_guide_or_home_cards() {
        let page = share_catalog(true, vec![daily_item(30, 120, None)]);
        let mut named = page.clone();
        named["items"][0]["sellerProfile"] =
            json!({"id":"mp_a","displayName":"Maple","official":false,"rankPosition":1});
        assert_eq!(cards(&page), cards(&named));
        assert_eq!(
            share_guide_from_catalogs(&BTreeMap::from([(30, page)])),
            share_guide_from_catalogs(&BTreeMap::from([(30, named)]))
        );
    }

    #[test]
    fn share_trial_counts_only_available_daily_offers_and_uses_policy_and_actual_rate() {
        let trial = |open, items| {
            let mut catalog = share_catalog(open, items);
            catalog["policy"]["trialUsdMicros"] = json!(1_250_000);
            share_guide_from_catalogs(&[(30, catalog)].into()).json()["trial"].clone()
        };
        let mut whole = daily_item(15, 90, None);
        whole["whole"] = json!(true);
        whole["totalDailyUsd"] = json!(90);
        let mut paid = daily_item(15, 90, None);
        paid["trial"] = json!(false);
        let mut items = vec![
            whole,
            paid,
            daily_item(15, 90, Some("sold_out")),
            daily_item(15, 90, Some("not_for_you")),
            daily_item(15, 0, Some("not_enough")),
        ];
        assert_eq!(trial(true, items.clone()), Value::Null);
        let row = |id: &str, rate: i64, burn: Option<i64>| {
            let mut item = daily_item(20, 90, None);
            item["id"] = json!(id);
            item["rateMilli"] = json!(rate);
            item["burnMilli"] = json!(burn);
            item
        };
        items.extend([row("high", 10, Some(5000)), row("low", 20, Some(1500))]);
        assert_eq!(trial(true, items.clone())["offerId"], "low");
        items.extend([row("other", 60, None), row("best", 40, None)]);
        assert_eq!(
            trial(true, items.clone()),
            json!({
                "offerId":"best", "dailyUsd":20, "usdMicros":1_250_000, "count":4
            })
        );
        assert_eq!(trial(false, items), Value::Null);
    }

    #[test]
    fn two_hours_offline_leaves_a_listing_but_no_shop_provider_or_cross_site_stock() {
        use crate::share_daily::{
            supply,
            tests::{T, market},
            views,
        };
        let (c, id) = market();
        let shares = views::offer_shares(&c).unwrap();
        for (ts, count) in [(T, 1), (T + 2 * 3_600_000, 0)] {
            let catalog = views::catalog(&c, None, 30, None, ts).unwrap();
            let item = &catalog["items"][0];
            assert_eq!(item["id"], id);
            assert_eq!(item["blockedReason"] == "share_offline", count == 0);
            assert_eq!(share_tier(&catalog).offers, count);
            assert_eq!(share_cards(&catalog, &shares).items.len(), count);
            for detail in [true, false] {
                let offers = supply::for_seller(&c, "seller", ts, detail).unwrap();
                assert_eq!(offers.len(), 1);
                assert_eq!(offers[0].available, count == 1);
            }
        }
    }

    #[test]
    fn share_cards_use_the_smallest_order_even_when_thirty_is_refused() {
        for (min, left, reason, daily, more, cents) in [
            (30, 40, Some("remainder"), 40, false, 3360),
            (20, 125, None, 20, true, 1680),
            (15, 15, Some("not_enough"), 15, false, 1260),
            (40, 100, Some("below_minimum"), 40, true, 3360),
            (30, 30, None, 30, false, 2520),
        ] {
            let catalog = share_catalog(true, vec![daily_item(min, left, reason)]);
            assert_eq!(
                Value::from(cards(&catalog)),
                json!([{
                    "shareId": "share-a", "offerId": "offer-a", "dailyUsd": daily,
                    "monthlyCents": cents, "more": more, "whole": false, "trial": true,
                }]),
                "min {min}, left {left}"
            );
        }
    }

    #[test]
    fn share_cards_skip_closed_sales_and_every_non_amount_refusal() {
        let blocked = [
            "sold_out",
            "buyers_full",
            "not_for_you",
            "maintenance",
            "quota_blocked",
            "unknown",
        ]
        .map(|reason| daily_item(20, 125, Some(reason)));
        for catalog in [
            share_catalog(true, blocked.into()),
            share_catalog(false, vec![daily_item(20, 125, None)]),
        ] {
            assert!(cards(&catalog).is_empty());
        }
    }

    #[test]
    fn share_cards_match_catalog_units_and_skip_offers_without_a_share() {
        let whole = json!({
            "id": "offer-b", "whole": true, "trial": false,
            "totalDailyUsd": 10, "rateMilli": 150, "monthlyUnits": "388800000",
            "blockedReason": null,
        });
        let regular = daily_item(30, 90, None);
        let mut other = daily_item(30, 40, Some("remainder"));
        other["id"] = json!("offer-c");
        let mut unknown = regular.clone();
        unknown["id"] = json!("offer-gone");
        let catalog = share_catalog(true, vec![regular.clone(), whole.clone(), other, unknown]);
        let items = cards(&catalog);
        assert_eq!(items.len(), 3);
        for (card, catalog) in items.iter().zip([regular, whole]) {
            assert_eq!(card["monthlyCents"], monthly_price_cents(&catalog).unwrap());
        }
        assert_eq!(
            items[1],
            json!({
                "shareId": "share-b", "offerId": "offer-b", "dailyUsd": 10,
                "monthlyCents": 4500, "more": false, "whole": true, "trial": false,
            })
        );
    }

    #[test]
    fn share_lowest_price_uses_steady_offers_before_unsteady_ones() {
        let tier = share_tier(&share_catalog(
            true,
            vec![
                share_item("openai", 3_000, true, None, false),
                share_item("openai", 1_980, false, None, false),
                share_item("openai", 1_000, true, Some("sold_out"), false),
                share_item("openai", 900, true, None, true),
            ],
        ));
        assert_eq!(tier.offers, 2);
        assert_eq!(
            tier.lowest,
            Some(SharePrice {
                cents: 3_000,
                steady: true
            })
        );
        assert_eq!(
            tier.families.get("openai"),
            Some(&Some(SharePrice {
                cents: 3_000,
                steady: true
            }))
        );

        let unsteady = share_tier(&share_catalog(
            true,
            vec![share_item("openai", 1_980, false, None, false)],
        ));
        assert_eq!(
            unsteady.lowest,
            Some(SharePrice {
                cents: 1_980,
                steady: false
            })
        );
    }

    #[test]
    fn a_custom_source_sets_the_overall_floor_but_no_family_floor() {
        let tier = share_tier(&share_catalog(
            true,
            vec![
                share_item("openai", 3_000, true, None, false),
                share_item("custom", 900, true, None, false),
            ],
        ));
        assert_eq!(tier.lowest.unwrap().cents, 900);
        assert_eq!(tier.families["openai"].unwrap().cents, 3_000);
    }

    #[test]
    fn share_guide_collects_all_four_daily_tiers() {
        let catalogs = BTreeMap::from([
            (
                15,
                share_catalog(true, vec![share_item("openai", 1_500, true, None, false)]),
            ),
            (
                30,
                share_catalog(
                    true,
                    vec![
                        share_item("openai", 2_520, true, None, false),
                        share_item("openai", 3_000, true, None, false),
                    ],
                ),
            ),
            (
                60,
                share_catalog(true, vec![share_item("openai", 5_040, true, None, false)]),
            ),
            (
                120,
                share_catalog(true, vec![share_item("openai", 10_080, true, None, false)]),
            ),
        ]);
        let guide = share_guide_from_catalogs(&catalogs);
        assert!(guide.open);
        assert_eq!(guide.offers, 2);
        assert_eq!(guide.from30, Some(2_520));
        assert_eq!(guide.steady30, Some(true));
        let prices = guide.families.get("openai").unwrap();
        for (daily, cents) in [(15, 1_500), (30, 2_520), (60, 5_040), (120, 10_080)] {
            assert_eq!(
                prices.get(&daily),
                Some(&Some(SharePrice {
                    cents,
                    steady: true
                })),
                "daily {daily}"
            );
        }
    }

    #[test]
    fn share_guide_reports_empty_stock_and_a_closed_market_without_prices() {
        let empty = || {
            DAILY_TIERS
                .into_iter()
                .map(|daily| (daily, share_catalog(true, Vec::new())))
                .collect::<BTreeMap<_, _>>()
        };
        let out = share_guide_from_catalogs(&empty());
        assert!(out.open);
        assert_eq!(out.offers, 0);
        assert_eq!(out.from30, None);
        assert!(out.families.is_empty());

        let closed = DAILY_TIERS
            .into_iter()
            .map(|daily| (daily, share_catalog(false, Vec::new())))
            .collect::<BTreeMap<_, _>>();
        let out = share_guide_from_catalogs(&closed);
        assert!(!out.open);
        assert_eq!(out.offers, 0);
        assert_eq!(out.from30, None);
    }

    fn client_row(action: &str, access: &str, cents: i64) -> Value {
        json!({
            "owned": false,
            "buyerAction": action,
            "accessPolicy": access,
            "cyclePriceMinor": cents,
        })
    }

    #[test]
    fn client_public_login_rows_count_as_stock_and_direct_stock_sets_the_floor() {
        let approval = client_row("login", "approval", 500);
        let direct = client_row("login", "open", 900);
        let guide = client_guide(&json!({"listings": [approval.clone(), direct]}));
        assert_eq!(guide.available, 2);
        assert_eq!(guide.from_cents, Some(900));
        assert!(!guide.approval);

        let guide = client_guide(&json!({"listings": [approval]}));
        assert_eq!(guide.available, 1);
        assert_eq!(guide.from_cents, Some(500));
        assert!(guide.approval);

        let blocked = json!({
            "owned": false,
            "buyerAction": "request_access",
            "buyerBlockReason": "approval_pending",
            "accessPolicy": "approval",
            "cyclePriceMinor": 400,
        });
        let guide = client_guide(&json!({"listings": [blocked]}));
        assert_eq!(guide, ClientGuide::default());
    }

    #[test]
    fn comparison_rows_require_stock_on_both_sides_and_carry_all_tiers() {
        let token = token_guide(&json!({
            "enabled": true,
            "open": true,
            "models": [
                {"model": "gpt-6.3-astra", "coefficientPpm": 100000, "available": 1},
                {"model": "grok-4", "coefficientPpm": 100000, "available": 1}
            ]
        }));
        let catalogs = DAILY_TIERS
            .into_iter()
            .map(|daily| {
                (
                    daily,
                    share_catalog(true, vec![share_item("openai", 2_520, true, None, false)]),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let share = share_guide_from_catalogs(&catalogs);
        let rows = comparison_families(&token, &share);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["key"], "openai");
        assert_eq!(rows[0]["tokenPpm"], 100000);
        assert_eq!(rows[0]["share"]["30"], 2_520);
        assert_eq!(rows[0]["share"]["15"], 2_520);
        assert_eq!(rows[0]["steady"]["15"], true);
    }

    #[test]
    fn comparison_rows_mark_whether_each_share_price_came_from_a_steady_offer() {
        let token = TokenGuide {
            open: true,
            families: BTreeMap::from([("openai", 100_000)]),
            ..TokenGuide::default()
        };
        let catalogs = BTreeMap::from([
            (
                15,
                share_catalog(true, vec![share_item("openai", 1_500, true, None, false)]),
            ),
            (
                30,
                share_catalog(true, vec![share_item("openai", 2_520, false, None, false)]),
            ),
        ]);
        let share = share_guide_from_catalogs(&catalogs);
        let rows = comparison_families(&token, &share);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["steady"]["15"], true);
        assert_eq!(rows[0]["steady"]["30"], false);
        assert_eq!(rows[0]["steady"]["60"], Value::Null);
    }
}
