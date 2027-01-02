//! What a buyer's API key may do: which suppliers and models, how much, and
//! until when.
use super::*;
use crate::{ServerState, market_finance_auth as auth};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::Datelike;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const BUSY: &str = "token_market_key_busy";
const MAX_KEYS: i64 = 20;
/// Ten million dollars, far below any overflow.
const MAX_LIMIT: i64 = 10_000_000 * 10 * billing::MINIMUM;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Period {
    Day,
    Month,
    Total,
}

impl Period {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Month => "month",
            Self::Total => "total",
        }
    }
    /// The UTC days that count now: the first one, and the first that will not.
    pub(super) fn window(self, now: i64) -> (i64, Option<i64>) {
        let today = now / DAY_MS;
        match self {
            Self::Day => (today, Some(today + 1)),
            Self::Month => (month(now, 0), Some(month(now, 1))),
            Self::Total => (0, None),
        }
    }
}

fn month(now: i64, later: u32) -> i64 {
    DateTime::from_timestamp_millis(now)
        .and_then(|d| d.date_naive().with_day(1))
        .and_then(|d| d.checked_add_months(chrono::Months::new(later)))
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map_or(0, |d| d.and_utc().timestamp_millis() / DAY_MS)
}

/// Suppliers a caller may buy from. `None` as a value allows every current
/// and future model of that supplier.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct Scope(BTreeMap<String, Option<BTreeSet<String>>>);

impl Scope {
    pub(super) fn supplier(id: String) -> Self {
        Self([(id, None)].into())
    }
    pub(super) fn selected(p: &supply::Product) -> Self {
        Self(p.sources.keys().map(|k| (k.clone(), None)).collect())
    }
    pub(super) fn allows(&self, supplier: &str, model: &str) -> bool {
        self.0
            .get(supplier)
            .is_some_and(|list| list.as_ref().is_none_or(|l| l.contains(model)))
    }
    /// The product as this caller may buy it: without the other suppliers.
    /// Everything after this point (price, supply, failover) follows.
    pub(super) fn narrow(this: Option<&Self>, mut p: supply::Product) -> Option<supply::Product> {
        if let Some(scope) = this {
            p.sources.retain(|id, _| scope.allows(id, &p.model));
        }
        (!p.sources.is_empty()).then_some(p)
    }
}

/// The part of a key its owner edits.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Rules {
    pub label: String,
    #[serde(default)]
    pub allow_web_search: Option<bool>,
    /// `None` allows every current and future supplier and model.
    pub scope: Option<Scope>,
    // An old editor can omit this field. Only an explicit null clears
    // an existing cap. A missing cap on a new key remains unrestricted.
    #[serde(default, deserialize_with = "present")]
    pub max_coefficient_ppm: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    pub fallback_model: Option<Option<String>>,
    pub limit_units: Option<i64>,
    pub limit_period: Period,
    pub expires_ms: Option<i64>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

impl Rules {
    pub fn cap(&self) -> Option<i64> {
        self.max_coefficient_ppm.flatten()
    }

    pub fn fallback(&self) -> Option<&str> {
        self.fallback_model.as_ref()?.as_deref()
    }

