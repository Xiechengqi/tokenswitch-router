//! Only the market endpoint can construct an Intent. Client consent is
//! necessary, but a synced role on its own is never permission to sell.
use super::*;
use crate::models::{AuthSession, MarketTarget, ShareDescriptor, ShareEditView};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Selection {
    pub api: Api,
    pub supplier: String,
    pub model: String,
    pub quote: String,
    #[serde(default)]
    pub follow: bool,
}
pub(crate) struct Intent<'a> {
    pub(crate) user: &'a AuthSession,
    pub(crate) hours: Option<schedule::Edit>,
    pub(crate) revision: i64,
    selected: Vec<Selection>,
    preserve: bool,
    allow_web_search: Option<bool>,
    allow_trial: Option<bool>,
    network: supply::Snapshot,
    pub(crate) fingerprint: String,
}

#[derive(Clone, Default)]
pub(super) struct Listing {
    pub seller: String,
    pub applied: Option<i64>,
    pub targets: Vec<MarketTarget>,
    /// Offers the seller saw and left out: (API, model).
    pub declined: Vec<(String, String)>,
    pub current: bool,
    pub allow_web_search: bool,
    pub allow_trial: bool,
}
// Keep pre-search scopes and pending acknowledgements byte-for-byte readable.
#[derive(Deserialize)]
#[serde(untagged)]
enum Scope {
    Legacy(Vec<MarketTarget>),
    Listing {
        targets: Vec<MarketTarget>,
        #[serde(rename = "allowWebSearch")]
        allow: bool,
    },
}
fn scope(targets: &[MarketTarget], allow: Option<bool>) -> Result<String> {
    if allow == Some(true) {
        encode(&json!({"targets":targets,"allowWebSearch":true}))
    } else {
        encode(&targets)
    }
}
impl Listing {
    pub fn read(c: &Connection, i: &str, s: &ShareDescriptor, market: &str) -> Result<Self> {
        let row=c.batch_row(crate::db::By::Listing,"SELECT l.operation,l.scope,l.grant_revision,l.applied_ms,l.consent,l.expires_ms,l.declined,l.seller,l.allow_trial,k.value
         FROM json_each(?1) k JOIN token_market_listings l ON l.share_id=k.value->>0
         JOIN users u ON u.id=l.seller AND u.email_normalized=l.owner AND u.status='active' AND u.email_verified_at IS NOT NULL
         WHERE l.installation=k.value->>1 AND l.owner=k.value->>2 AND l.market=?2 AND l.pool=k.value->>3 AND l.retired_ms IS NULL
         ORDER BY l.applied_ms IS NULL",
         params![supply::listing_key(i,s),market],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<u64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<i64>>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,bool>(8)?))).optional()?;
        let Some((op, raw, rev, applied, consent, expires, declined, seller, allow_trial)) = row
        else {
            return Ok(Self::default());
        };
        let current = applied.is_some()
            && admission::grant(s, market).is_some_and(|g| {
                g.role == "token_market"
                    && Some(g.revision) == rev
                    && g.policy.expires_at == expires
            })
            && s.market_source.as_ref().is_some_and(|x| {
                x.version == Some(2)
                    && x.listing.as_ref() == Some(&op)
                    && consent.is_some()
                    && x.consent == consent
            });
        let (targets, allow_web_search) = match decode(&raw)? {
            Scope::Legacy(t) => (t, false),
            Scope::Listing { targets, allow } => (targets, allow),
        };
        Ok(Self {
            seller,
            applied,
            current,
            targets,
            allow_web_search,
            allow_trial: current && allow_trial,
            declined: decode(&declined)?,
        })
    }
    pub fn covers(&self, s: &ShareDescriptor, api: Api, supplier: &str, model: &str) -> bool {
        self.current
            && api.source(s).is_some_and(|x| {
                x.listing == s.market_source.as_ref().and_then(|s| s.listing.clone())
                    && x.consent.as_ref()
                        == s.market_source.as_ref().and_then(|s| s.consent.as_ref())
                    && self.targets.iter().any(|t| {
                        t.supplier == supplier
                            && t.api == api.id()
                            && t.binding == x.binding
                            && (t.model == model
                                || (t.follow
                                    && !self
                                        .declined
                                        .iter()
                                        .any(|(a, m)| a == api.id() && m == model)))
                    })
            })
    }
}

