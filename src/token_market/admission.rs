//! Supply is a live intersection, never a second enrollment queue. The signed
//! static descriptor is the sole issuer of execution identity. Only the Owner
//! can issue a verification and the seller remains the sole issuer of consent.
use super::*;
use crate::models::{
    ShareDescriptor as Share, ShareGrantManager, ShareProviderModelPolicy as Policy, ShareUserGrant,
};
use crate::store::AppStore;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use supply::{Product, Snapshot};

pub(super) const VERIFIED: &str = "router_verified";
const DAY: i64 = 86_400_000;
const NOTICE_WINDOW: i64 = 7 * DAY;

pub(crate) mod expiry;

/// Source checks that do not depend on a seller listing or an owner review.
pub(super) fn waiting(s: &Share) -> Option<&'static str> {
    if s.market_source.as_ref().and_then(|v| v.version) != Some(2) {
        return Some("upgrade_required");
    }
    Api::execution_problem(s)
}

pub(super) fn grant<'a>(s: &'a Share, market: &str) -> Option<&'a ShareUserGrant> {
    s.user_grants.get(market).filter(|g| {
        g.active
            && g.email == market
            && g.manager == ShareGrantManager::Manual
            && matches!(g.role.as_str(), "token_market" | "token_market_paused")
    })
}
/// Pre-approval is about the installed source. The independently issued
/// seller consent is checked by Listing on every allocation and permit.
pub(super) fn identity(install: &str, s: &Share, market: &str) -> Option<String> {
    if s.capacity_pool_id.is_empty() || s.market_source.as_ref()?.version != Some(2) {
        return None;
    }
    // One entry per installed App. APIs are granted separately, so a Client
    // that learns another one keeps a still-valid verification.
    let mut bindings = Vec::<Value>::new();
    for a in Api::ALL {
        if let Some(cap) = a.capability(s) {
            if bindings.iter().any(|v| v[0] == a.app()) {
                continue;
            }
            let p = a.provider(s)?;
            bindings.push(json!([
                a.app(),
                cap.supplier,
                a.source(s)?.binding,
                p.id,
                // The signed binding covers the fixed target or mode.
                // A filter update only narrows/expands live matching.
                match &p.model_policy {
                    Some(Policy::Single { upstream_model }) => json!(["single", upstream_model]),
                    Some(Policy::Passthrough { .. }) => json!("passthrough"),
                    None => Value::Null,
                }
            ]));
        }
    }
    if bindings.is_empty() {
        return None;
    }
    Some(hash(
        json!([
            install,
            s.share_id,
            s.owner_email.as_deref()?,
            s.capacity_pool_id,
            market,
            bindings
        ])
        .to_string(),
    ))
}
pub(crate) fn retire(c: &Connection, id: &str, reason: &str, ts: i64) -> Result<()> {
    c.execute("UPDATE token_market_verifications SET retired_ms=?2,reason=?3 WHERE share_id=?1 AND retired_ms IS NULL",params![id,ts,reason])?;
    Ok(())
}
/// Called only after the descriptor generation guard succeeds. A retire is
/// durable even if a future descriptor returns to the exact earlier binding.
pub(crate) fn publish(c: &Connection, install: &str, s: &Share) -> Result<()> {
    let raw = s.market_source.as_ref().map(encode).transpose()?;
    c.execute("UPDATE shares SET market_source_json=?2 WHERE share_id=?1 AND market_source_json IS NOT ?2",params![s.share_id,raw])?;
    // Do not allow a later heartbeat to resurrect a withdrawn identity.
    if let Some((op, market)) = c.query_row("SELECT operation,market FROM token_market_listings WHERE share_id=?1 AND retired_ms IS NULL AND applied_ms IS NOT NULL",params![s.share_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
        if !listing::Listing::read(c, install, s, &market)?.current {
            let ts = now();
            let why = listing::ended(s, &op, &market, ts);
            c.execute(
                "UPDATE token_market_listings SET retired_ms=?2,reason=?3 WHERE operation=?1",
                params![op, ts, why],
            )?;
            audit(c, "router", "listing_ended", &s.share_id, json!({"operation":op,"reason":why}), ts)?;
        }
    }
    let head=c.query_row("SELECT market,identity FROM token_market_verifications WHERE share_id=?1 AND retired_ms IS NULL",params![s.share_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
    if let Some((market, key)) = head
        && identity(install, s, &market).as_ref() != Some(&key)
    {
        let ts = now();
        retire(c, &s.share_id, "source_changed", ts)?;
        source_requests::stale_tx(c, &s.share_id, &key, ts)?;
    }
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct Review {
    id: i64,
    key: String,
    models: BTreeSet<String>,
    apis: BTreeSet<Api>,
    evidence: BTreeSet<String>,
    text: String,
    created: i64,
    until: i64,
    retired: Option<String>,
}
impl Review {
    pub(super) fn load(c: &Connection, id: &str) -> Result<Self> {
        // A reapproval after a lapsed grant is independent. Earlier reviews
        // can never spring back to life when the seller renews later.
        let v = c
            .batch_row(crate::db::By::Share,
                "SELECT id,identity,models,explanation,expires_ms,reason,apis,private_note,created_ms,share_id
            FROM token_market_verifications v WHERE id IN (
              SELECT (SELECT id FROM token_market_verifications WHERE share_id=k.value ORDER BY id DESC LIMIT 1)
              FROM json_each(?1) k)",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, key, models, text, until, retired, apis, note, created)) = v else {
            return Ok(Self::default());
        };
        Ok(Self {
            id,
            key,
            models: decode(&models)?,
            apis: decode(&apis)?,
            evidence: serde_json::from_str::<Value>(&note)
                .ok()
                .and_then(|v| {
                    v["evidence"]
                        .as_object()
                        .map(|m| m.keys().cloned().collect())
                })
                .unwrap_or_default(),
            text,
            created,
            until,
            retired,
        })
    }
    fn status(&self, ts: i64) -> &str {
        if self.id == 0 {
            "unverified"
        } else if let Some(v) = &self.retired {
            v
        } else if self.until <= ts {
            "expired"
        } else {
            "verified"
        }
    }
    /// The deadline of a check that still holds for this exact source.
    pub(super) fn valid_until(&self, key: &str, ts: i64) -> Option<i64> {
        (self.key == key && self.status(ts) == "verified").then_some(self.until)
    }
    fn expiring(&self, ts: i64) -> bool {
        self.status(ts) == "verified"
            && self.until - ts <= NOTICE_WINDOW.min((self.until - self.created) / 2)
    }
    fn public(&self, ts: i64) -> Option<Value> {
        (self.status(ts) == "verified")
            .then(|| json!({"apis":self.apis,"models":self.models,"explanation":self.text,"expiresMs":self.until,"expiring":self.expiring(ts)}))
    }
}

pub(crate) fn badges(c: &Connection, market: &str, ts: i64) -> Result<HashMap<String, Value>> {
    let mut stmt = c.prepare(
        "SELECT share_id,models,explanation,expires_ms FROM token_market_verifications v
      WHERE retired_ms IS NULL AND expires_ms>?1 AND market=?2",
    )?;
    let mut result = HashMap::new();
    for item in stmt.query_map(params![ts, market], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (id, models, text, end) = item?;
        result.insert(id, badge(&models, &text, end)?);
    }
    Ok(result)
}

/// What anyone may read of a check: no note, no reviewer.
fn badge(models: &str, text: &str, end: i64) -> Result<Value> {
    Ok(json!({"models":decode::<Vec<String>>(models)?,"explanation":text,"expiresMs":end}))
}

/// `badges` for one page. A key is a Share or a daily offer on it, the answer
/// names it by its place in the page.
pub(crate) fn badges_for(
    c: &Connection,
    market: &str,
    keys: &[String],
    ts: i64,
) -> Result<Vec<(usize, Value)>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = c.prepare(
        "SELECT page.key,v.models,v.explanation,v.expires_ms FROM json_each(?3) page
         LEFT JOIN share_daily_offers o ON o.id=page.value
         JOIN token_market_verifications v ON v.share_id=COALESCE(o.share_id,page.value)
         WHERE v.retired_ms IS NULL AND v.expires_ms>?1 AND v.market=?2",
    )?;
    let mut result = Vec::new();
    for item in stmt.query_map(params![ts, market, json!(keys).to_string()], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })? {
        let (index, models, text, end) = item?;
        result.push((index as usize, badge(&models, &text, end)?));
    }
    Ok(result)
}
#[derive(Clone)]
pub(super) struct Source {
    pub search: search::Support,
    pub listing: listing::Listing,
    review: Review,
    key: Option<String>,
}
impl Source {
    pub(super) fn load(c: &Connection, install: &str, s: &Share, market: &str) -> Result<Self> {
        let mut review = Review::load(c, &s.share_id)?;
        let key = identity(install, s, market);
        if review.id != 0 && review.retired.is_none() && key.as_ref() != Some(&review.key) {
            review.retired = Some("source_changed".into());
        }
        Ok(Self {
            search: search::Support::load(c, install, &s.share_id)?,
            listing: listing::Listing::read(c, install, s, market)?,
            review,
            key,
        })
    }
    pub fn route(&self, s: &Share, api: Api, model: &str, ts: i64) -> Option<&'static str> {
        if self.review.status(ts) == "verified" && self.review.models.contains(model) {
            return (self.review.apis.contains(&api) && api.capability(s)?.supplier == VERIFIED)
                .then_some(VERIFIED);
        }
        let id = api.capability(s)?.supplier.as_str();
        (id != VERIFIED).then_some(id)
    }
    pub fn manual_evidence(&self, api: Api, model: &str, ts: i64) -> bool {
        self.review.status(ts) == "verified"
            && self.review.models.contains(model)
            && self.review.apis.contains(&api)
            && self.review.evidence.contains(model)
    }
    pub fn proof(
        &self,
        s: &Share,
        supplier: &str,
        api: Api,
    ) -> Option<crate::ingress_context::MarketAdmission> {
        let x = api.source(s)?;
        Some(crate::ingress_context::MarketAdmission {
            supplier: supplier.to_owned(),
            binding: x.binding.clone(),
            consent: x.consent.clone()?,
            verification: (supplier == VERIFIED).then_some(self.review.id),
            valid_until: (supplier == VERIFIED).then_some(self.review.until),
        })
    }
    pub fn badge(&self, ts: i64) -> Option<Value> {
        self.review.public(ts)
    }
    pub fn expiring(&self, ts: i64) -> bool {
        self.review.expiring(ts)
    }
    pub fn listed_verified(&self, s: &Share, market: &str, ts: i64) -> bool {
        grant(s, market).is_some_and(|g| g.policy.expires_at.is_none_or(|end| end > ts))
            && self.review.apis.iter().any(|a| {
                self.review
                    .models
                    .iter()
                    .any(|m| self.listing.covers(s, *a, VERIFIED, m))
            })
    }
    pub fn boundary(&self) -> i64 {
        if self.review.status(now()) == "verified" {
            self.review.until
        } else {
            i64::MAX
        }
    }
    pub fn waiting(&self, s: &Share, ts: i64) -> &'static str {
        if let Some(reason) = waiting(s) {
            return reason;
        }
        if self.review.status(ts) == "expired" {
            return "verification_expired";
        }
        if self.review.status(ts) == "revoked" {
            return "verification_revoked";
        }
        if self.review.status(ts) != "verified"
            && Api::ALL
                .into_iter()
                .any(|a| a.capability(s).is_some_and(|c| c.supplier == VERIFIED))
        {
            return "verification_required";
        }
        "market_waiting"
    }
    pub fn mismatch(&self, s: &Share, products: &[Product], ts: i64) -> &'static str {
        let fallback = self.waiting(s, ts);
        if fallback != "market_waiting" {
            return fallback;
        }
        let mut reason = fallback;
        for p in products.iter().filter(|p| p.enabled) {
            for a in Api::ALL {
                let Some(id) = self.route(s, a, &p.model, ts) else {
                    continue;
                };
                if !p.effective.get(id).is_some_and(|r| r.contains(&a)) {
                    continue;
                }
                let Some(v) = a.provider(s) else { continue };
                if !a.enabled(s) || !v.enabled {
                    if reason == fallback {
                        reason = "binding_missing";
                    }
                } else {
                    reason = "model_mismatch";
                }
            }
        }
        reason
    }
}
impl Snapshot {
    pub(super) fn source(
        &self,
        c: &Connection,
        i: &str,
        s: &Share,
        market: &str,
    ) -> Result<Source> {
        if let Some(v) = self.sources.borrow().get(&s.share_id) {
            return Ok(v.clone());
        }
        let v = Source::load(c, i, s, market)?;
        self.sources
            .borrow_mut()
            .insert(s.share_id.clone(), v.clone());
        Ok(v)
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Decision {
    share_id: String,
    expected_version: i64,
    identity: String,
    models: BTreeSet<String>,
    apis: BTreeSet<Api>,
    explanation: String,
    #[serde(default)]
    private_note: String,
    expires_ms: i64,
    #[serde(default)]
    manual_evidence: BTreeMap<String, String>,
}

fn plain(text: &str) -> bool {
    let lower = text.to_lowercase();
    let secret = [
        "@", "http:", "https:", "www.", "://", "sk-", "tm_live_", "bearer ", "api_key", "apikey",
        "password", "<", ">", "token=", "邮箱", "密码",
    ];
    !text.trim().is_empty() && text.chars().count() <= 200 && !text.chars().any(|c| {
        c.is_control()
            || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) && !secret.iter().any(|v| lower.contains(v))
        && !lower
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            .any(|w| w.len() >= 28)
        && !lower
            .split('.')
            .skip(1)
            .any(|part| part.bytes().take_while(u8::is_ascii_alphabetic).count() >= 2)
}

pub(super) fn issue(s: &Share, market: &str, ts: i64) -> Option<&'static str> {
    let g = grant(s, market)?;
    if g.role != "token_market" {
        Some("reconfirm")
    } else if g.policy.expires_at.is_some_and(|v| v <= ts) {
        Some("grant_expired")
    } else if !Api::ALL.into_iter().any(|api| {
        api.enabled(s)
            && api
                .provider(s)
                .is_some_and(|p| p.enabled && p.model_policy.is_some())
            && (g.policy.allowed_apps.is_empty()
                || g.policy.allowed_apps.iter().any(|a| a == api.app()))
    }) {
        Some("binding_missing")
    } else if let Some(reason) = Api::execution_problem(s) {
        Some(reason)
    } else if s.contract_version < 16 {
        Some("upgrade_required")
    } else if s.free_access {
        Some("free_share")
    } else if s.personal_only == Some(true) {
        Some("personal_only")
    } else if s.owner_email.is_none() || s.capacity_pool_id.is_empty() {
        Some("owner_missing")
    } else if s.share_status != "active" || supply::date(&s.expires_at).is_some_and(|t| t <= ts) {
        Some("inactive")
    } else {
        None
    }
}
fn changed() -> AppError {
    AppError::Conflict("market source, consent, verification or settings changed".into())
}

pub(super) struct Batch<'a> {
    pub store: &'a AppStore,
    pub products: &'a [Product],
    pub decisions: &'a [Decision],
    pub ts: i64,
}
impl Batch<'_> {
    /// Preview substitutes ephemeral decisions into its own snapshot. Writes
    /// are executed only in the settings transaction after the live checks.
    pub fn apply(
        &self,
        c: &Connection,
        net: &Snapshot,
        commit: Option<(&str, &str)>,
    ) -> Result<()> {
        let market = &self.store.market_email;
        let mut ids = BTreeSet::new();
        if self.decisions.len() > 50 {
            return Err(invalid("too many verification decisions"));
        }
        for d in self.decisions {
            if !ids.insert(&d.share_id)
                || d.apis.is_empty()
                || d.models.is_empty()
                || d.models.len() > 100
                || !plain(&d.explanation)
                || d.private_note.chars().count() > 1000
                || d.expires_ms <= self.ts
                || d.expires_ms > self.ts + 90 * 86_400_000
                || d.manual_evidence.iter().any(|(k, v)| {
                    !d.models.contains(k) || v.trim().is_empty() || v.chars().count() > 500
                })
            {
                return Err(invalid(
                    "invalid scope, explanation, evidence or validity (maximum 90 days)",
                ));
            }
            let items = crate::store::select_shares(c, None, None, Some(&d.share_id))?;
            let (install, s) = items.first().ok_or_else(changed)?;
            let mut v = Source::load(c, install, s, market)?;
            if v.review.id != d.expected_version
                || v.key.as_ref() != Some(&d.identity)
                || s.free_access
                || s.share_status != "active"
                || authority::state(
                    c,
                    install,
                    &s.share_id,
                    s.owner_email.as_deref().unwrap_or_default(),
                    market,
                )?
                .is_some_and(|(_, step)| step != "removed")
                || crate::store::get_active_share_edit(c, &s.share_id)?.is_some()
            {
                return Err(changed());
            }
            for &api in &d.apis {
                let p = api
                    .provider(s)
                    .filter(|p| {
                        p.enabled
                            && api.enabled(s)
                            && api.capability(s).is_some_and(|c| c.supplier == VERIFIED)
                    })
                    .ok_or_else(changed)?;
                for model in &d.models {
                    let product = self
                        .products
                        .iter()
                        .find(|x| &x.model == model && x.sources.contains_key(VERIFIED))
                        .ok_or_else(changed)?;
                    if !supply::allowed(model, p)
                        || self
                            .store
                            .is_requested_model_blocked(&s.share_id, api.app(), model)
                        || !product
                            .effective
                            .get(VERIFIED)
                            .is_some_and(|x| x.contains(&api))
                    {
                        return Err(changed());
                    }
                    // Renewing an existing scope does not put an unpriced model back on sale.
                    if v.review.retired.is_some()
                        || !v.review.models.contains(model)
                        || !v.review.apis.contains(&api)
                    {
                        supply::require_price(c, self.store, product, self.ts)?;
                    }
                    if matches!(p.model_policy, Some(Policy::Passthrough { .. })) {
                        match self.store.catalogs.market_support(
                            &s.share_id,
                            install,
                            s.config_revision,
                            api.app(),
                            &p.id,
                            model,
                        ) {
                            Some((true, _)) => (),
                            None if d.manual_evidence.contains_key(model) => (),
                            None => {
                                return Err(invalid(
                                    "verification evidence required: no catalog record",
                                ));
                            }
                            Some(_) => {
                                return Err(invalid(
                                    "the source catalog does not offer this model",
                                ));
                            }
                        }
                    }
                }
            }
            let mut id = -1;
            if let Some((actor, op)) = commit {
                let bindings = d
                    .apis
                    .iter()
                    .map(|a| Ok((*a, &a.source(s).ok_or_else(changed)?.binding)))
                    .collect::<Result<BTreeMap<_, _>>>()?;
                retire(c, &s.share_id, "superseded", self.ts)?;
                c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,apis,models,explanation,private_note,actor,operation,created_ms,expires_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![s.share_id,install,market.as_str(),d.identity,s.owner_email,encode(&bindings)?,encode(&d.apis)?,encode(&d.models)?,d.explanation.trim(),encode(&json!({"note":d.private_note,"evidence":d.manual_evidence}))?,actor,op,self.ts,d.expires_ms])?;
                id = c.last_insert_rowid();
                audit(
                    c,
                    actor,
                    "verify_source",
                    &s.share_id,
                    json!({"version":id,"operation":op,"apis":d.apis,"models":d.models,"expiresMs":d.expires_ms}),
                    self.ts,
                )?;
                let renewed = v.review.valid_until(&d.identity, self.ts);
                source_requests::approve_tx(
                    c,
                    s,
                    &d.identity,
                    renewed.map(|_| d.expires_ms),
                    self.ts,
                )?;
            }
            v.review = Review {
                id,
                key: d.identity.clone(),
                models: d.models.clone(),
                apis: d.apis.clone(),
                evidence: d.manual_evidence.keys().cloned().collect(),
                text: d.explanation.trim().into(),
                created: self.ts,
                until: d.expires_ms,
                retired: None,
            };
            net.sources.borrow_mut().insert(s.share_id.clone(), v);
        }
        Ok(())
    }
}