    /// `old` keeps values that were valid when saved: a retired model or a
    /// date that has passed must not block an unrelated edit.
    fn check(&mut self, c: &Connection, old: Option<&Rules>, now: i64) -> Result<()> {
        self.label = self.label.trim().to_owned();
        if self.label.is_empty() || self.label.chars().count() > 80 {
            return Err(invalid("a name of at most 80 characters is required"));
        }
        if self.fallback_model.is_none() {
            self.fallback_model = old.and_then(|r| r.fallback_model.clone());
        }
        let products = if self.scope.is_some() || self.fallback().is_some() {
            supply::products(c)?
        } else {
            Vec::new()
        };
        if let Some(model) = self.fallback() {
            match products.iter().find(|p| p.model == model && p.enabled) {
                Some(p)
                    if p.sources
                        .keys()
                        .any(|id| self.scope.as_ref().is_none_or(|s| s.allows(id, model))) => {}
                None if old.and_then(Rules::fallback) == Some(model) => {}
                _ => {
                    return Err(invalid(
                        "choose an enabled fallback model within this key's scope",
                    ));
                }
            }
        }
        if let Some(Scope(scope)) = &self.scope {
            let suppliers = supply::suppliers(c)?;
            let old = old.and_then(|o| o.scope.as_ref());
            let known = |id: &String, list: &Option<BTreeSet<String>>| match list {
                None => suppliers.contains_key(id) || old.is_some_and(|o| o.0.contains_key(id)),
                Some(list) => {
                    !list.is_empty()
                        && list.iter().all(|m| {
                            products
                                .iter()
                                .any(|p| &p.model == m && p.sources.contains_key(id))
                                || old.is_some_and(|o| o.allows(id, m))
                        })
                }
            };
            let size: usize = scope.values().flatten().map(BTreeSet::len).sum();
            if scope.is_empty()
                || scope.len() > 100
                || size > 500
                || !scope.iter().all(|(id, list)| known(id, list))
            {
                return Err(invalid(
                    "choose at least one supplier or model from the catalog",
                ));
            }
        }
        if self
            .limit_units
            .is_some_and(|n| !(billing::MINIMUM..=MAX_LIMIT).contains(&n))
        {
            return Err(invalid("a spending limit must be at least $0.10"));
        }
        if self.max_coefficient_ppm.is_none() {
            self.max_coefficient_ppm = Some(old.and_then(Rules::cap));
        }
        if self.cap().is_some_and(|v| !(1..=100_000_000).contains(&v)) {
            return Err(invalid(
                "the price cap must be between 0.0001% and 10000% of list price",
            ));
        }
        if self.expires_ms.is_some_and(|at| {
            old.and_then(|o| o.expires_ms) != Some(at) && !(now..=now + 3660 * DAY_MS).contains(&at)
        }) {
            return Err(invalid("the expiry must be a future date"));
        }
        Ok(())
    }
}

struct Key {
    rules: Rules,
    paused: bool,
    revision: i64,
}

fn load_tx(c: &Connection, buyer: Option<&str>, id: &str) -> Result<Key> {
    let row = c
        .batch_row(crate::db::By::Key,
            "SELECT label,scope_json,limit_units,limit_period,expires_ms,paused,revision,max_coefficient_ppm,allow_web_search,fallback_model,id FROM token_market_keys
            WHERE id IN (SELECT value FROM json_each(?1)) AND (?2 IS NULL OR buyer=?2) AND revoked_ms IS NULL",
            params![id, buyer],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_,Option<i64>>(7)?,r.get::<_,bool>(8)?,r.get::<_,Option<String>>(9)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("API key not found".into()))?;
    let (
        label,
        scope,
        limit_units,
        period,
        expires_ms,
        paused,
        revision,
        max_coefficient_ppm,
        allow_web_search,
        fallback_model,
    ) = row;
    Ok(Key {
        rules: Rules {
            label,
            max_coefficient_ppm: Some(max_coefficient_ppm),
            allow_web_search: Some(allow_web_search),
            fallback_model: Some(fallback_model),
            scope: scope.as_deref().map(decode).transpose()?,
            limit_units,
            limit_period: match period.as_str() {
                "day" => Period::Day,
                "month" => Period::Month,
                _ => Period::Total,
            },
            expires_ms,
        },
        paused,
        revision,
    })
}

fn refused(status: StatusCode, code: &'static str, message: &str, details: Value) -> AppError {
    AppError::Coded {
        status,
        code,
        message: message.into(),
        details,
    }
}

/// A paused or expired key still reads and stops the orders it started. It
/// is a known key, so this is not an authentication failure.
pub(super) fn usable_tx(c: &Connection, id: &str, now: i64) -> Result<Rules> {
    let key = load_tx(c, None, id)?;
    if key.paused {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "token_market_key_paused",
            "This API key is paused",
            json!({}),
        ));
    }
    if key.rules.expires_ms.is_some_and(|at| at <= now) {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "token_market_key_expired",
            "This API key has expired",
            json!({}),
        ));
    }
    Ok(key.rules)
}

