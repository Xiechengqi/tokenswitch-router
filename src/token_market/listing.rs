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
    network: supply::Snapshot,
    pub(crate) fingerprint: String,
}

#[derive(Clone, Default)]
pub(super) struct Listing {
    pub targets: Vec<MarketTarget>,
    pub current: bool,
}
impl Listing {
    pub fn read(c: &Connection, i: &str, s: &ShareDescriptor, market: &str) -> Result<Self> {
        let row=c.query_row("SELECT l.operation,l.scope,l.grant_revision,l.applied_ms,l.consent,l.expires_ms FROM token_market_listings l
         JOIN users u ON u.id=l.seller AND u.email_normalized=l.owner AND u.status='active' AND u.email_verified_at IS NOT NULL
         WHERE l.share_id=?1 AND l.installation=?2 AND l.owner=?3 AND l.market=?4 AND l.pool=?5 AND l.retired_ms IS NULL",
         params![s.share_id,i,s.owner_email,market,s.capacity_pool_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<u64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<i64>>(5)?))).optional()?;
        let Some((op, raw, rev, applied, consent, expires)) = row else {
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
        Ok(Self {
            current,
            targets: decode(&raw)?,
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
                            && (t.model == model || t.follow)
                    })
            })
    }
}

impl<'a> Intent<'a> {
    pub(super) fn new(
        user: &'a AuthSession,
        network: supply::Snapshot,
        selected: Vec<Selection>,
        preserve: bool,
        revision: i64,
        hours: Option<schedule::Edit>,
    ) -> Result<Self> {
        let fingerprint = hash(encode(&(revision, preserve, &selected))?);
        Ok(Self {
            user,
            network,
            selected,
            preserve,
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
) -> Result<Vec<MarketTarget>> {
    let market = &**store.market_email;
    let ts = now();
    crate::market_finance_auth::require_live_session_tx(c, ctx.user, &time(ts)?)?;
    if ctx.selected.is_empty() != ctx.preserve || ctx.selected.len() > 400 {
        return Err(invalid("select one or more published market offers"));
    }
    if ctx.revision
        != c.query_row(
            "SELECT revision FROM token_market_settings WHERE id=1 AND enabled=1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .ok_or_else(changed)?
    {
        return Err(changed());
    }
    let items = crate::store::select_shares(c, Some(&ctx.user.email), None, Some(share))?;
    let (i, s) = items.first().ok_or_else(changed)?;
    let products = supply::products(c)?;
    let mut seen = BTreeSet::new();
    // A quota-only edit reuses the full confirmed scope, including
    // temporarily disabled combinations. It cannot create a new scope or
    // revive a withdrawn, expired or rebound listing.
    let mut targets = if ctx.preserve {
        let prior = Listing::read(c, i, s, market)?;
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
    c.execute(
        "UPDATE token_market_listings SET retired_ms=?2 WHERE share_id=?1 AND retired_ms IS NULL",
        params![share, ts],
    )?;
    c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms)
 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![op,share,i,ctx.user.email,ctx.user.user_id,market,s.capacity_pool_id,encode(&targets)?,ts])?;
    audit(
        c,
        &ctx.user.user_id,
        "listing_requested",
        share,
        json!({"operation":op,"targets":targets.len(),"revision":ctx.revision}),
        ts,
    )?;
    Ok(targets)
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
    if c.execute("UPDATE token_market_listings SET grant_revision=?2,applied_ms=?3,consent=?10,expires_ms=?11 WHERE operation=?1 AND share_id=?4 AND installation=?5 AND owner=?6 AND market=?7 AND pool=?8 AND scope=?9 AND retired_ms IS NULL AND applied_ms IS NULL",
 params![edit.id,g.revision,now(),s.share_id,i,s.owner_email,market,s.capacity_pool_id,encode(&ctx.market_targets)?,consent,g.policy.expires_at])?==1{
    audit(c,&edit.created_by_email,"listing_confirmed",&s.share_id,json!({"operation":edit.id,"revision":g.revision}),now())?;
 }
    Ok(())
}
