//! Live intersection of a seller listing, Client grants and published offers.
use super::*;
use crate::models::{ShareAppProvider, ShareDescriptor, ShareProviderModelPolicy, ShareUserGrant};
use crate::store::{self, AppStore, model_health, request_health};
use scheduler::{Binding, Candidate, Offer};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Product {
    pub model: String,
    pub price_key: String,
    /// Accepted provider types. A value is this model's own coefficient;
    /// `None` follows the supplier.
    pub sources: BTreeMap<String, Option<i64>>,
    #[serde(default)]
    pub api_rules: routes::Rules,
    #[serde(skip)]
    pub effective: routes::Rules,
    #[serde(skip)]
    pub api: Api,
    pub enabled: bool,
    #[serde(default)]
    pub revision: i64,
    /// Supplier coefficients, for the sources without their own.
    #[serde(skip)]
    pub rates: BTreeMap<String, i64>,
}

impl Product {
    pub fn same_terms(&self, old: &Self) -> bool {
        self.model == old.model
            && self.price_key == old.price_key
            && self.sources == old.sources
            && self.enabled == old.enabled
            && self.effective == old.effective
            && self
                .sources
                .keys()
                .all(|id| self.coefficient(id) == old.coefficient(id))
    }
    /// What a buyer pays through this supplier, in millionths of list price.
    pub fn coefficient(&self, supplier: &str) -> Option<i64> {
        self.sources
            .get(supplier)?
            .or_else(|| self.rates.get(supplier).copied())
    }
    /// The same product, sold by one supplier at a time.
    pub fn by_supplier(&self) -> impl Iterator<Item = (&str, Product)> {
        self.sources.iter().map(|(id, own)| {
            let mut one = self.clone();
            one.sources = [(id.clone(), *own)].into();
            (id.as_str(), one)
        })
    }
}

pub(super) fn suppliers(c: &Connection) -> Result<BTreeMap<String, i64>> {
    Ok(
        c.prepare("SELECT provider_type,coefficient_ppm FROM token_market_suppliers")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<crate::db::Result<_>>()?,
    )
}

pub(super) fn products(c: &Connection) -> Result<Vec<Product>> {
    c.page_value("", || read_products(c))
}

fn read_products(c: &Connection) -> Result<Vec<Product>> {
    let rates = suppliers(c)?;
    let mut rules = routes::read(c)?;
    let global = rules.remove("").unwrap_or_else(routes::defaults);
    let rows=c.prepare("SELECT model,price_key,sources_json,enabled,revision FROM token_market_products ORDER BY model")?
        .query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?,r.get::<_,i64>(4)?)))?
        .collect::<crate::db::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(model, price_key, sources, enabled, revision)| {
            let mut p = Product {
                api_rules: rules.remove(&model).unwrap_or_default(),
                effective: Default::default(),
                api: Api::Responses,
                model,
                price_key,
                sources: decode(&sources)?,
                enabled,
                revision,
                rates: rates.clone(),
            };
            p.configure(&global);
            Ok(p)
        })
        .collect()
}

pub(super) fn quotes(
    c: &Connection,
    store: &AppStore,
    p: &Product,
    now: i64,
) -> Result<BTreeMap<String, std::sync::Arc<pricing::Terms>>> {
    let commission = crate::market_commission::terms_at_tx(c, &time(now)?)?;
    let catalog = store.pricing_catalog();
    Ok(p.sources
        .keys()
        .filter_map(|id| {
            let price = pricing::product_price(&catalog, id, &p.model, &p.price_key, now)?;
            let terms = pricing::freeze_model(
                &catalog,
                price,
                crate::model_pricing::ServiceTier::Standard,
                p.coefficient(id)?,
                p.revision,
                &commission,
            )
            .ok()?;
            Some((id.clone(), std::sync::Arc::new(terms)))
        })
        .collect())
}
pub(super) fn terms(
    c: &Connection,
    store: &AppStore,
    p: &Product,
    now: i64,
) -> Result<pricing::Terms> {
    best_quote(quotes(c, store, p, now)?, None)
}

pub(super) fn best_quote(
    quotes: BTreeMap<String, std::sync::Arc<pricing::Terms>>,
    cap: Option<i64>,
) -> Result<pricing::Terms> {
    let best = quotes
        .into_values()
        .min_by_key(|t| {
            (
                cap.is_some_and(|m| t.coefficient_ppm > m),
                pricing::output_cost(&t.price, t.coefficient_ppm),
            )
        })
        .ok_or_else(pricing::invalid)?;
    billing::require_price(cap, best.coefficient_ppm)?;
    Ok(std::sync::Arc::unwrap_or_clone(best))
}

/// Keep the public purchasing error generic. In settings, identify the row to fix.
pub(super) fn require_price(c: &Connection, store: &AppStore, p: &Product, ts: i64) -> Result<()> {
    match quotes(c, store, p, ts).and_then(|q| {
        if !q.is_empty() && q.len() == p.sources.len() {
            Ok(())
        } else {
            Err(pricing::invalid())
        }
    }) {
        Err(AppError::Coded {
            code: "market_price_unavailable",
            ..
        }) => Err(AppError::coded_bad_request(
            "market_price_unavailable",
            format!("No complete list price for {}", p.model),
            json!({"model":p.model}),
        )),
        other => other.map(|_| ()),
    }
}

pub(super) fn date(s: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|x| x.timestamp_millis())
}

/// Prefer the weekly account reset. Ignore short rolling windows and
/// unknown labels rather than assuming a long sale is safe.
fn cycle_rank(label: &str) -> u8 {
    let label = label.to_ascii_lowercase();
    let has = |names: &[&str]| names.iter().any(|n| label.contains(n));
    if label == "1w" || has(&["week", "seven_day", "7_day", "7d", "7 day", "周", "7天"]) {
        2
    } else if has(&["month", "30_day", "30d", "30 day", "月", "30天"]) {
        1
    } else {
        0
    }
}

/// Only fall back to a monthly reset when the weekly one is unknown.
/// Limits on one model family only count when there is nothing else.
fn cycle_end(tiers: &[crate::models::ShareUpstreamQuotaTier], now: i64) -> Option<i64> {
    tiers
        .iter()
        .filter_map(|t| {
            let reset = t.resets_at.as_deref().and_then(date).filter(|t| *t > now)?;
            Some((cycle_rank(&t.label), t.model_family.is_none(), reset))
        })
        .filter(|(rank, _, _)| *rank > 0)
        .max_by_key(|(rank, account, reset)| (*account, *rank, std::cmp::Reverse(*reset)))
        .map(|(_, _, reset)| reset)
}