/// Why a confirmed listing no longer matches what the Client publishes.
pub(super) fn ended(s: &ShareDescriptor, op: &str, market: &str, ts: i64) -> &'static str {
    match admission::grant(s, market) {
        None => "grant_removed",
        Some(g) if g.policy.expires_at.is_some_and(|end| end <= ts) => "expired",
        Some(g) if g.role != "token_market" => "source_changed",
        _ if s
            .market_source
            .as_ref()
            .is_some_and(|x| x.listing.as_deref().is_some_and(|v| v != op)) =>
        {
            "replaced"
        }
        _ => "source_changed",
    }
}

/// The last confirmed listing of this Share, when it ended by itself.
pub(super) fn last_end(
    c: &Connection,
    install: &str,
    s: &ShareDescriptor,
    owner: &str,
) -> Result<Option<Value>> {
    Ok(c.batch_row(crate::db::By::Listing,
        "SELECT l.reason,l.retired_ms,k.value FROM json_each(?1) k JOIN token_market_listings l
         ON l.share_id=k.value->>0 AND l.installation=k.value->>1 AND l.owner=?2 AND l.applied_ms IS NOT NULL
         ORDER BY l.created_ms DESC",
        params![supply::listing_key(install,s),owner],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?)),
    )
    .optional()?
    .and_then(|(why, at)| Some((why?, at?)))
    .filter(|(why, _)| !matches!(why.as_str(), "withdrawn" | "replaced"))
    .map(|(reason, at)| json!({"reason":reason,"atMs":at})))
}

impl<'a> Intent<'a> {
    pub(super) fn new(
        user: &'a AuthSession,
        network: supply::Snapshot,
        selected: Vec<Selection>,
        preserve: bool,
        allow_web_search: Option<bool>,
        allow_trial: Option<bool>,
        revision: i64,
        hours: Option<schedule::Edit>,
    ) -> Result<Self> {
        let fingerprint = if let Some(trial) = allow_trial {
            hash(encode(&(
                revision,
                preserve,
                &selected,
                allow_web_search,
                trial,
            ))?)
        } else if let Some(allow) = allow_web_search {
            hash(encode(&(revision, preserve, &selected, allow))?)
        } else {
            hash(encode(&(revision, preserve, &selected))?)
        };
        Ok(Self {
            user,
            network,
            selected,
            preserve,
            allow_web_search,
            allow_trial,
            revision,
            hours,
            fingerprint,
        })
    }
}
fn changed() -> AppError {
    AppError::Conflict("listing or price changed, refresh and confirm".into())
}