/// Charges settled in the current period, without refunds.
pub(super) fn spent_tx(c: &Connection, id: &str, since: i64) -> Result<i64> {
    if let Some(sub) = overflow::subscription(c, id)? {
        return overflow::spent_tx(c, &sub, since, None);
    }
    Ok(c.batch_scalar(
        crate::db::By::Key,
        "SELECT coalesce(sum(gross),0) FROM token_market_daily
        WHERE audience='key' AND subject=?1 AND settlement_day>=?2",
        params![id, since],
    )?)
}

// A replacement reservation takes the place of its own order only. All
// other in-flight orders still count, including across a UTC reset.
fn held_tx(c: &Connection, buyer: &str, id: &str, replacing: Option<&str>) -> Result<(i64, i64)> {
    if let Some(sub) = overflow::subscription(c, id)? {
        return overflow::held_tx(c, &sub, buyer, replacing);
    }
    decode(&c.batch_scalar::<String>(
        crate::db::By::Key,
        "SELECT json_array(coalesce(sum(reserve_units),0),count(*) FILTER (WHERE reserve_units>0))
        FROM token_market_orders INDEXED BY token_market_orders_active
        WHERE buyer=?2 AND key_id=?1 AND settlement_seq IS NULL AND id IS NOT ?3",
        params![id, buyer, replacing],
    )?)
}

/// The product as this key may buy it.
pub(super) fn product(rules: &Rules, p: supply::Product) -> Result<supply::Product> {
    let model = p.model.clone();
    Scope::narrow(rules.scope.as_ref(), p).ok_or_else(|| {
        refused(
            StatusCode::FORBIDDEN,
            "token_market_model_not_allowed",
            "This API key cannot use this model",
            json!({"model":model}),
        )
    })
}

/// Decide whether this key may start one more request. A request that has
/// started always finishes and is charged in full, so the last ones can go
/// slightly over the limit; the seller never pays for that.
pub(super) fn admit_tx(
    c: &Connection,
    buyer: &str,
    id: &str,
    rules: &Rules,
    reserve: i64,
    now: i64,
    replacing: Option<&str>,
) -> Result<()> {
    let Some(limit) = rules.limit_units else {
        return Ok(());
    };
    let (since, until) = rules.limit_period.window(now);
    let spent = spent_tx(c, id, since)?;
    if spend::over_limit(spent, reserve, limit) {
        return Err(refused(
            StatusCode::PAYMENT_REQUIRED,
            "token_market_key_limit",
            "This request does not fit in what is left of the API key's spending limit",
            json!({"limitUnits":limit.to_string(),"spentUnits":spent.to_string(),
                "limitPeriod":rules.limit_period.name(),"resetsAtMs":until.map(|d|d*DAY_MS)}),
        ));
    }
    let (held, running) = held_tx(c, buyer, id, replacing)?;
    if spent.saturating_add(held).saturating_add(reserve) > limit {
        return Err(busy(running, false));
    }
    Ok(())
}

pub(super) fn busy(running: i64, zh: bool) -> AppError {
    let message = if zh {
        format!("这把 Key 的额度正被 {running} 个进行中的请求占用，请稍后重试。")
    } else if running == 1 {
        "1 running request is using this API key's remaining spending limit. Try again shortly."
            .into()
    } else {
        format!(
            "{running} running requests are using this API key's remaining spending limit. Try again shortly."
        )
    };
    AppError::Coded {
        status: StatusCode::TOO_MANY_REQUESTS,
        code: BUSY,
        message,
        details: json!({"runningOrders":running,"retryAfterSeconds":1}),
    }
}

pub(super) async fn list(State(state): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    let u = control::reader(&state, &h, false).await?;
    let network = supply::Snapshot::new(&state).await;
    state
        .store
        .clone()
        .read(move |c| {
            // Keep elapsed time and spending on the same side of a UTC reset.
            let ts = now();
            let capped: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM token_market_keys WHERE buyer=?1
        AND max_coefficient_ppm IS NOT NULL AND revoked_ms IS NULL AND NOT paused)",
                params![u.user_id],
                |r| r.get(0),
            )?;
            let prices = if capped {
                supply::price_book(c, &state.store, &network, ts, |_| true)?
            } else {
                Default::default()
            };
            Ok(Json(
                json!({"nowMs":ts, "items":rows(c, &u.user_id, ts, &prices)?, "limits":state.store.token_market_limits.as_ref()}),
            ))
        })
        .await
}

