//! Supply is a live intersection, never a second enrollment queue. The signed
//! static descriptor is the sole issuer of execution identity. Only the Owner
//! can issue a verification and the seller remains the sole issuer of consent.
use super::*;
use crate::models::{
    ShareAppProvider as Provider, ShareDescriptor as Share, ShareGrantManager,
    ShareProviderModelPolicy as Policy, ShareUserGrant,
};
use crate::store::AppStore;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use supply::{Product, Snapshot};

mod discovery;
pub(super) use discovery::{detail, impact, list, refresh};
pub(super) const VERIFIED: &str = "router_verified";
const RESP: &str = "http.openai_responses";
const PRESETS: &[(&str, &str, &str, &str)] = &[
    (
        "codex.openai_oauth",
        "oauth.openai_codex",
        "codex_oauth",
        "codex_oauth",
    ),
    (
        "codex.grok_oauth",
        "oauth.grok_responses",
        "grok_oauth",
        "grok_oauth",
    ),
    ("codex.openrouter", RESP, "openrouter", "openrouter"),
    ("codex.openai_api_key", RESP, "codex", "codex"),
    ("codex.minimax_cn", RESP, "codex", "minimax_cn"),
    ("codex.minimax_global", RESP, "codex", "minimax_global"),
    (
        "codex.volcengine_coding_plan",
        RESP,
        "codex",
        "volcengine_coding_plan",
    ),
    (
        "codex.xiaomi_mimo_token_plan",
        RESP,
        "codex",
        "xiaomi_mimo_token_plan",
    ),
    (
        "codex.xiaomi_mimo_token_plan_sgp",
        RESP,
        "codex",
        "xiaomi_mimo_token_plan_sgp",
    ),
];
pub(super) fn suppliers() -> Vec<&'static str> {
    PRESETS.iter().map(|p| p.3).chain([VERIFIED]).collect()
}

fn exact(p: &str, d: &str, t: &str) -> Option<&'static str> {
    if (p, d, t) == ("codex.custom_http", RESP, "codex") {
        return Some(VERIFIED);
    }
    PRESETS
        .iter()
        .find(|v| (v.0, v.1, v.2) == (p, d, t))
        .map(|v| v.3)
}