/// Run once in the same write transaction as the Client edit. An exact
/// operation replay has already returned the stored receipt by this point.
pub(crate) fn stage(
    c: &Connection,
    store: &crate::store::AppStore,
    share: &str,
    op: &str,
    ctx: &Intent<'_>,
) -> Result<(Vec<MarketTarget>, Option<bool>)> {
    let market = &**store.market_email;
    let ts = now();
    crate::market_finance_auth::require_live_session_tx(c, ctx.user, &time(ts)?)?;
    if ctx.selected.is_empty() != ctx.preserve || ctx.selected.len() > 400 {
        return Err(invalid("select one or more published market offers"));
    }
    // Each choice carries the quote the seller saw, so an Owner's change to
    // another product does not send this seller back to the start.
    if !c.query_row(
        "SELECT enabled FROM token_market_settings WHERE id=1",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(changed());
    }
    let items = crate::store::select_shares(c, Some(&ctx.user.email), None, Some(share))?;
    let (i, s) = items.first().ok_or_else(changed)?;
    let products = supply::products(c)?;
    let mut seen = BTreeSet::new();
    // A quota-only edit reuses the full confirmed scope, including
    // temporarily disabled combinations. It cannot create a new scope or
    // revive a withdrawn, expired or rebound listing.
    let mut declined = Vec::new();
    let prior = Listing::read(c, i, s, market)?;
    let previous = prior.current && prior.allow_web_search;
    let trial = ctx.allow_trial.unwrap_or(prior.allow_trial);
    // A withdrawal applies to the current listing even while the Client
    // is still reviewing an unrelated change of scope.
    if prior.allow_trial && !trial {
        c.execute("UPDATE token_market_listings SET allow_trial=0 WHERE seller=?1 AND share_id=?2 AND retired_ms IS NULL",params![ctx.user.user_id,share])?;
    }
    let allow = if ctx.preserve {
        previous
    } else {
        ctx.allow_web_search.unwrap_or(previous)
    };
    let mut supported = false;
    let mut targets = if ctx.preserve {
        if !prior.current
            || prior.targets.is_empty()
            || s.free_access
            || s.personal_only == Some(true)
            || s.share_status != "active"
            || supply::date(&s.expires_at).is_some_and(|v| v <= ts)
            || !admission::grant(s, market)
                .is_some_and(|g| g.policy.expires_at.is_none_or(|end| end > ts))
            || authority::state(c, i, share, &ctx.user.email, market)?.is_some()
            || prior.targets.iter().any(|t| {
                !Api::ALL
                    .into_iter()
                    .any(|a| a.id() == t.api && a.source(s).is_some_and(|x| x.binding == t.binding))
            })
        {
            return Err(changed());
        }
        declined = prior.declined;
        prior.targets
    } else {
        Vec::new()
    };
    for choice in &ctx.selected {
        let api = choice.api;
        let supplier = &choice.supplier;
        if !seen.insert((api, choice.model.clone())) {
            return Err(invalid("duplicate listing target"));
        }
        let p = products
            .iter()
            .find(|p| p.enabled && p.model == choice.model)
            .and_then(|p| p.variant(api))
            .ok_or_else(inactive)?;
        let p = p
            .by_supplier()
            .find(|(id, _)| *id == supplier)
            .ok_or_else(inactive)?
            .1;
        let terms = supply::terms(c, store, &p, ts)?;
        if inference::quote(&terms, &p.model, supplier, api)? != choice.quote {
            return Err(changed());
        }
        let view = supply::evaluate(c, store, &ctx.network, &items, &p, ts, supply::View::Manage)?;
        supported |= view.rows.iter().any(|r| {
            r["eligible"] == true && r["supplier"] == *supplier && r["searchReason"].is_null()
        });
        let valid = view
            .rows
            .iter()
            .any(|r| r["eligible"] == true && r["supplier"] == *supplier);
        if !valid {
            return Err(invalid("Share does not meet the published market rules"));
        }
        let x = api
            .source(s)
            .filter(|x| x.version == Some(2))
            .ok_or_else(inactive)?;
        targets.push(MarketTarget {
            api: api.id().into(),
            supplier: supplier.clone(),
            model: choice.model.clone(),
            binding: x.binding.clone(),
            follow: choice.follow,
        });
    }
    if allow && !ctx.preserve && !supported && !previous {
        return Err(changed());
    }
    let search = allow.then_some(true);
    if !ctx.preserve {
        declined = left_out(c, store, &ctx.network, &items, &products, &targets, ts)?;
    }
    // The current listing keeps selling until the Client accepts this one.
    c.execute(
        "UPDATE token_market_listings SET retired_ms=?2,reason='superseded'
         WHERE share_id=?1 AND retired_ms IS NULL AND applied_ms IS NULL",
        params![share, ts],
    )?;
    c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,declined,created_ms,allow_trial)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",params![op,share,i,ctx.user.email,ctx.user.user_id,market,s.capacity_pool_id,scope(&targets,search)?,encode(&declined)?,ts,trial])?;
    audit(
        c,
        &ctx.user.user_id,
        "listing_requested",
        share,
        json!({"operation":op,"targets":targets.len(),"revision":ctx.revision,"allowTrial":trial}),
        ts,
    )?;
    Ok((targets, search))
}
/// Keep the exclusions for "follow new models". Also remember APIs the seller
/// left out for a model they sell, even if they removed the last tick on an API.
fn left_out(
    c: &Connection,
    store: &crate::store::AppStore,
    network: &supply::Snapshot,
    items: &[(String, ShareDescriptor)],
    products: &[supply::Product],
    targets: &[MarketTarget],
    ts: i64,
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let (installation, share) = items.first().ok_or_else(changed)?;
    let source = network.source(c, installation, share, &store.market_email)?;
    for p in products.iter().filter(|p| p.enabled) {
        for one in p.variants() {
            let api = one.api.id();
            if targets.iter().any(|t| t.api == api && t.model == p.model) {
                continue;
            }
            let supplier = source.route(share, one.api, &p.model, ts);
            if !targets.iter().any(|t| {
                (t.follow && t.api == api)
                    || (t.model == p.model && supplier == Some(t.supplier.as_str()))
            }) {
                continue;
            }
            let view = supply::evaluate(c, store, network, items, &one, ts, supply::View::Manage)?;
            if view.rows.iter().any(|r| r["eligible"] == true) {
                out.push((api.to_owned(), p.model.clone()));
            }
        }
    }
    Ok(out)
}