/// The limit the Client reports for the whole account, and when it ends.
/// Usage percentages never count: a full quota package proves nothing about
/// whether the account answers, the health check does.
struct AccountLimit {
    kind: &'static str,
    until: Option<i64>,
    ended: bool,
}
fn account_limit(v: &ShareAppProvider, now: i64) -> Option<AccountLimit> {
    if v.quota_blocked != Some(true) {
        return None;
    }
    let q = v.quota.as_ref();
    let until = q.and_then(|q| q.blocked_until.as_deref()).and_then(date);
    Some(AccountLimit {
        kind: if q.and_then(|q| q.availability.as_deref()) == Some("rate_limited") {
            "upstream_limited"
        } else {
            "window_exhausted"
        },
        until,
        // The next report from the Client may lag behind the clock.
        ended: until.is_some_and(|end| end <= now),
    })
}

pub(super) fn share_issue(s: &ShareDescriptor, deadline: i64, now: i64) -> Option<&'static str> {
    if s.free_access {
        Some("free_share")
    } else if s.personal_only == Some(true) {
        Some("personal_only")
    } else if s.share_status != "active"
        || deadline <= now
        || s.capacity_pool_id.is_empty()
        || s.subdomain == "-"
    {
        Some("inactive")
    } else {
        None
    }
}

pub(super) fn quota_spent(s: &ShareDescriptor) -> bool {
    s.token_limit > 0 && s.tokens_used >= s.token_limit
}

/// Why the upstream account itself cannot serve now.
pub(super) fn account_issue(
    v: &crate::models::ShareAppProvider,
    expired: bool,
    now: i64,
) -> Option<&'static str> {
    // The Client reports the refusal minutes after the first refused order.
    // Both use one reason, or a queued notice would look outdated.
    if crate::share_market::provider_auth_failed(v.health.as_ref()) {
        Some("account_refused")
    } else if expired {
        Some("provider_unavailable")
    } else if let Some(limit) = account_limit(v, now) {
        // It comes back by itself: never tell the seller to sign in again.
        (!limit.ended).then_some("quota")
    } else {
        (v.available == Some(false)).then_some("provider_unavailable")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Health {
    Good,
    Bad,
    /// The last check only met an upstream limit. The next one follows as soon
    /// as the limit ends, so there is nothing for the seller to look into.
    Limited,
}

fn health(c: &Connection, s: &ShareDescriptor, now: DateTime<Utc>) -> Result<Health> {
    let id = &s.share_id;
    let canonical =
        model_health::current_status(c, id, &s.support, &s.app_runtimes, &s.bindings, now)?;
    let live = model_health::live_status(
        c,
        id,
        &s.support,
        &s.app_runtimes,
        &s.bindings,
        now,
        &canonical,
    )?;
    if live.stale_at.is_some_and(|x| x > now.timestamp()) && model_health::answered(&live) {
        return Ok(Health::Good);
    }
    let failed = if model_health::limited(&live) {
        Health::Limited
    } else {
        Health::Bad
    };
    let Some(scope) = request_health::evidence_scope_key(c, id)? else {
        return Ok(failed);
    };
    let served = request_health::read_evidence(c, id, &scope, now.timestamp())?.is_some_and(|e| {
        e.last_success_at > now.timestamp() - 3900
            && e.last_success_at <= now.timestamp()
            && (live.source.as_deref() == Some("request")
                || live.checked_at.is_none_or(|t| t < e.last_success_at))
    });
    Ok(if served { Health::Good } else { failed })
}

/// Never combine a
/// provider's identity on one App with a policy from another.
pub(super) fn match_policy(
    p: &Product,
    bound: &str,
    v: &ShareAppProvider,
    supplier: Option<&str>,
) -> bool {
    v.id == bound
        && v.app == p.api.app()
        && v.enabled
        && supplier.is_some_and(|t| p.sources.contains_key(t))
        && allowed(&p.model, v)
}
pub(super) fn allowed(model: &str, v: &ShareAppProvider) -> bool {
    match &v.model_policy {
        Some(ShareProviderModelPolicy::Single { upstream_model }) => upstream_model == model,
        Some(ShareProviderModelPolicy::Passthrough { request_filter }) => {
            request_filter.as_ref().is_none_or(|f| f.allows(model))
        }
        None => false,
    }
}

fn can_spend(
    c: &Connection,
    install: &str,
    s: &ShareDescriptor,
    g: &ShareUserGrant,
    app: &str,
    now: DateTime<Utc>,
) -> Result<bool> {
    if g.policy
        .expires_at
        .is_some_and(|t| t <= now.timestamp_millis())
        || (!g.policy.allowed_apps.is_empty() && !g.policy.allowed_apps.iter().any(|a| a == app))
    {
        return Ok(false);
    }
    if let Some(limit) = g.policy.token_limit {
        let Ok((window, end)) = store::grant_quota_window(g, now) else {
            return Ok(false);
        };
        if g.policy.token_period == crate::models::ShareTokenPeriod::AccountReset
            && (window.is_none() || end.is_some_and(|t| t <= now))
        {
            return Ok(false);
        }
        let used = g
            .usage_quota
            .filter(|q| {
                q.window_ends_at_ms
                    .is_none_or(|end| end > now.timestamp_millis())
            })
            .map_or_else(
                || store::authoritative_share_user_tokens(g, window.as_ref()),
                |q| q.effective_tokens_used,
            );
        if used >= limit {
            return Ok(false);
        }
    }
    if let Some(q) = &g.policy.value_quota {
        if g.value_metering.is_none() || store::grant_quota_window(g, now).is_err() {
            return Ok(false);
        }
        let rows = c.batch_rows(crate::db::By::Listing,
            "SELECT p.payload_json,k.value FROM json_each(?1) k JOIN share_value_quota_projections p
             ON p.installation_id=k.value->>1 AND p.share_id=k.value->>0 AND p.email=?2",
            params![listing_key(install,s),g.email],|r|r.get::<_,String>(0))?;
        for row in rows.into_iter().take(4) {
            let v: crate::share_value_pricing::ValueQuotaStatus = decode(&row)?;
            if store::share_value_quotas::current_projection(g, &v, now).is_ok() {
                return Ok(
                    matches!(v.metering_status.as_str(), "observed" | "conservative")
                        && q.limit_picos().is_ok_and(|limit| {
                            v.used_picos.parse::<i128>().is_ok_and(|used| used < limit)
                        }),
                );
            }
        }
        return Ok(false);
    }
    Ok(true)
}

pub(super) fn listing_key(install: &str, s: &ShareDescriptor) -> String {
    json!([s.share_id, install, s.owner_email, s.capacity_pool_id]).to_string()
}

/// The signed Client inventory and admin suggestions only describe the live
/// workspace. The seller page keeps frozen Shares to explain their status.
pub(super) fn workspace_shares(
    c: &Connection,
    owner: Option<&str>,
    installation: Option<&str>,
) -> Result<Vec<(String, ShareDescriptor)>> {
    let mut items = Vec::new();
    for (id, s) in store::matching_shares(c, owner, None)? {
        if installation.is_none_or(|i| i == id)
            && crate::online_client_market::allow_traffic(c, &id, &s.share_id)?
        {
            items.push((id, s));
        }
    }
    Ok(items)
}

pub(super) fn rental_blocked(c: &Connection, install: &str, s: &ShareDescriptor) -> Result<bool> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "SELECT NOT ({})
             OR EXISTS(SELECT 1 FROM share_market_listings WHERE share_id=(?1->>0) AND status='active' AND deleted_at IS NULL)
             OR EXISTS(SELECT 1 FROM share_market_subscriptions WHERE share_id=(?1->>0) AND status NOT IN ('released','grant_failed'))",
            crate::online_client_market::share_workspace_sql("(?1->>1)", "(?1->>0)")
        )
    });
    Ok(c.batch_scalar::<bool>(
        crate::db::By::Listing,
        &SQL,
        params![listing_key(install, s)],
    )? || crate::share_daily::whole::occupies(c, &s.share_id)?)
}