pub(super) fn grant<'a>(s: &'a Share, market: &str) -> Option<&'a ShareUserGrant> {
    s.user_grants.get(market).filter(|g| {
        g.active
            && g.email == market
            && g.manager == ShareGrantManager::Manual
            && matches!(g.role.as_str(), "token_market" | "token_market_paused")
    })
}
fn provider(s: &Share) -> Option<&Provider> {
    let id = s.bindings.get("codex")?;
    let mut it = s.app_providers.codex.iter().filter(|v| v.id == *id);
    let p = it.next()?;
    (it.next().is_none() && p.app == "codex").then_some(p)
}
fn digest(v: &str) -> bool {
    v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())
}
fn origin(s: &Share) -> Option<&'static str> {
    let p = provider(s)?;
    let t = p.provider_type.as_deref()?;
    if s.contract_version < 16 {
        return None;
    }
    let Some(x) = &s.market_source else {
        // Only these legacy v16 types are unambiguous. Never infer codex
        // identity from display metadata, provider name, URL or logo.
        return PRESETS
            .iter()
            .find(|v| v.2 == t && t != "codex")
            .map(|v| v.3);
    };
    if x.provider != p.id || !digest(&x.binding) || x.protocol != "open_ai_responses" {
        return None;
    }
    exact(&x.profile, &x.driver, t)
}
fn identity(install: &str, s: &Share, market: &str) -> Option<String> {
    let x = s.market_source.as_ref()?;
    let g = grant(s, market)?;
    if g.role != "token_market" || !digest(x.consent.as_deref()?) || s.capacity_pool_id.is_empty() {
        return None;
    }
    let target = match &provider(s)?.model_policy {
        Some(Policy::Single { upstream_model }) => Some(upstream_model),
        Some(Policy::Passthrough { .. }) => None,
        None => return None,
    };
    Some(hash(
        json!([
            install,
            s.share_id,
            s.owner_email.as_deref()?,
            s.capacity_pool_id,
            market,
            origin(s)?,
            x,
            target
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
    let head=c.query_row("SELECT market,identity FROM token_market_verifications WHERE share_id=?1 AND retired_ms IS NULL",params![s.share_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
    if let Some((market, key)) = head
        && identity(install, s, &market).as_ref() != Some(&key)
    {
        retire(c, &s.share_id, "source_changed", now())?;
    }
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct Review {
    id: i64,
    key: String,
    models: BTreeSet<String>,
    text: String,
    until: i64,
    retired: Option<String>,
}
impl Review {
    fn load(c: &Connection, id: &str) -> Result<Self> {
        let v=c.query_row("SELECT id,identity,models,explanation,expires_ms,reason FROM token_market_verifications WHERE share_id=?1 ORDER BY id DESC LIMIT 1",params![id],
        |r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,i64>(4)?,r.get::<_,Option<String>>(5)?))).optional()?;
        let Some((id, key, models, text, until, retired)) = v else {
            return Ok(Self::default());
        };
        Ok(Self {
            id,
            key,
            models: decode(&models)?,
            text,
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
    fn public(&self, ts: i64) -> Option<Value> {
        (self.status(ts) == "verified")
            .then(|| json!({"models":self.models,"explanation":self.text,"expiresMs":self.until}))
    }
}

pub(crate) fn badges(c: &Connection, market: &str, ts: i64) -> Result<HashMap<String, Value>> {
    let mut stmt=c.prepare("SELECT share_id,models,explanation,expires_ms FROM token_market_verifications WHERE retired_ms IS NULL AND expires_ms>?1 AND market=?2")?;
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
        result.insert(
            id,
            json!({"models":decode::<Vec<String>>(&models)?,"explanation":text,"expiresMs":end}),
        );
    }
    Ok(result)
}
#[derive(Clone)]
pub(super) struct Source {
    standard: Option<&'static str>,
    review: Review,
    key: Option<String>,
}
impl Source {
    fn load(c: &Connection, install: &str, s: &Share, market: &str) -> Result<Self> {
        let mut review = Review::load(c, &s.share_id)?;
        let key = identity(install, s, market);
        if review.id != 0 && review.retired.is_none() && key.as_ref() != Some(&review.key) {
            review.retired = Some("source_changed".into());
        }
        let standard = origin(s)
            .filter(|_| s.market_source.is_none() || grant(s, market).is_none() || key.is_some());
        Ok(Self {
            standard,
            review,
            key,
        })
    }
    pub fn route(&self, model: &str, ts: i64) -> Option<&'static str> {
        if self.review.status(ts) == "verified" && self.review.models.contains(model) {
            return Some(VERIFIED);
        }
        self.standard.filter(|&v| v != VERIFIED)
    }
    pub fn proof(
        &self,
        s: &Share,
        supplier: &str,
    ) -> Option<crate::ingress_context::MarketAdmission> {
        let x = s.market_source.as_ref()?;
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
    pub fn boundary(&self) -> i64 {
        if self.review.retired.is_none() && self.review.id != 0 && self.review.until > now() {
            self.review.until
        } else {
            i64::MAX
        }
    }
    pub fn requestable(&self, s: &Share) -> bool {
        self.standard == Some(VERIFIED)
            && !s.capacity_pool_id.is_empty()
            && supply::date(&s.expires_at).is_none_or(|v| v > now())
            && s.support.codex
            && provider(s).is_some_and(|p| p.enabled)
            && !s.free_access
            && s.share_status == "active"
    }
    pub fn waiting(&self, s: &Share, ts: i64) -> &'static str {
        if s.contract_version < 16 {
            return "upgrade_required";
        }
        match self.standard {
            None if s.market_source.is_none() => "source_required",
            None => "source_mismatch",
            Some(VERIFIED) => match self.review.status(ts) {
                "expired" => "verification_expired",
                "revoked" => "verification_revoked",
                "verified" => "market_waiting",
                _ => "verification_required",
            },
            _ => "market_waiting",
        }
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

fn allowed(s: &Share, model: &str, store: &AppStore) -> bool {
    provider(s).is_some_and(|v| supply::allowed(model, v))
        && !store.is_requested_model_blocked(&s.share_id, "codex", model)
}
pub(super) fn issue(s: &Share, market: &str, ts: i64) -> Option<&'static str> {
    let g = grant(s, market)?;
    if g.role != "token_market" {
        Some("reconfirm")
    } else if g.policy.expires_at.is_some_and(|v| v <= ts) {
        Some("grant_expired")
    } else if !s.support.codex
        || !provider(s).is_some_and(|p| p.enabled && p.model_policy.is_some())
        || (!g.policy.allowed_apps.is_empty()
            && !g.policy.allowed_apps.iter().any(|a| a == "codex"))
    {
        Some("binding_missing")
    } else if s.contract_version < 16 {
        Some("upgrade_required")
    } else if s.free_access {
        Some("free_share")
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
            let items = crate::store::matching_share(c, &d.share_id, market)?;
            let (install, s) = items.first().ok_or_else(changed)?;
            let mut v = Source::load(c, install, s, market)?;
            if v.review.id != d.expected_version
                || v.key.as_ref() != Some(&d.identity)
                || issue(s, market, self.ts).is_some()
                || authority::state(
                    c,
                    install,
                    &s.share_id,
                    s.owner_email.as_deref().unwrap_or_default(),
                    market,
                )?
                .is_some()
                || crate::store::get_active_share_edit(c, &s.share_id)?.is_some()
            {
                return Err(changed());
            }
            let p = provider(s).ok_or_else(changed)?;
            for model in &d.models {
                let product = self
                    .products
                    .iter()
                    .find(|x| &x.model == model && x.sources.contains_key(VERIFIED))
                    .ok_or_else(changed)?;
                if !allowed(s, model, self.store)
                    || v.standard.is_some_and(|id| {
                        id != VERIFIED
                            && product.sources.contains_key(id)
                            && !v.review.models.contains(model)
                    })
                {
                    return Err(changed());
                }
                supply::terms(c, self.store, product, self.ts)?;
                if matches!(p.model_policy, Some(Policy::Passthrough { .. })) {
                    match self.store.catalogs.market_support(
                        &s.share_id,
                        install,
                        s.config_revision,
                        &p.id,
                        model,
                    ) {
                        Some((true, _)) => (),
                        None if d.manual_evidence.contains_key(model) => (),
                        _ => return Err(changed()),
                    }
                }
            }
            let mut id = -1;
            if let Some((actor, op)) = commit {
                let proof = s.market_source.as_ref().ok_or_else(changed)?;
                retire(c, &s.share_id, "superseded", self.ts)?;
                c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,consent,models,explanation,private_note,actor,operation,created_ms,expires_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![s.share_id,install,market.as_str(),d.identity,s.owner_email,proof.binding,proof.consent,encode(&d.models)?,d.explanation.trim(),encode(&json!({"note":d.private_note,"evidence":d.manual_evidence}))?,actor,op,self.ts,d.expires_ms])?;
                id = c.last_insert_rowid();
                audit(
                    c,
                    actor,
                    "verify_source",
                    &s.share_id,
                    json!({"version":id,"operation":op,"models":d.models,"expiresMs":d.expires_ms}),
                    self.ts,
                )?;
            }
            v.review = Review {
                id,
                key: d.identity.clone(),
                models: d.models.clone(),
                text: d.explanation.trim().into(),
                until: d.expires_ms,
                retired: None,
            };
            net.sources.borrow_mut().insert(s.share_id.clone(), v);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::MarketSource;
    const MARKET: &str = "token@router.test";
    fn sample() -> Share {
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
    fn only_exact_profile_driver_pairs_are_admitted() {
        for &(p, d, t, id) in PRESETS {
            assert_eq!(exact(p, d, t), Some(id));
            assert_eq!(exact(p, "http.openai_chat", t), None);
            assert_eq!(exact(p, d, VERIFIED), None);
        }
        let mut s = sample();
        assert_eq!(origin(&s), Some(VERIFIED));
        s.market_source.as_mut().unwrap().profile = "codex.minimax_cn".into();
        assert_eq!(origin(&s), Some("minimax_cn"));
        s.market_source.as_mut().unwrap().profile = "codex.openai_api_key".into();
        assert_eq!(origin(&s), Some("codex"));
        s.market_source.as_mut().unwrap().driver = "oauth.openai_codex".into();
        assert_eq!(origin(&s), None);
        s.market_source = None;
        assert_eq!(origin(&s), None);
        s.app_providers.codex[0].provider_type = Some("codex_oauth".into());
        assert_eq!(origin(&s), Some("codex_oauth"));
        s.app_providers.codex.push(s.app_providers.codex[0].clone());
        assert_eq!(origin(&s), None);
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
        for field in ["share", "pool", "owner", "grant", "target", "binding"] {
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
        assert!(identity("i", &s, MARKET).is_none());
    }
    #[test]
    fn review_expires_exclusively_and_retirement_survives_switch_back() {
        let c = crate::test_support::database().unwrap();
        let mut s = sample();
        let key = identity("i", &s, MARKET).unwrap();
        c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,consent,models,explanation,private_note,actor,operation,created_ms,expires_ms) VALUES('a','i',?1,?2,'o','a','b','[\"astra\"]','ok','owner-only','u','op',10,20)",params![MARKET,key]).unwrap();
        let origin = |s: &Share| Source::load(&c, "i", s, MARKET).unwrap();
        let v = origin(&s);
        assert_eq!(v.route("astra", 19), Some(VERIFIED));
        assert_eq!(v.route("astra", 20), None);
        assert_eq!(v.route("astra-new", 19), None);
        assert!(!v.badge(19).unwrap().to_string().contains("owner-only"));
        assert!(v.badge(20).is_none());
        let old = s.clone();
        s.market_source.as_mut().unwrap().binding = "c".repeat(64);
        publish(&c, "i", &s).unwrap();
        publish(&c, "i", &old).unwrap();
        assert_eq!(origin(&old).route("astra", 19), None);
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