pub(in crate::token_market) fn impact(
    items: &[(String, Share)],
    before: &supply::Projection,
    after: &supply::Projection,
) -> Value {
    fn matched(p: &supply::Projection) -> BTreeSet<&str> {
        p.rows
            .iter()
            .filter(|r| r["matched"] == true)
            .filter_map(|r| r["shareId"].as_str())
            .collect()
    }
    let existing = matched(before);
    let proposed = matched(after);
    let mut owners = BTreeSet::new();
    let mut previous = BTreeSet::new();
    let mut pools = BTreeSet::new();
    for (_, s) in items {
        let id = s.share_id.as_str();
        if existing.contains(id) {
            if !s.capacity_pool_id.is_empty() {
                previous.insert(&s.capacity_pool_id);
            }
        } else if proposed.contains(id) {
            if let Some(o) = &s.owner_email {
                owners.insert(o);
            }
            if !s.capacity_pool_id.is_empty() {
                pools.insert(&s.capacity_pool_id);
            }
        }
    }
    json!({"added":proposed.difference(&existing).count(),"lost":existing.difference(&proposed).count(),
        "sellers":owners.len(),"pools":pools.difference(&previous).count(),
        "beforeReady":before.pools,"afterReady":after.pools})
}

use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
/// Every source this site has reviewed, newest decision only. A lapsed one
/// stays a month, so the owner can renew it.
pub(super) async fn list(State(s): State<crate::ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    let actor = control::reader(&s, &h, true).await?;
    let c = s.store.conn.lock().await;
    let ts = now();
    crate::market_finance_auth::require_live_session_tx(&c, &actor, &time(ts)?)?;
    Ok(Json(
        json!({"items": reviewed(&c, &s.store.market_email, ts)?,"requests": source_requests::queue(&c,&s.store.market_email,ts)?}),
    ))
}
fn reviewed(c: &Connection, market: &str, ts: i64) -> Result<Vec<Value>> {
    let ids = c
        .prepare(
            "SELECT share_id FROM token_market_verifications v WHERE market=?1
              AND id=(SELECT max(id) FROM token_market_verifications WHERE share_id=v.share_id)
              AND min(coalesce(retired_ms,expires_ms),expires_ms)>?2
             ORDER BY retired_ms IS NOT NULL,expires_ms,id LIMIT 500",
        )?
        .query_map(params![market, ts - 30 * 86_400_000], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    let mut items = Vec::new();
    for id in ids {
        let item = match crate::store::observed_shares(c, None, Some(&id)) {
            Err(e) if e.code() == Some("share_unavailable") => continue,
            result => result?.pop(),
        };
        let Some((install, share)) = item else {
            continue;
        };
        let v = Source::load(c, &install, &share, market)?;
        items.push(json!({"shareId":id,"subdomain":share.subdomain,"status":v.review.status(ts),
            "listed":v.listed_verified(&share,market,ts),"expiring":v.expiring(ts),
            "apis":v.review.apis,"models":v.review.models,"explanation":v.review.text,"expiresMs":v.review.until}));
    }
    Ok(items)
}
pub(super) async fn lookup(
    State(s): State<crate::ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let actor = control::reader(&s, &h, true).await?;
    let c = s.store.conn.lock().await;
    crate::market_finance_auth::require_live_session_tx(&c, &actor, &time(now())?)?;
    let (i, share) = crate::store::select_shares(&c, None, None, Some(&id))?
        .pop()
        .ok_or_else(changed)?;
    let v = Source::load(&c, &i, &share, &s.store.market_email)?;
    let apis: Vec<_> = Api::ALL
        .into_iter()
        .filter(|a| {
            a.enabled(&share) && a.capability(&share).is_some_and(|x| x.supplier == VERIFIED)
        })
        .collect();
    if v.key.is_none() || apis.is_empty() {
        return Err(invalid("no eligible custom source for this Share ID"));
    }
    let sources:Vec<_>=apis.iter().filter_map(|a|{let x=a.source(&share)?;Some(json!({"api":a,"profile":x.profile,"driver":x.driver,"policy":a.provider(&share)?.model_policy}))}).collect();
    Ok(Json(
        json!({"shareId":share.share_id,"subdomain":share.subdomain,"version":v.review.id,"identity":v.key,"apis":apis,"sources":sources,"current":v.badge(now())}),
    ))
}

#[cfg(test)]
pub(super) mod tests {
    mod renewal;
    use super::*;
    use crate::models::{MarketSource, ShareAppProvider as Provider};
    const RESP: &str = "http.openai_responses";
    const MARKET: &str = "token@router.test";
    pub(in crate::token_market) fn sample() -> Share {
        let mut s:Share=serde_json::from_value(json!({"shareId":"a","shareName":"A","ownerEmail":"owner@example.test",
          "subdomain":"a--b","capacityPoolId":"p","contractVersion":16,"appType":"codex","tokenLimit":-1,
          "tokensUsed":0,"requestsCount":0,"shareStatus":"active","createdAt":"2026-01-01T00:00:00Z","expiresAt":"2099-01-01T00:00:00Z"})).unwrap();
        s.support.codex = true;
        s.bindings.insert("codex".into(), "provider".into());
        s.app_providers.codex.push(Provider {
            app: "codex".into(),
            id: "provider".into(),
            enabled: true,
            provider_type: Some("codex".into()),
            model_policy: Some(Policy::Single {
                upstream_model: "astra".into(),
            }),
            ..Default::default()
        });
        s.market_source = Some(MarketSource {
            execution: Some(crate::models::MarketExecution {
                revision: 2,
                apis: vec!["responses".into()],
            }),
            version: Some(2),
            listing: None,
            interfaces: Default::default(),
            profile: "codex.custom_http".into(),
            driver: RESP.into(),
            provider: "provider".into(),
            protocol: "open_ai_responses".into(),
            binding: "a".repeat(64),
            consent: Some("b".repeat(64)),
        });
        s.user_grants.insert(
            MARKET.into(),
            serde_json::from_value(json!({"email":MARKET,"role":"token_market","active":true}))
                .unwrap(),
        );
        s
    }
    #[test]
    fn adding_a_buyer_operation_preserves_the_existing_verification_identity() {
        let mut s = sample();
        let x = s.market_source.as_mut().unwrap();
        x.driver = "http.openai_chat".into();
        x.protocol = "open_ai_chat".into();
        x.execution.as_mut().unwrap().apis = vec!["chat".into()];
        let before = identity("i", &s, MARKET).unwrap();
        assert!(Api::Chat.capability(&s).is_some());
        assert!(Api::Responses.capability(&s).is_none());
        s.market_source.as_mut().unwrap().execution = Some(crate::models::MarketExecution {
            revision: 2,
            apis: vec!["responses".into(), "chat".into()],
        });
        assert_eq!(identity("i", &s, MARKET).as_ref(), Some(&before));
        assert!(Api::Responses.capability(&s).is_some());
        assert!(Api::Responses.requires_receipt(&s));
        assert!(!Api::Chat.requires_receipt(&s));
    }
    #[test]
    fn only_exact_profile_driver_pairs_are_admitted() {
        let origin = |s: &Share| Api::Responses.capability(s).map(|v| v.supplier.as_str());
        let mut s = sample();
        assert_eq!(origin(&s), Some(VERIFIED));
        s.market_source.as_mut().unwrap().profile = "codex.minimax_cn".into();
        assert_eq!(origin(&s), None, "this profile is passthrough only");
        s.app_providers.codex[0].model_policy = Some(Policy::Passthrough {
            request_filter: None,
        });
        assert_eq!(origin(&s), Some("minimax_cn"));
        s.market_source.as_mut().unwrap().profile = "codex.openai_api_key".into();
        assert_eq!(origin(&s), Some("codex"));
        s.market_source.as_mut().unwrap().driver = "oauth.openai_codex".into();
        assert_eq!(origin(&s), None);
        s.market_source = None;
        assert_eq!(origin(&s), None);
        s.app_providers.codex[0].provider_type = Some("codex_oauth".into());
        assert_eq!(origin(&s), None);
        s.app_providers.codex.push(s.app_providers.codex[0].clone());
        assert_eq!(origin(&s), None);
    }
    #[test]
    fn listing_requires_the_exact_lifecycle_api_binding_and_model() {
        let mut s = sample();
        let target = crate::models::MarketTarget {
            api: "responses".into(),
            model: "astra".into(),
            supplier: VERIFIED.into(),
            binding: "a".repeat(64),
            follow: false,
        };
        let mut state = listing::Listing {
            targets: vec![target],
            declined: vec![("responses".into(), "seen".into())],
            current: false,
            ..Default::default()
        };
        s.market_source.as_mut().unwrap().listing = Some("operation".into());
        let covers =
            |state: &listing::Listing, api, model: &str| state.covers(&s, api, VERIFIED, model);
        assert!(!covers(&state, Api::Responses, "astra"));
        state.current = true;
        assert!(covers(&state, Api::Responses, "astra"));
        assert!(!covers(&state, Api::Responses, "next"));
        state.targets[0].follow = true;
        assert!(covers(&state, Api::Responses, "next"));
        assert!(!covers(&state, Api::Responses, "seen"));
        assert!(!covers(&state, Api::Chat, "next"));
        assert!(!state.covers(&s, Api::Responses, "codex", "next"));
        state.targets[0].binding = "c".repeat(64);
        assert!(!covers(&state, Api::Responses, "astra"));
    }
    #[test]
    fn consent_scope_prevents_alias_recycling() {
        let mut s = sample();
        let key = identity("i", &s, MARKET).unwrap();
        s.share_name = "renamed".into();
        s.config_revision += 1;
        s.user_grants.get_mut(MARKET).unwrap().revision += 1;
        assert_eq!(identity("i", &s, MARKET), Some(key.clone()));
        assert_ne!(identity("new", &s, MARKET), Some(key.clone()));
        for field in ["share", "pool", "owner", "target", "binding"] {
            let mut v = s.clone();
            match field {
                "share" => v.share_id.push('2'),
                "pool" => v.capacity_pool_id.push('2'),
                "owner" => v.owner_email = Some("other".into()),
                "grant" => v.market_source.as_mut().unwrap().consent = Some("f".repeat(64)),
                "target" => {
                    v.app_providers.codex[0].model_policy = Some(Policy::Single {
                        upstream_model: "astra-new".into(),
                    })
                }
                _ => v.market_source.as_mut().unwrap().binding = "c".repeat(64),
            }
            assert_ne!(identity("i", &v, MARKET), Some(key.clone()), "{field}");
        }
        s.user_grants
            .get_mut(MARKET)
            .unwrap()
            .email
            .push_str(".example");
        assert!(grant(&s, MARKET).is_none());
        s.user_grants.get_mut(MARKET).unwrap().email = MARKET.into();
        s.user_grants.get_mut(MARKET).unwrap().role = "token_market_fake".into();
        assert!(grant(&s, MARKET).is_none());
    }
    #[test]
    fn the_owner_sees_the_newest_review_of_each_source() {
        let c = crate::test_support::database().unwrap();
        let day = 86_400_000;
        c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,client_activated_at)
            VALUES('i','i','linux','1','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','fixture','2026-01-01T00:00:00Z')",[]).unwrap();
        for id in ["live", "ended", "revoked", "old", "elsewhere"] {
            c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at,subdomain)
                VALUES(?1,?1,'i',?1,'o@example.test','codex',-1,0,0,'active','2026-01-01T00:00:00Z','2099-01-01T00:00:00Z','2026-01-01T00:00:00Z',?1)",params![id]).unwrap();
        }
        let add = |id: &str, market: &str, op: &str, until: i64, retired: Option<&str>| {
            let retired_ms = retired.map(|_| 40 * day);
            c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,models,explanation,private_note,actor,operation,created_ms,expires_ms,retired_ms,reason) VALUES(?1,'i',?2,'k','o','a','[\"m\"]','ok','owner-only','u',?3,1,?4,?5,?6)",
                params![id,market,op,until,retired_ms,retired]).unwrap();
        };
        add("live", MARKET, "1", 60 * day, Some("superseded"));
        add("live", MARKET, "2", 45 * day, None);
        add("ended", MARKET, "3", 39 * day, None);
        add("revoked", MARKET, "4", 90 * day, Some("revoked"));
        add("old", MARKET, "5", 5 * day, None);
        add("elsewhere", "token@other.test", "6", 90 * day, None);
        let rows = reviewed(&c, MARKET, 41 * day).unwrap();
        let ids: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r["shareId"].as_str().unwrap(),
                    r["expiresMs"].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            ids,
            [
                ("ended", 39 * day),
                ("live", 45 * day),
                ("revoked", 90 * day)
            ]
        );
        // These bare Shares no longer match what was reviewed.
        assert_eq!(rows[1]["status"], "source_changed");
        assert_eq!(rows[2]["status"], "revoked");
        assert_eq!(rows[1]["listed"], false);
        assert!(!json!(rows).to_string().contains("owner-only"));
    }
    #[test]
    fn review_expires_exclusively_and_retirement_survives_switch_back() {
        let c = crate::test_support::database().unwrap();
        let mut s = sample();
        let key = identity("i", &s, MARKET).unwrap();
        c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,consent,models,explanation,private_note,actor,operation,created_ms,expires_ms) VALUES('a','i',?1,?2,'o','a','b','[\"astra\"]','ok','owner-only','u','op',10,20)",params![MARKET,key]).unwrap();
        let origin = |s: &Share| Source::load(&c, "i", s, MARKET).unwrap();
        let v = origin(&s);
        assert_eq!(v.route(&s, Api::Responses, "astra", 19), Some(VERIFIED));
        assert_eq!(v.route(&s, Api::Responses, "astra", 20), None);
        assert_eq!(v.route(&s, Api::Responses, "astra-new", 19), None);
        assert!(!v.badge(19).unwrap().to_string().contains("owner-only"));
        assert!(v.badge(20).is_none());
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms,expires_ms)
            VALUES('op','a','i','o','s',?1,'p','[]',10,11,15)", params![MARKET]).unwrap();
        // The end of a listing says nothing about the source.
        assert!(origin(&s).badge(15).is_some());
        assert_eq!(badges(&c, MARKET, 15).unwrap().len(), 1);
        publish(&c, "i", &s).unwrap();
        let ended: (bool, String) = c
            .query_row(
                "SELECT retired_ms IS NOT NULL,reason FROM token_market_listings",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(ended, (true, "source_changed".into()));
        assert!(origin(&s).badge(17).is_some());
        let old = s.clone();
        s.market_source.as_mut().unwrap().binding = "c".repeat(64);
        publish(&c, "i", &s).unwrap();
        publish(&c, "i", &old).unwrap();
        assert_eq!(origin(&old).route(&s, Api::Responses, "astra", 19), None);
        assert!(badges(&c, MARKET, 19).unwrap().is_empty());
    }
    #[test]
    fn preview_counts_only_new_pools_and_separates_removed_grants() {
        let items: Vec<_> = [("a", "one"), ("b", "one"), ("c", "two"), ("d", "three")]
            .into_iter()
            .map(|(id, pool)| {
                let mut share = sample();
                share.share_id = id.to_string();
                share.capacity_pool_id = pool.to_string();
                ("i".to_owned(), share)
            })
            .collect();
        let projection = |live: &[&str]| supply::Projection {
            rows: items
                .iter()
                .map(|(_, s)| {
                    json!({"shareId":s.share_id,
            "authorized":true, "matched":live.contains(&s.share_id.as_str()),"reason":"offline"})
                })
                .collect(),
            ..Default::default()
        };
        let result = impact(
            &items,
            &projection(&["a", "d"]),
            &projection(&["a", "b", "c"]),
        );
        assert_eq!(result["added"], 2);
        assert_eq!(result["lost"], 1);
        assert_eq!(result["pools"], 1);
        assert_eq!(result["sellers"], 1);
    }

    #[test]
    fn expired_or_paused_grants_are_actionable_without_runtime_evidence() {
        let mut share = sample();
        share.user_grants.get_mut(MARKET).unwrap().policy.expires_at = Some(100);
        assert_eq!(issue(&share, MARKET, 99), None);
        assert_eq!(issue(&share, MARKET, 100), Some("grant_expired"));
        share.user_grants.get_mut(MARKET).unwrap().role = "token_market_paused".into();
        assert_eq!(issue(&share, MARKET, 99), Some("reconfirm"));
        share.user_grants.get_mut(MARKET).unwrap().role = "token_market".into();
        share.support.codex = false;
        assert_eq!(issue(&share, MARKET, 99), Some("binding_missing"));
    }

    const TS: i64 = 1_800_000_000_000;
    fn user(id: &str, email: &str) -> crate::models::AuthSession {
        let at = chrono::DateTime::from_timestamp_millis(TS).unwrap();
        crate::models::AuthSession {
            financial_proof_id: None,
            session_id: format!("session-{id}"),
            user_id: id.into(),
            email: email.into(),
            auth_source_kind: "auth_device".into(),
            auth_source_id: format!("device-{id}"),
            access_token_hash: format!("access-{id}"),
            refresh_token_hash: format!("refresh-{id}"),
            access_expires_at: at + chrono::Duration::days(1),
            refresh_expires_at: at + chrono::Duration::days(2),
            created_at: at,
            last_used_at: at,
        }
    }
    fn ask(
        c: &Connection,
        s: &Share,
        u: &crate::models::AuthSession,
        model: &str,
        note: &str,
        ts: i64,
    ) -> Result<Value> {
        // A request belongs to a stored Share, as it does in the running Router.
        c.execute("INSERT OR IGNORE INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,client_activated_at)
            VALUES('i','i','linux','1','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','fixture','2026-01-01T00:00:00Z')",[])?;
        c.execute("INSERT OR IGNORE INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at,subdomain)
            VALUES(?1,?1,'i',?1,?2,'codex',-1,0,0,'active','2026-01-01T00:00:00Z','2099-01-01T00:00:00Z','2026-01-01T00:00:00Z',?1)",params![s.share_id,u.email])?;
        source_requests::ask_tx(
            c,
            u,
            "i",
            s,
            MARKET,
            source_requests::Ask {
                models: vec![model.into()],
                note: note.into(),
            },
            ts,
        )
    }

    #[test]
    fn source_review_asks_once_and_never_makes_the_source_sellable() {
        let c = crate::test_support::database().unwrap();
        let s = sample();
        let u = user("seller", "seller@example.org");
        let before = Source::load(&c, "i", &s, MARKET).unwrap();
        assert_eq!(before.waiting(&s, TS), "verification_required");
        let first = ask(&c, &s, &u, "astra", "upstream operator", TS).unwrap();
        let id = first["request"]["id"].as_str().unwrap();
        let second = ask(&c, &s, &u, "astra", "upstream operator", TS + 1).unwrap();
        assert_eq!(second["request"]["id"], id);
        assert_eq!(second["existing"], true);
        let signals: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM operator_alert_signal_outbox WHERE entity_kind='token_source_request' AND entity_id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(signals, 1);
        let after = Source::load(&c, "i", &s, MARKET).unwrap();
        assert_eq!(after.waiting(&s, TS), "verification_required");
        assert_eq!(after.route(&s, Api::Responses, "astra", TS), None);
        assert!(after.badge(TS).is_none());
        assert_eq!(
            source_requests::view(&c, &u.user_id, "i", &s, MARKET)
                .unwrap()
                .unwrap()["state"],
            "open"
        );
    }

    #[test]
    fn source_review_decline_notice_twenty_four_hours_and_identity_change() {
        let c = crate::test_support::database().unwrap();
        let mut s = sample();
        let seller = user("seller", "seller@example.org");
        let owner = user("owner", "owner@example.org");
        let first = ask(&c, &s, &seller, "astra", "", TS).unwrap();
        let id = first["request"]["id"].as_str().unwrap().to_owned();
        source_requests::decline_tx(
            &c,
            &owner,
            &id,
            source_requests::Decline {
                reason: "catalog proof is missing".into(),
            },
            TS + 10,
        )
        .unwrap();
        let outcome: (String, String) = c
            .query_row(
                "SELECT outcome,reason FROM token_source_requests WHERE id=?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            outcome,
            ("declined".into(), "catalog proof is missing".into())
        );
        let notices: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='token_source_declined' AND dedupe_key=?1",
                params![format!("token-source-request:{id}:declined")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(notices, 1);
        assert!(ask(&c, &s, &seller, "astra", "", TS + 100).is_err());
        let retry = TS + 10 + source_requests::RETRY_AFTER_MS;
        assert!(ask(&c, &s, &seller, "astra", "", retry).is_ok());

        let c = crate::test_support::database().unwrap();
        let first = ask(&c, &s, &seller, "astra", "", TS).unwrap();
        source_requests::decline_tx(
            &c,
            &owner,
            first["request"]["id"].as_str().unwrap(),
            source_requests::Decline {
                reason: "not enough proof".into(),
            },
            TS + 10,
        )
        .unwrap();
        s.app_providers.codex[0].model_policy = Some(Policy::Single {
            upstream_model: "astra-new".into(),
        });
        assert!(ask(&c, &s, &seller, "astra-new", "", TS + 100).is_ok());
    }

    #[test]
    fn source_review_identity_change_stales_the_old_open_request() {
        let c = crate::test_support::database().unwrap();
        let mut s = sample();
        let u = user("seller", "seller@example.org");
        let first = ask(&c, &s, &u, "astra", "", TS).unwrap();
        let id = first["request"]["id"].as_str().unwrap().to_owned();
        s.market_source.as_mut().unwrap().binding = "c".repeat(64);
        assert!(
            source_requests::view(&c, &u.user_id, "i", &s, MARKET)
                .unwrap()
                .is_none()
        );
        assert!(ask(&c, &s, &u, "astra", "", TS + 1).is_ok());
        let outcome: String = c
            .query_row(
                "SELECT outcome FROM token_source_requests WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outcome, "stale");
    }

    #[test]
    fn source_review_approval_closes_once_and_notifies_the_seller_once() {
        let c = crate::test_support::database().unwrap();
        let s = sample();
        let u = user("seller", "seller@example.org");
        let key = identity("i", &s, MARKET).unwrap();
        let first = ask(&c, &s, &u, "astra", "", TS).unwrap();
        let id = first["request"]["id"].as_str().unwrap().to_owned();
        source_requests::approve_tx(&c, &s, &key, None, TS + 10).unwrap();
        source_requests::approve_tx(&c, &s, &key, None, TS + 11).unwrap();
        let outcome: String = c
            .query_row(
                "SELECT outcome FROM token_source_requests WHERE id=?1",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outcome, "approved");
        let notices: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind='token_source_verified' AND dedupe_key=?1",
                params![format!("token-source-request:{id}:approved")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(notices, 1);
        let before: i64 = c
            .query_row("SELECT COUNT(*) FROM market_notification_outbox", [], |r| {
                r.get(0)
            })
            .unwrap();
        source_requests::approve_tx(&c, &s, &key, None, TS + 12).unwrap();
        let after: i64 = c
            .query_row("SELECT COUNT(*) FROM market_notification_outbox", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            before, after,
            "verification without an open request sends no notice"
        );
    }

    #[test]
    fn source_review_rejects_noncustom_key_notes_and_the_sixth_open_request() {
        let c = crate::test_support::database().unwrap();
        let mut s = sample();
        let u = user("seller", "seller@example.org");
        assert!(ask(&c, &s, &u, "astra", "sk-secretsecret", TS).is_err());
        assert!(ask(&c, &s, &u, "astra", "Bearer abcdefabcdefabcdef", TS).is_err());
        s.market_source = None;
        assert!(ask(&c, &s, &u, "astra", "", TS).is_err());
        for n in 0..5 {
            let mut share = sample();
            share.share_id = format!("share-{n}");
            ask(&c, &share, &u, "astra", "", TS).unwrap();
        }
        let mut sixth = sample();
        sixth.share_id = "share-6".into();
        assert!(ask(&c, &sixth, &u, "astra", "", TS).is_err());
    }

    #[test]
    fn source_review_ownership_and_endpoint_authentication_rules() {
        assert!(include_str!("source_requests.rs").contains("write_owner_session"));
        assert!(include_str!("source_requests.rs").contains("write_session"));
        assert!(include_str!("control.rs").contains("me/supply/:share/review"));
        let c = crate::test_support::database().unwrap();
        let at = time(TS).unwrap();
        let later = time(TS + 86_400_000).unwrap();
        for (id, email) in [
            ("seller", "seller@example.org"),
            ("other", "other@example.org"),
        ] {
            c.execute(
                "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at) VALUES(?1,?2,?3,?3,?3)",
                params![id,email,at],
            )
            .unwrap();
            c.execute(
                "INSERT INTO user_sessions(id,user_id,auth_source_kind,auth_source_id,access_token_hash,refresh_token_hash,access_expires_at,refresh_expires_at,created_at,last_used_at)
                 VALUES(?1,?2,'auth_device',?3,?4,?5,?6,?6,?7,?7)",
                params![format!("session-{id}"),id,format!("device-{id}"),format!("access-{id}"),format!("refresh-{id}"),later,at],
            )
            .unwrap();
        }
        c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,client_activated_at)
            VALUES('i','i','linux','1',?1,?1,'fixture',?1)",params![at]).unwrap();
        c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at,subdomain,share_access_policy_version)
            VALUES('share','pool','i','Share','seller@example.org','codex',-1,0,0,'active',?1,'2099-01-01T00:00:00Z',?1,'share',16)",params![at]).unwrap();
        let seller = user("seller", "seller@example.org");
        let other = user("other", "other@example.org");
        assert!(schedule::owned(&c, &seller, "share", TS).is_ok());
        assert!(matches!(
            schedule::owned(&c, &other, "share", TS),
            Err(AppError::Forbidden(_))
        ));
    }

    #[test]
    fn public_explanations_are_bounded_plain_text() {
        assert!(plain("已核对授权和 gpt-6.3-astra 的响应能力。"));
        for s in [
            "",
            "@abc",
            "PERSON@EXAMPLE.ORG",
            "sk-secret",
            "https://example.org",
            "a\nb",
            "url.test/path",
            "<a>",
            "tm_live_key",
            "\u{202e}hidden",
        ] {
            assert!(!plain(s), "{s:?}");
        }
        assert!(!plain(&"长".repeat(201)));
    }
}