pub(crate) fn acknowledge(c: &Connection, edit: &ShareEditView, market: &str) -> Result<()> {
    let Some(ctx) = edit
        .patch
        .edit_context
        .as_ref()
        .filter(|x| !x.market_targets.is_empty())
    else {
        return Ok(());
    };
    let Some((i, s)) = crate::store::matching_share(c, &edit.share_id, market)?.pop() else {
        return Ok(());
    };
    let Some(g) = admission::grant(&s, market) else {
        return Ok(());
    };
    let Some(consent) = s
        .market_source
        .as_ref()
        .and_then(|x| x.consent.as_deref())
        .filter(|v| !v.is_empty())
    else {
        return Ok(());
    };
    if g.role != "token_market"
        || i != edit.installation_id
        || authority::state(c, &i, &s.share_id, &edit.created_by_email, market)?.is_some()
        || !s
            .market_source
            .as_ref()
            .is_some_and(|x| x.listing.as_ref() == Some(&edit.id) && x.version == Some(2))
        || crate::store::validate_returned_share_against_patch(&edit.patch, &s).is_err()
    {
        return Ok(());
    }
    // Only one confirmed listing can be live. This one replaces the last.
    let ts = now();
    c.execute(
        "UPDATE token_market_listings SET retired_ms=?3,reason='replaced'
         WHERE share_id=?1 AND operation<>?2 AND retired_ms IS NULL
         AND EXISTS(SELECT 1 FROM token_market_listings WHERE operation=?2 AND retired_ms IS NULL AND applied_ms IS NULL)",
        params![s.share_id, edit.id, ts],
    )?;
    if c.execute("UPDATE token_market_listings SET grant_revision=?2,applied_ms=?3,consent=?10,expires_ms=?11 WHERE operation=?1 AND share_id=?4 AND installation=?5 AND owner=?6 AND market=?7 AND pool=?8 AND scope=?9 AND retired_ms IS NULL AND applied_ms IS NULL",
 params![edit.id,g.revision,ts,s.share_id,i,s.owner_email,market,s.capacity_pool_id,scope(&ctx.market_targets,ctx.market_web_search)?,consent,g.policy.expires_at])?==1{
    audit(c,&edit.created_by_email,"listing_confirmed",&s.share_id,json!({"operation":edit.id,"revision":g.revision}),ts)?;
 }
    Ok(())
}

/// Only Router-local consent changes. A replay of an old 'on' must never
/// undo a later 'off', even if the Client grant revision is unchanged.
pub(super) fn set_trial(
    c: &Connection,
    seller: &str,
    share: &str,
    grant: u64,
    op: &str,
    allow: bool,
    ts: i64,
) -> Result<()> {
    let facts = json!({"shareId":share,"grantRevision":grant,"allowTrial":allow});
    if let Some((who,raw))=c.query_row("SELECT actor,details_json FROM token_market_audit WHERE subject=?1 AND action='listing_trial'",
        params![op],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
        if who!=seller || decode::<Value>(&raw)?!=facts {return Err(changed())}
        return Ok(());
    }
    if c.execute("UPDATE token_market_listings SET allow_trial=?4 WHERE share_id=?1 AND seller=?2 AND grant_revision=?3
        AND retired_ms IS NULL AND applied_ms IS NOT NULL",params![share,seller,grant,allow])?!=1 {return Err(changed());}
    audit(c, seller, "listing_trial", op, facts, ts)?;
    Ok(())
}