/// Require the explicit Router session bearer and check its origin. This
/// read requires no financial step-up, password or additional login.
pub(super) async fn reveal(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let key = atomic(&c, |c| {
        let ts = now();
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        overflow::require_personal(c, &id)?;
        state
            .store
            .token_market_keys
            .reveal_tx(c, &u.user_id, &id, ts)
    })?;
    Ok(Json(json!({"id":id,"key":key.as_ref().map(|s|s.as_str())})))
}

pub(super) fn recent_models(c: &Connection, id: &str, now: i64) -> Result<Vec<String>> {
    Ok(c.batch_rows(crate::db::By::Key,
        "SELECT model,key_id FROM token_market_orders INDEXED BY token_market_orders_key
         WHERE key_id IN (SELECT value FROM json_each(?1)) AND started_ms>=?2 AND settled_ms>=?3 AND status='success'
         GROUP BY key_id,model ORDER BY max(settlement_seq) DESC",
        params![id,now-8*DAY_MS,now-7*DAY_MS],|r|r.get(0))?)
}

/// A cheaper busy or cooling offer still fits. An empty scope or a model
/// with no available offer is not evidence that raising the cap would help.
pub(super) fn scoped_prices<'a>(
    prices: &'a supply::PriceBook,
    rules: &Rules,
) -> BTreeMap<String, &'a supply::Price> {
    let mut result = BTreeMap::new();
    for (model, offers) in prices {
        let low = offers
            .iter()
            .filter(|(id, price)| {
                rules.scope.as_ref().is_none_or(|s| s.allows(id, model))
                    && (price.ready || rules.cap().is_some_and(|cap| price.ppm <= cap))
            })
            .min_by_key(|(_, price)| (rules.cap().is_some_and(|cap| price.ppm > cap), price.cost))
            .map(|(_, price)| price);
        if let Some(low) = low {
            result.insert(model.clone(), low);
        }
    }
    result
}