pub(super) fn prepare(c: &Connection, items: &[(String, ShareDescriptor)]) -> Result<()> {
    use crate::db::By;
    if !c.is_page() {
        return Ok(());
    }
    c.page_keys(By::Share, items.iter().map(|(_, s)| s.share_id.as_str()));
    c.page_keys(By::Client, items.iter().map(|(i, _)| i.as_str()));
    let listings: Vec<_> = items.iter().map(|(i, s)| listing_key(i, s)).collect();
    c.page_keys(By::Listing, listings.iter().map(String::as_str));
    let stops: Vec<_> = items
        .iter()
        .map(|(i, s)| authority::stop_key(i, &s.share_id, s.owner_email.as_deref().unwrap_or("")))
        .collect();
    c.page_keys(By::Stop, stops.iter().map(String::as_str));
    let owners: BTreeSet<_> = items
        .iter()
        .filter_map(|(_, s)| s.owner_email.as_deref())
        .collect();
    c.page_keys(By::Email, owners.iter().copied());
    let mut sellers = HashMap::new();
    for owner in owners {
        if let Some(id) = seller_id(c, owner)? {
            sellers.insert(owner, id);
        }
    }
    c.page_keys(By::Seller, sellers.values().map(String::as_str));
    let blocks: Vec<_> = items
        .iter()
        .filter_map(|(_, s)| {
            let seller = sellers.get(s.owner_email.as_deref()?)?;
            Some(json!([seller, s.share_id]).to_string())
        })
        .collect();
    c.page_keys(By::Block, blocks.iter().map(String::as_str));
    Ok(())
}