fn price_status(
    c: &Connection,
    id: &str,
    rules: &Rules,
    prices: &supply::PriceBook,
    now: i64,
    row: &mut Value,
) -> Result<()> {
    let Some(cap) = rules.cap() else {
        return Ok(());
    };
    let rates = scoped_prices(prices, rules);
    if let Some(low) = rates
        .values()
        .min_by_key(|p| (p.ppm > cap, p.cost))
        .filter(|p| p.ppm > cap)
    {
        row["state"] = json!("price_blocked");
        row["lowestCoefficientPpm"] = json!(low.ppm);
    } else if rates.values().any(|p| p.ppm > cap) {
        let used = recent_models(c, id, now)?;
        let blocked: Vec<_> = used
            .iter()
            .filter_map(|model| {
                let price = rates.get(model)?;
                (price.ppm > cap).then_some((model, price))
            })
            .collect();
        // All recently used models are blocked, even if an untried one fits.
        if blocked.len() == used.len()
            && let Some((_, low)) = blocked.iter().min_by_key(|(_, p)| p.cost)
        {
            row["state"] = json!("price_blocked");
            row["lowestCoefficientPpm"] = json!(low.ppm);
        }
        row["moreBlockedModels"] = json!(blocked.len().saturating_sub(2));
        row["blockedModels"] = json!(
            blocked
                .iter()
                .take(2)
                .map(|(model, price)| json!({"model":model,"lowestCoefficientPpm":price.ppm}))
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}

pub(super) fn rows(
    c: &Connection,
    buyer: &str,
    now: i64,
    prices: &supply::PriceBook,
) -> Result<Vec<Value>> {
    let mut stmt = c.prepare(
        "SELECT k.id,k.suffix,k.created_ms,k.auth_version=u.auth_version,
            (SELECT max(started_ms) FROM token_market_orders o WHERE o.key_id=k.id)
        FROM token_market_keys k JOIN users u ON u.id=k.buyer
        WHERE k.buyer=?1 AND k.revoked_ms IS NULL ORDER BY k.created_ms DESC,k.id",
    )?;
    let found = stmt
        .query_map(params![buyer], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    if c.is_page() {
        c.page_keys(crate::db::By::Key, found.iter().map(|r| r.0.as_str()));
        let mut subs = Vec::new();
        for (id, ..) in &found {
            subs.extend(overflow::subscription(c, id)?);
        }
        c.page_keys(crate::db::By::Subscription, subs.iter().map(String::as_str));
    }
    found
        .into_iter()
        .map(|(id, suffix, created, current, used)| {
            let key = load_tx(c, Some(buyer), &id)?;
            let r = &key.rules;
            let (since, until) = r.limit_period.window(now);
            let spent = spent_tx(c, &id, since)?;
            let subscription = overflow::subscription(c, &id)?;
            let state = if !current {
                "invalid"
            } else if r.expires_ms.is_some_and(|at| at <= now) {
                "expired"
            } else if key.paused {
                "paused"
            } else if r
                .limit_units
                .is_some_and(|limit| spend::over_limit(spent, billing::MINIMUM, limit))
            {
                "exhausted"
            } else {
                "active"
            };
            let mut row = json!({"id":id,"suffix":suffix,"createdMs":created,"lastUsedMs":used,"state":state,
                "subscriptionId":subscription,"allowWebSearch":r.allow_web_search,"label":r.label,"maxCoefficientPpm":r.cap(),"fallbackModel":r.fallback(),"scope":r.scope,"limitUnits":r.limit_units.map(|n|n.to_string()),
                "limitPeriod":r.limit_period,"expiresMs":r.expires_ms,"paused":key.paused,"revision":key.revision,
                "spentUnits":spent.to_string(),"heldUnits":held_tx(c,buyer,&id,None)?.0.to_string(),
                "monthUnits":spent_tx(c,&id,month(now,0))?.to_string(),
                "periodStartMs":until.map(|_|since*DAY_MS),"resetsMs":until.map(|d|d*DAY_MS)});
            if state == "active" {
                price_status(c, &id, r, prices, now, &mut row)?;
            }
            Ok(row)
        })
        .collect()
}

fn secret() -> String {
    format!("tm_live_{}", hex::encode(rand::random::<[u8; 32]>()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NewKey {
    rules: Rules,
    accept_paid_third_party: bool,
}

pub(super) async fn create(
    State(state): State<ServerState>,
    h: HeaderMap,
    Json(new): Json<NewKey>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    require_consent(new.accept_paid_third_party)?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let (id, key) = atomic(&c, |c| {
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        create_tx(c, &state.store.token_market_keys, &u.user_id, new.rules, ts)
    })?;
    Ok(Json(json!({"id":id,"key":key})))
}

pub(super) fn require_consent(accepted: bool) -> Result<()> {
    if !accepted {
        return Err(invalid("paid third-party processing consent required"));
    }
    Ok(())
}

pub(super) fn create_tx(
    c: &Connection,
    vault: &KeyVault,
    buyer: &str,
    mut rules: Rules,
    now: i64,
) -> Result<(String, String)> {
    rules.check(c, None, now)?;
    let id = Uuid::new_v4().to_string();
    let key = secret();
    let changed = c.execute(
        "INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,
            scope_json,limit_units,limit_period,expires_ms,max_coefficient_ppm,allow_web_search,fallback_model)
        SELECT ?1,id,?3,?4,?5,auth_version,?6,?7,?8,?9,?10,?12,?13,?14 FROM users u
        WHERE id=?2 AND status='active' AND email_verified_at IS NOT NULL
        AND (SELECT count(*) FROM token_market_keys k WHERE k.buyer=u.id AND k.revoked_ms IS NULL)<?11",
        params![
            id,
            buyer,
            hash(&key),
            rules.label,
            &key[key.len() - 6..],
            now,
            rules.scope.as_ref().map(encode).transpose()?,
            rules.limit_units,
            rules.limit_period.name(),
            rules.expires_ms,
            MAX_KEYS, rules.cap(),rules.allow_web_search.unwrap_or(true),rules.fallback()
        ],
    )?;
    if changed != 1 {
        return Err(invalid(
            "verified account and at most twenty API keys required",
        ));
    }
    vault.save(c, buyer, &id, &key)?;
    audit(
        c,
        buyer,
        "create_paid_key",
        &id,
        json!({"consent":true,"maxCoefficientPpm":rules.cap(),"fallbackModel":rules.fallback()}),
        now,
    )?;
    Ok((id, key))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Edit {
    pub rules: Rules,
    pub paused: bool,
    pub revision: i64,
}

pub(super) async fn update(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    atomic(&c, |c| {
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        overflow::require_personal(c, &id)?;
        update_tx(c, &u.user_id, &id, edit, ts)
    })?;
    Ok(Json(json!({"ok":true})))
}

pub(super) fn update_tx(
    c: &Connection,
    buyer: &str,
    id: &str,
    mut edit: Edit,
    now: i64,
) -> Result<()> {
    let old = load_tx(c, Some(buyer), id)?;
    if old.revision != edit.revision {
        return Err(AppError::Conflict(
            "this API key changed elsewhere, refresh required".into(),
        ));
    }
    edit.rules.check(c, Some(&old.rules), now)?;
    let r = &edit.rules;
    if r.fallback().is_some() {
        overflow::require_personal(c, id)?;
    }
    c.execute(
        "UPDATE token_market_keys SET label=?2,scope_json=?3,limit_units=?4,limit_period=?5,
            expires_ms=?6,paused=?7,max_coefficient_ppm=?8,allow_web_search=coalesce(?9,allow_web_search),fallback_model=?10,revision=revision+1 WHERE id=?1",
        params![
            id,
            r.label,
            r.scope.as_ref().map(encode).transpose()?,
            r.limit_units,
            r.limit_period.name(),
            r.expires_ms,
            edit.paused,
            r.cap(),r.allow_web_search,r.fallback()
        ],
    )?;
    audit(
        c,
        buyer,
        "update_paid_key",
        id,
        json!({"scope":r.scope,"limitUnits":r.limit_units,"limitPeriod":r.limit_period,
            "maxCoefficientPpm":r.cap(),"fallbackModel":r.fallback(),"expiresMs":r.expires_ms,"paused":edit.paused}),
        now,
    )?;
    Ok(())
}

/// Replace the secret and keep everything else, including the orders and
/// what the key has already spent.
pub(super) async fn rotate(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let key = atomic(&c, |c| {
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        rotate_tx(c, &state.store.token_market_keys, &u.user_id, &id, ts)
    })?;
    Ok(Json(json!({"id":id,"key":key})))
}

pub(super) fn rotate_tx(
    c: &Connection,
    vault: &KeyVault,
    buyer: &str,
    id: &str,
    now: i64,
) -> Result<String> {
    overflow::require_personal(c, id)?;
    let key = secret();
    let changed = c.execute(
        "UPDATE token_market_keys SET key_hash=?3,suffix=?4,revision=revision+1,
            auth_version=(SELECT auth_version FROM users WHERE id=?1)
        WHERE buyer=?1 AND id=?2 AND revoked_ms IS NULL",
        params![buyer, id, hash(&key), &key[key.len() - 6..]],
    )?;
    if changed != 1 {
        return Err(AppError::NotFound("API key not found".into()));
    }
    vault.save(c, buyer, id, &key)?;
    audit(c, buyer, "rotate_paid_key", id, json!({}), now)?;
    Ok(key)
}

pub(super) async fn revoke(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let u = auth::write_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    atomic(&c, |c| {
        auth::require_live_session_tx(c, &u, &time(ts)?)?;
        revoke_tx(c, &u.user_id, &id, ts)
    })?;
    Ok(Json(json!({"ok":true})))
}

pub(crate) fn revoke_tx(c: &Connection, buyer: &str, id: &str, ts: i64) -> Result<()> {
    if c.execute("UPDATE token_market_keys SET revoked_ms=?3 WHERE buyer=?1 AND id=?2 AND revoked_ms IS NULL", params![buyer,id,ts])? == 1 {
        c.execute("UPDATE share_daily_subscriptions SET overflow_key_id=NULL,overflow_outage=0,overflow_account=0 WHERE overflow_key_id=?1 AND buyer_user_id=?2", params![id,buyer])?;
        audit(c, buyer, "revoke_paid_key", id, json!({}), ts)?;
    }
    Ok(())
}