fn seller_id(c: &Connection, owner: &str) -> Result<Option<String>> {
    Ok(c.batch_row(crate::db::By::Email,
        "SELECT id,email_normalized FROM users WHERE email_normalized IN (SELECT value FROM json_each(?1))
         AND email_verified_at IS NOT NULL AND status='active'",params![owner], |r|r.get(0)).optional()?)
}

#[cfg_attr(test, derive(Default))]
pub(super) struct Snapshot {
    active: HashMap<String, usize>,
    routes: HashMap<String, Option<String>>,
    pub(super) returning: Option<(std::sync::Arc<crate::share_daily::Recovery>, i64)>,
    conflict: bool,
    clock_critical: bool,
    preview: bool,
    // One projection may include many products on a passthrough Share.
    // Health is per Share and is never reused across transactions.
    health: std::cell::RefCell<HashMap<String, Health>>,
    pub(super) sources: std::cell::RefCell<HashMap<String, admission::Source>>,
    schedules: std::cell::RefCell<HashMap<String, (i64, schedule::StateView)>>,
}

impl Snapshot {
    pub async fn new(state: &crate::ServerState) -> Self {
        let email = &state.store.market_email;
        let conflict = state.dynamic.read().await.is_admin(email)
            || crate::api::is_finance_owner(&state.config, email);
        Self {
            active: state.proxy.inflight_by_share().await,
            routes: state.proxy.active_route_connections().await,
            returning: Default::default(),
            conflict,
            clock_critical: state.clock_health.snapshot().await.status == "critical",
            preview: false,
            health: Default::default(),
            schedules: Default::default(),
            sources: Default::default(),
        }
    }
    pub(super) fn health(
        &self,
        c: &Connection,
        s: &ShareDescriptor,
        at: DateTime<Utc>,
    ) -> Result<Health> {
        if let Some(value) = self.health.borrow().get(&s.share_id) {
            return Ok(*value);
        }
        let value = health(c, s, at)?;
        self.health.borrow_mut().insert(s.share_id.clone(), value);
        Ok(value)
    }
    pub fn schedule(
        &self,
        c: &Connection,
        install: &str,
        s: &ShareDescriptor,
        market: &str,
        ts: i64,
    ) -> Result<schedule::StateView> {
        if let Some((at, view)) = self.schedules.borrow().get(&s.share_id)
            && *at == ts
        {
            return Ok(view.clone());
        }
        let mut view = schedule::read(c, install, s, market, ts)?;
        if self.clock_critical && view.restricted() {
            view.problem.get_or_insert("clock_skew");
        }
        self.schedules
            .borrow_mut()
            .insert(s.share_id.clone(), (ts, view.clone()));
        Ok(view)
    }
    pub fn next_transition(&self) -> i64 {
        self.schedules
            .borrow()
            .values()
            .filter_map(|(ts, v)| v.transition(*ts))
            .chain(self.sources.borrow().values().map(|v| v.boundary()))
            .min()
            .unwrap_or(i64::MAX)
    }
    pub fn fork_preview(&self) -> Self {
        Self {
            preview: true,
            active: self.active.clone(),
            routes: self.routes.clone(),
            returning: Default::default(),
            clock_critical: self.clock_critical,
            conflict: self.conflict,
            health: Default::default(),
            schedules: Default::default(),
            sources: Default::default(),
        }
    }
    pub fn open(&self, c: &Connection, store: &AppStore) -> Result<bool> {
        Ok(!self.conflict && c.cached_row("SELECT (s.enabled OR ?2) AND NOT f.new_orders_paused AND NOT EXISTS(SELECT 1 FROM users WHERE email_normalized=?1)
            AND NOT EXISTS(SELECT 1 FROM public_hosts WHERE label='token' AND lifecycle IN ('active','disabled'))
            FROM token_market_settings s,market_finance_control f WHERE s.id=1 AND f.id=1",params![store.market_email.as_str(),self.preview],|r|r.get::<_,bool>(0))?)
    }
}

#[derive(Default)]
pub(super) struct Price {
    pub cost: i128,
    pub ppm: i64,
    pub ready: bool,
}

/// Pool capacity and circuit state are shared by every key. Keep temporarily
/// busy offers so they never turn an affordable model into a cap warning.
pub(super) type PriceBook = BTreeMap<String, BTreeMap<String, Price>>;

pub(super) fn price_book(
    c: &Connection,
    store: &AppStore,
    network: &Snapshot,
    now: i64,
    include: impl Fn(&str) -> bool,
) -> Result<PriceBook> {
    let items = crate::store::matching_shares(c, None, Some(&store.market_email))?;
    prepare(c, &items)?;
    let mut book = PriceBook::new();
    for p in products(c)?
        .into_iter()
        .filter(|p| p.enabled && include(&p.model))
    {
        let view = evaluate(c, store, network, &items, &p, now, View::Prices)?;
        book.insert(p.model, view.prices);
    }
    Ok(book)
}

#[derive(Default)]
pub(super) struct Projection {
    pub reconnecting: Vec<Offer>,
    pub offers: Vec<Offer>,
    /// The offers that can take a new conversation now or once a slot frees,
    /// by index, and whether one is free. Not filled in for dispatch.
    pub open: Vec<(usize, bool)>,
    pub prices: BTreeMap<String, Price>,
    pub samples: Vec<(String, &'static str)>,
    /// Listed Shares that cannot take this request at all.
    pub excluded: Vec<Candidate>,
    pub requires_receipt: bool,
    pub rows: Vec<Value>,
    pub pools: usize,
    pub busy: usize,
    pub blocked: BTreeMap<&'static str, usize>,
    pub ready_pools: BTreeSet<String>,
    pub potential: usize,
    pub authorized: usize,
    pub outside_schedule: usize,
}

impl Projection {
    /// What a buyer of this supplier has to reckon with: nothing while even one
    /// of the sellers a new conversation can reach has no finding, or else the
    /// smallest one, whose Share is also the first in order.
    pub(super) fn burn(
        &self,
        burns: &usage_check::Burns,
        supplier: &str,
        model: &str,
    ) -> Option<i64> {
        let ready = self.open.iter().any(|(_, ready)| *ready);
        self.open
            .iter()
            .filter(|(_, free)| *free == ready)
            .map(|(i, _)| burns.get(&self.offers[*i].seller, supplier, model))
            .min()
            .flatten()
    }
    /// When the first account with a limit reported by its Client is due back.
    pub(super) fn resting(&self, now: i64) -> Option<i64> {
        self.excluded
            .iter()
            .filter(|x| matches!(x.detail, Some("upstream_limited" | "window_exhausted")))
            .filter_map(|x| x.until)
            .filter(|&end| end > now)
            .min()
    }
    pub(super) fn waiting(
        &self,
        state: &crate::ServerState,
        search: bool,
    ) -> Vec<(String, String)> {
        if !self.offers.is_empty() {
            return Vec::new();
        }
        self.reconnecting
            .iter()
            .filter(|o| !search || o.search.is_some())
            .filter(|o| state.recovering(&o.share) == Some(o.binding.subdomain.as_str()))
            .map(|o| (o.share.clone(), o.binding.subdomain.clone()))
            .collect()
    }
}

fn pool_limit(n: i64) -> i64 {
    if n <= 0 { i64::MAX } else { n }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Catalog,
    Prices,
    Sample,
    Manage,
    Dispatch,
}

/// Never pass a free-form operator note through to a seller or route trace.
pub(super) enum Pause {
    Seller,
    Share,
    Usage(String),
}

impl Pause {
    pub(super) fn reason(&self) -> &'static str {
        match self {
            Self::Usage(_) => "usage_rejected",
            Self::Seller | Self::Share => "suspended",
        }
    }

    pub(super) fn scope(&self) -> &'static str {
        if matches!(self, Self::Seller) {
            "seller"
        } else {
            "share"
        }
    }

    pub(super) fn evidence(
        &self,
        c: &Connection,
        share: &str,
        seller: &str,
    ) -> Result<Option<Value>> {
        let Self::Usage(order) = self else {
            return Ok(None);
        };
        let row = c
            .query_row(
                "SELECT a.created_ms,o.model,a.details_json FROM token_market_audit a
             JOIN token_market_orders o ON o.id=a.subject
             WHERE a.subject=?1 AND a.action='usage_rejected' AND o.share_id=?2 AND o.seller=?3
             ORDER BY a.seq DESC LIMIT 1",
                params![order, share, seller],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.and_then(|(at, model, raw)| {
            let detail = serde_json::from_str::<Value>(&raw).ok()?;
            if detail["shareId"] != share {
                return None;
            }
            Some(json!({"atMs":at, "model":model,
                "output":detail["usage"]["output"].as_u64()?.to_string(),
                "outputCap":detail["outputCap"].as_u64()?.to_string()}))
        }))
    }
}

pub(super) fn pause(c: &Connection, seller: &str, share: &str) -> Result<Option<Pause>> {
    Ok(c.batch_row(crate::db::By::Block,
        "SELECT b.kind,b.reason,k.value FROM json_each(?1) k CROSS JOIN token_market_blocks b
         ON (b.kind='seller' AND b.subject=k.value->>0) OR (b.kind='share' AND b.subject=k.value->>1)
         ORDER BY b.kind",
        params![json!([seller,share]).to_string()],
        |r| {
            Ok(if r.get::<_, String>(0)? == "seller" {
                Pause::Seller
            } else {
                r.get::<_, String>(1)?
                    .strip_prefix("usage_out_of_range:")
                    .filter(|id| !id.is_empty())
                    .map_or(Pause::Share, |id| Pause::Usage(id.to_owned()))
            })
        },
    )
    .optional()?)
}

pub(super) fn evaluate(
    c: &Connection,
    store: &AppStore,
    network: &Snapshot,
    items: &[(String, ShareDescriptor)],
    p: &Product,
    now: i64,
    view: View,
) -> Result<Projection> {
    let details = view == View::Manage;
    let at = DateTime::from_timestamp_millis(now).ok_or_else(inactive)?;
    let market = store.market_email.as_str();
    let mut out = Projection::default();
    let mut pools = BTreeSet::new();
    let mut busy = BTreeSet::new();
    let mut sellers = HashMap::<String, Option<String>>::new();
    let mut positions = Vec::new();
    let mut identities = HashMap::new();
    let quotes = quotes(c, store, p, now)?;
    let open = network.open(c, store)? && (p.enabled || network.preview);
    // Keys can use any enabled protocol. Batch their offers and load
    // circuits once per model, regardless of the number of keys or sources.
    let variants;
    let protocols = if view == View::Prices {
        variants = p.variants().collect::<Vec<_>>();
        variants.as_slice()
    } else {
        std::slice::from_ref(p)
    };
    for (p, (installation, s)) in protocols
        .iter()
        .flat_map(|p| items.iter().map(move |item| (p, item)))
    {
        let id = &s.share_id;
        let grant = s.user_grants.get(market);
        let active = grant.filter(|g| g.active);
        let app = p.api.app();
        let bound = s.bindings.get(app);
        let provider = p.api.provider(s);
        let mut deadline = date(&s.expires_at).unwrap_or(i64::MAX);
        let source = network.source(c, installation, s, market)?;
        let route = source.route(s, p.api, &p.model, now);
        let quote = route.and_then(|id| quotes.get(id));
        let policy_match = p.api.enabled(s)
            && route
                .and_then(|r| p.effective.get(r))
                .is_some_and(|apis| apis.contains(&p.api))
            && provider
                .zip(bound)
                .is_some_and(|(v, b)| match_policy(p, b, v, route))
            && !store.is_requested_model_blocked(id, app, &p.model);
        let opt_in = admission::grant(s, market).is_some();
        if details && !policy_match && route.is_some_and(|id| p.sources.contains_key(id)) {
            let why = if !p.api.enabled(s) || !provider.is_some_and(|v| v.enabled) {
                "disabled"
            } else if provider.is_some_and(|v| {
                matches!(
                    v.model_policy,
                    Some(ShareProviderModelPolicy::Single { .. })
                )
            }) {
                "fixed"
            } else {
                "filtered"
            };
            *out.blocked.entry(why).or_default() += 1;
        }
        if !policy_match && (!details || !opt_in) {
            continue;
        }
        let stop = authority::state(
            c,
            installation,
            id,
            s.owner_email.as_deref().unwrap_or(""),
            market,
        )?;
        let stopped = stop
            .as_ref()
            .is_some_and(|(_, step)| step != "removed" || opt_in);
        let pending = store::get_active_share_edit(c, id)?;
        let syncing = pending.as_ref().is_some_and(|edit| {
            edit.patch
                .user_grant_edits
                .as_ref()
                .is_some_and(|e| e.contains_key(market))
        });
        let schedule = opt_in
            .then(|| network.schedule(c, installation, s, market, now))
            .transpose()?;
        let schedule_reason = schedule.as_ref().and_then(|v| v.reason(now));
        let mut can_sell = false;
        let mut until = 0;

        let mut reset_ms = None;
        let mut capacity_reason = None;

        // A veto on running a request (offline, cooldown, hours) is not
        // the same as declining the Share/model combination. Resolve policy
        // and catalog once, even when a runtime blocker wins the status.
        let passthrough = policy_match
            && provider.is_some_and(|v| {
                matches!(
                    v.model_policy,
                    Some(ShareProviderModelPolicy::Passthrough { .. })
                )
            });
        let known = provider.filter(|_| passthrough).and_then(|v| {
            store
                .catalogs
                .market_support(id, installation, s.config_revision, app, &v.id, &p.model)
        });
        let selected = route.is_some_and(|r| source.listing.covers(s, p.api, r, &p.model));
        let follow = source.listing.targets.iter().any(|t| {
            t.api == p.api.id()
                && t.follow
                && route == Some(&t.supplier)
                && p.api.source(s).is_some_and(|x| x.binding == t.binding)
        });
        let requires_receipt = p.api.requires_receipt(s);
        let missing = passthrough
            && known.is_none()
            && if route == Some(admission::VERIFIED) {
                !source.manual_evidence(p.api, &p.model, now)
            } else {
                p.api != Api::Responses || requires_receipt
            };
        let matched = details
            && selected
            && !missing
            && p.enabled
            && policy_match
            && opt_in
            && !stopped
            && !syncing
            && admission::issue(s, market, now).is_none()
            && !matches!(known, Some((false, _)));
        let mut candidate = None;
        let mut block_scope = None;
        let mut rejected = None;
        let mut check = || -> Result<&'static str> {
            if stopped {
                return Ok("stopped");
            }
            if syncing {
                return Ok("syncing");
            }
            if rental_blocked(c, installation, s)? {
                return Ok("rental");
            }
            if !policy_match {
                return Ok("model_mismatch");
            }
            if s.contract_version < 16 || p.api.source(s).and_then(|x| x.version) != Some(2) {
                return Ok("upgrade_required");
            }
            if active.is_some() && !opt_in {
                return Ok("identity_conflict");
            }
            if let Some(reason) = share_issue(s, deadline, now) {
                return Ok(reason);
            }

            if let Some(reason) = schedule_reason
                && (!(details || network.preview)
                    || !matches!(
                        reason,
                        "schedule_waiting" | "schedule_ended" | "grant_expired"
                    ))
            {
                return Ok(reason);
            }
            if quota_spent(s) {
                return Ok("quota");
            }
            let Some(v) = provider else {
                return Ok("binding_missing");
            };
            if let Some(t) = v.subscription_expires_at.as_deref().and_then(date) {
                deadline = deadline.min(t)
            }
            // Without a known cycle, offer one day at a time.
            let quota = v.quota.as_ref();
            reset_ms = quota.and_then(|q| cycle_end(&q.tiers, now));
            deadline = deadline.min(reset_ms.unwrap_or(now + 86_400_000));
            if let Some(t) = quota
                .and_then(|q| q.subscription_period_end.as_deref().and_then(date))
                .filter(|t| *t > now)
            {
                deadline = deadline.min(t)
            }
            if let Some(reason) = account_issue(v, deadline <= now, now) {
                if reason == "quota"
                    && let Some(limit) = account_limit(v, now)
                {
                    capacity_reason = Some(limit.kind);
                    until = limit.until.unwrap_or(0);
                }
                return Ok(reason);
            }
            let Some(owner) = s.owner_email.as_deref() else {
                return Ok("owner_missing");
            };
            if !sellers.contains_key(owner) {
                let id = seller_id(c, owner)?;
                sellers.insert(owner.to_owned(), id);
            }
            let Some(seller) = sellers[owner].clone() else {
                return Ok("owner_missing");
            };
            if !identities.contains_key(&seller) {
                identities.insert(
                    seller.clone(),
                    crate::market_provider_identity::identity_ready_tx(c, &seller, owner)?,
                );
            }
            if !identities[&seller] {
                return Ok("seller_identity");
            }
            if let Some(block) = pause(c, &seller, id)? {
                if matches!(block, Pause::Seller | Pause::Share) {
                    block_scope = Some(block.scope());
                }
                if details {
                    rejected = block.evidence(c, id, &seller)?;
                }
                return Ok(block.reason());
            }
            let offline = !network.routes.contains_key(&s.subdomain);
            // Only admission can consider a returning Share. Apply the ordinary
            // grant, catalog and schedule checks before letting a buyer wait.
            if offline
                && !(opt_in
                    && selected
                    && network.returning.as_ref().is_some_and(|(snapshot, age)| {
                        snapshot.during(id, *age) == Some(s.subdomain.as_str())
                    }))
            {
                return Ok("offline");
            }
            match network.health(c, s, at)? {
                Health::Good => {}
                Health::Limited => {
                    capacity_reason = Some("limit_recheck");
                    return Ok("health");
                }
                Health::Bad => return Ok("health"),
            }
            if matches!(known, Some((false, _))) {
                return Ok("not_in_catalog");
            }
            if missing {
                return Ok("catalog_required");
            }
            if !open || quote.is_none() {
                return Ok("paused");
            }
            can_sell = true;
            let Some(g) = active else {
                return Ok("eligible");
            };
            if g.role != "token_market" || g.manager != crate::models::ShareGrantManager::Manual {
                return Ok("reconfirm");
            }
            if g.policy.expires_at.is_some_and(|end| end <= now) {
                return Ok("grant_expired");
            }
            if !selected {
                return Ok(if source.listing.current {
                    "eligible"
                } else {
                    "reconfirm"
                });
            }
            if !can_spend(c, installation, s, g, app, at)? {
                return Ok("grant_limit");
            }
            if let Some(reason) = schedule_reason {
                return Ok(reason);
            }
            let Some(window) = schedule.as_ref().and_then(|v| v.window(now)) else {
                return Ok("schedule_invalid");
            };
            let (Some(supplier), Some(provider_type)) = (route, v.provider_type.as_ref()) else {
                return Ok("source_mismatch");
            };
            let admission = source.proof(s, supplier, p.api);
            if s.market_source.is_some() && admission.is_none() {
                return Ok("source_mismatch");
            }
            let offer = Offer {
                allow_trial: source.listing.allow_trial && selected,
                quote: quote.cloned(),
                search: if source.listing.allow_web_search && selected {
                    source.search.price(c, s, p.api, &p.model).ok()
                } else {
                    None
                },
                window,
                coefficient_ppm: p.coefficient(supplier).ok_or_else(inactive)?,
                pool: s.capacity_pool_id.clone(),
                share: id.clone(),
                seller,
                binding: Binding {
                    installation: installation.clone(),
                    provider: v.id.clone(),
                    provider_type: provider_type.clone(),
                    admission,
                    api: p.api,
                    app: app.into(),
                    revision: s.config_revision,
                    grant_revision: g.revision,
                    email: market.into(),
                    subdomain: s.subdomain.clone(),
                },
                share_limit: pool_limit(s.parallel_limit),
                router_active: network.active.get(id).copied().unwrap_or(0) as i64,
                concurrency: g.policy.parallel_limit.map(i64::from).unwrap_or(i64::MAX),
                // Allow one normal buyer request until the first settlement
                // confirms that this account, model and API report real usage.
                unconfirmed: requires_receipt || (passthrough && known.is_none()),
                confirmed_at_ms: known.map(|(_, at)| at.saturating_mul(1000)),
            };
            if offline {
                out.reconnecting.push(offer);
                return Ok("offline");
            }
            candidate = Some(offer);
            Ok("eligible")
        };
        let reason = check()?;
        let reason = match (reason, schedule_reason) {
            (
                "offline"
                | "health"
                | "provider_unavailable"
                | "account_refused"
                | "quota"
                | "grant_limit"
                | "cooldown",
                Some(r @ ("schedule_waiting" | "schedule_ended" | "grant_expired")),
            ) => r,
            _ => reason,
        };
        if can_sell {
            out.potential += 1
        }
        if details && policy_match {
            let why = match reason {
                "catalog_required" | "not_in_catalog" => Some("catalog"),
                _ if !selected && can_sell => Some("unlisted"),
                "health"
                | "offline"
                | "quota"
                | "grant_limit"
                | "grant_expired"
                | "schedule_waiting"
                | "schedule_ended"
                | "provider_unavailable"
                | "account_refused" => Some("temporary"),
                _ => None,
            };
            if let Some(k) = why {
                *out.blocked.entry(k).or_default() += 1;
            }
        }
        if policy_match && selected {
            out.authorized += 1;
            if matches!(reason, "schedule_waiting" | "schedule_ended") {
                out.outside_schedule += 1;
            }
        }
        if let Some(offer) = candidate {
            if details {
                // Every authorized candidate has a row, even when all its
                // slots are taken. Fill in the live status in one batch.
                positions.push(out.rows.len());
            }
            out.requires_receipt |= requires_receipt;
            out.offers.push(offer);
        } else if view == View::Sample && selected {
            // The recheck follows by itself. The seller has nothing to look into.
            let waiting = capacity_reason == Some("limit_recheck");
            out.samples
                .push((id.clone(), if waiting { "cooldown" } else { reason }));
        } else if view == View::Dispatch && selected {
            out.excluded.push(Candidate::excluded(
                id,
                route,
                route.and_then(|r| p.coefficient(r)),
                reason,
                capacity_reason,
                (until > 0).then_some(until),
            ));
        }
        if details
            && (opt_in
                || stopped
                || syncing
                || policy_match
                || reason == "upgrade_required"
                || matches!(
                    reason,
                    "identity_conflict" | "seller_identity" | "owner_missing"
                ))
        {
            let output_cost =
                quote.map(|t| pricing::output_cost(&t.price, t.coefficient_ppm).to_string());
            let quote = route
                .zip(quote)
                .map(|(r, t)| inference::quote(t, &p.model, r, p.api))
                .transpose()?;
            out.rows.push(json!({"searchReason":source.search.price(c,s,p.api,&p.model).err(),"periods":s.supported_user_token_periods,"eligible":can_sell && quote.is_some(),"api":p.api,"supplier":route,"selected":selected,"follow":follow,"quote":quote,"outputCost":output_cost,"coefficientPpm":route.and_then(|r|p.coefficient(r)),"matched":matched,"policyMatch":policy_match,"shareId":id,"name":s.share_name,"subdomain":s.subdomain,"model":p.model,
                "providerType":route,"verification":source.badge(now),"authorized":opt_in,"needsConsent":active.is_some_and(|g|g.role=="token_market_paused"),"reason":reason,"available":can_sell,
                "blockScope":block_scope,"usageRejected":rejected,
                "stopped":stopped,"controlRevision":stop.as_ref().map(|s|s.0),"syncState":stop.as_ref().map(|s|if s.1=="removed" && opt_in && !syncing {"changed"}else{s.1.as_str()}),
                "capacityReason":capacity_reason,"resetMs":reset_ms,"cooldownUntil":(until>0&&until<i64::MAX).then_some(until),"defaultExpiresAt":deadline,"shareExpiresAt":date(&s.expires_at),
                "policy":active.map(|g|&g.policy),"configRevision":s.config_revision,"grantRevision":grant.map_or(0,|g|g.revision),
                "passthrough":passthrough}));
        }
    }
    if view == View::Dispatch {
        return Ok(out);
    }
    let loads = scheduler::loads(c, &out.offers, &p.model, None, None, now)?;
    for (i, (offer, load)) in out.offers.iter().zip(loads).enumerate() {
        let reason = if load.until == i64::MAX {
            "model_denied"
        } else if load.refused && load.until > 0 {
            "account_refused"
        } else if load.until > 0 {
            "cooldown"
        } else if load.busy {
            busy.insert(&offer.pool);
            out.open.push((i, false));
            "busy"
        } else {
            pools.insert(&offer.pool);
            out.open.push((i, true));
            "ready"
        };
        if view == View::Prices
            && !load.blocked
            && load.until < i64::MAX
            && let Some(quote) = &offer.quote
        {
            let price = out
                .prices
                .entry(offer.binding.supplier().into())
                .or_default();
            price.ppm = offer.coefficient_ppm;
            price.cost = pricing::output_cost(&quote.price, price.ppm);
            price.ready |= reason == "ready";
        }
        if view == View::Sample {
            // Open for one trial order. That is not yet a recovery.
            let trial = load.refused && reason == "ready";
            out.samples
                .push((offer.share.clone(), if trial { "cooldown" } else { reason }));
        }
        if details {
            let row = &mut out.rows[positions[i]];
            row["reason"] = json!(reason);
            if matches!(
                reason,
                "cooldown" | "busy" | "model_denied" | "account_refused"
            ) {
                *out.blocked.entry("temporary").or_default() += 1;
            }
            row["capacityReason"] = json!(load.reason);
            row["cooldownUntil"] =
                json!((0 < load.until && load.until < i64::MAX).then_some(load.until));
        }
    }
    out.busy = busy.difference(&pools).count();
    out.pools = pools.len();
    if details {
        out.ready_pools = pools.into_iter().cloned().collect();
    }
    Ok(out)
}

/// Only for a refused request, after rollback. The product contains just the
/// excluded suppliers for this endpoint. Never return their offers to dispatch.
#[allow(clippy::too_many_arguments)]
pub(super) fn outside_suppliers(
    c: &Connection,
    store: &AppStore,
    network: &Snapshot,
    items: &[(String, ShareDescriptor)],
    p: &Product,
    ts: i64,
    buyer: &str,
    closed: bool,
    ceiling: Option<i64>,
    tool: Option<&search::Tool>,
    search_enabled: bool,
) -> Result<BTreeSet<String>> {
    let mut offers = evaluate(c, store, network, items, p, ts, View::Dispatch)?.offers;
    if let Some(cap) = ceiling {
        offers.retain(|o| o.coefficient_ppm <= cap);
    }
    if let Err(e) = search::prepare(&mut offers, tool, search_enabled, &p.model, false) {
        if e.code() == Some("token_market_search_unavailable") {
            return Ok(BTreeSet::new());
        }
        return Err(e);
    }
    scheduler::available_suppliers(c, &offers, &p.model, buyer, closed, ts)
}

/// Claim the seller's payable identity. `false` means this seller cannot be
/// paid now; the allocator moves on instead of failing the whole model.
pub(super) fn confirm_seller(c: &Connection, o: &Offer, now: i64) -> Result<bool> {
    let email: String = c.query_row(
        "SELECT email_normalized FROM users WHERE id=?1",
        params![o.seller],
        |r| r.get(0),
    )?;
    use crate::market_provider_identity::{
        MarketProviderIdentityResolution, ensure_market_provider_identity_tx,
    };
    if !matches!(
        ensure_market_provider_identity_tx(c, Some(&o.seller), &email, &time(now)?)?,
        MarketProviderIdentityResolution::Resolved(_)
    ) {
        return Ok(false);
    }
    match crate::market_provider_finance::require_paid_offer_setup_tx(c, &o.seller) {
        Err(AppError::Forbidden(_)) => return Ok(false),
        result => result?,
    }
    Ok(true)
}

#[cfg(test)]
#[path = "tests/share_reads.rs"]
mod share_reads;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn outside_scope_checks_live_dispatch_without_claiming_anything() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        let state = proxy_test_state(&proxy_test_config("outside-scope"), Default::default());
        let mut network = Snapshot::new(&state).await;
        let store = &state.store;
        let c = super::super::tests::memory(500);
        let ts = 1_800_000_000_000;
        let market = store.market_email.as_ref();
        let mut s = admission::tests::sample();
        s.owner_email = Some("seller@example.org".into());
        let source = s.market_source.as_mut().unwrap();
        source.profile = "codex.openai_api_key".into();
        source.listing = Some("listing".into());
        let mut grant = s.user_grants.remove("token@router.test").unwrap();
        grant.email = market.clone();
        let scope = json!([{"api":"responses","supplier":"codex","model":"astra","follow":false,"binding":source.binding}]);
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,
            created_ms,applied_ms,grant_revision,consent) VALUES('listing','a','i',?1,'s',?2,'p',?3,1,2,?4,?5)",
            params![s.owner_email,market,scope.to_string(),grant.revision,source.consent]).unwrap();
        s.user_grants.insert(market.clone(), grant);
        network
            .health
            .borrow_mut()
            .insert(s.share_id.clone(), Health::Good);
        network.routes.insert(s.subdomain.clone(), None);
        let mut product: Product = serde_json::from_value(json!({
            "model":"astra","priceKey":"gpt-6.3-astra","enabled":true,
            "sources":{"codex":200000,"codex_oauth":50000}
        }))
        .unwrap();
        product.configure(&routes::defaults());
        let search = request::Endpoint {
            api: Api::Responses,
            gemini: None,
        }
        .parse(br#"{"model":"astra","input":"hi","tools":[{"type":"web_search"}]}"#)
        .unwrap();
        let items = [("i".to_string(), s)];
        let check = |network: &Snapshot, p: &Product, cap, tool| {
            outside_suppliers(
                &c, store, network, &items, p, ts, "b", false, cap, tool, true,
            )
            .unwrap()
        };
        let changes = || {
            c.query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let before = changes();
        assert_eq!(
            check(&network, &product, Some(200_000), None),
            ["codex".to_owned()].into()
        );
        // A cheaper supplier without a listing cannot make this one affordable.
        assert!(check(&network, &product, Some(199_999), None).is_empty());
        assert!(check(&network, &product, None, search.search.as_ref()).is_empty());
        product.effective.remove("codex");
        assert!(check(&network, &product, None, None).is_empty());
        product.configure(&routes::defaults());
        network.routes.clear();
        assert!(check(&network, &product, None, None).is_empty());
        assert_eq!(changes(), before);
        network.routes.insert(items[0].1.subdomain.clone(), None);
        network.sources.borrow_mut().clear();
        c.execute(
            "UPDATE token_market_listings SET retired_ms=?1",
            params![ts],
        )
        .unwrap();
        assert!(check(&network, &product, None, None).is_empty());
    }

    #[test]
    fn a_spent_quota_is_not_a_broken_account() {
        let account = |state: Value| {
            let mut v = json!({"id":"p","name":"p","app":"codex"});
            v.as_object_mut()
                .unwrap()
                .extend(state.as_object().unwrap().clone());
            serde_json::from_value::<crate::models::ShareAppProvider>(v).unwrap()
        };
        let spent = account(json!({"quotaBlocked":true,"available":false}));
        assert_eq!(account_issue(&spent, false, 0), Some("quota"));
        let down = account(json!({"available":false}));
        assert_eq!(account_issue(&down, false, 0), Some("provider_unavailable"));
        let refused = account(
            json!({"quotaBlocked":true,"health":{"healthy":false,"requests":1,"successes":0,"failures":1,"lastStatusCode":401}}),
        );
        assert_eq!(account_issue(&refused, false, 0), Some("account_refused"));
        assert_eq!(account_issue(&account(json!({})), false, 0), None);
        assert_eq!(
            account_issue(&account(json!({})), true, 0),
            Some("provider_unavailable")
        );
    }

    #[test]
    fn a_reported_limit_ends_on_time_and_full_packages_block_nothing() {
        let ts = date("2026-12-23T00:00:00Z").unwrap();
        let account = |blocked: bool, quota: Value| {
            serde_json::from_value::<ShareAppProvider>(json!({"id":"p","name":"p","app":"codex",
                "available":!blocked,"quotaBlocked":blocked,"quota":quota}))
            .unwrap()
        };
        let limited = |availability: &str, end: &str| {
            account(
                true,
                json!({"status":"ok","availability":availability,"blockedUntil":end}),
            )
        };
        let short = limited("rate_limited", "2026-12-23T00:05:00Z");
        let limit = account_limit(&short, ts).unwrap();
        assert_eq!(limit.kind, "upstream_limited");
        assert_eq!(limit.until, Some(ts + 300_000));
        assert_eq!(account_issue(&short, false, ts), Some("quota"));
        assert_eq!(account_issue(&short, false, ts + 300_000), None);
        let spent = limited("quota_exhausted", "2026-12-24T00:00:00Z");
        assert_eq!(account_limit(&spent, ts).unwrap().kind, "window_exhausted");
        // Additive credit packages: several are used up, the account still answers.
        let full = account(
            false,
            json!({"queriedAt":ts,"status":"ok","availability":"available","tiers":[
                {"label":"package","scope":"account","utilization":100,"resetsAt":"2026-12-25T00:00:00Z"}]}),
        );
        assert!(account_limit(&full, ts).is_none());
        assert_eq!(account_issue(&full, false, ts), None);
    }
    #[test]
    fn default_expiry_prefers_the_weekly_account_reset() {
        let now = date("2026-12-23T00:00:00Z").unwrap();
        let tier = |label: &str, reset: &str, family: Option<&str>| {
            serde_json::from_value::<crate::models::ShareUpstreamQuotaTier>(json!({
                "label":label,"utilization":0.1,"resetsAt":reset,"modelFamily":family}))
            .unwrap()
        };
        assert_eq!(
            cycle_end(&[tier("1w", "2026-12-26T00:00:00Z", None)], now),
            date("2026-12-26T00:00:00Z")
        );
        let short = tier("five_hour", "2026-12-23T03:00:00Z", None);
        let week = tier("seven_day", "2026-12-26T00:00:00Z", None);
        let model = tier("Fable 7d", "2026-12-24T00:00:00Z", Some("fable"));
        let end = |tiers: &[_]| cycle_end(tiers, now);
        assert_eq!(
            end(&[short.clone(), model, week]),
            date("2026-12-26T00:00:00Z")
        );
        assert_eq!(end(&[short]), None);
        assert_eq!(end(&[tier("unknown", "2027-01-02T00:00:00Z", None)]), None);
        assert_eq!(
            end(&[tier("monthly", "2027-01-02T00:00:00Z", None)]),
            date("2027-01-02T00:00:00Z")
        );
        assert_eq!(end(&[tier("weekly", "2026-12-22T00:00:00Z", None)]), None);
        assert_eq!(
            end(&[
                tier("weekly", "2026-12-25T00:00:00Z", None),
                tier("30_day", "2027-01-02T00:00:00Z", None)
            ]),
            date("2026-12-25T00:00:00Z")
        );
    }
}
