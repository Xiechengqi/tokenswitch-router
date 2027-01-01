//! What a seller puts on sale: one block of daily quota per Share.
use super::*;
use crate::share_market::daily::{self, DailyShare};

pub(super) const MAX_TOTAL_USD: i64 = 100_000;

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Terms {
    pub total_daily_usd: i64,
    pub min_daily_usd: i64,
    pub rate_milli: i64,
    #[serde(default = "yes")]
    pub trial_enabled: bool,
    // Omitted on older edit forms. Preserve the seller's setting.
    pub allow_seven_days: Option<bool>,
    pub allow_web_search: Option<bool>,
    /// The Share as a whole. The daily figures are then nominal and the rate
    /// is the price of one day in cents.
    #[serde(default)]
    pub whole: bool,
}
fn yes() -> bool {
    true
}

pub(super) fn check(terms: &Terms, policy: &Policy) -> Result<()> {
    if terms.whole {
        if terms.total_daily_usd != whole::NOMINAL_USD
            || terms.min_daily_usd != whole::NOMINAL_USD
            || terms.trial_enabled
            || !(1..=1000).contains(&terms.rate_milli)
        {
            return Err(invalid(
                "DAILY_TERMS_INVALID",
                "Check the price of the whole Share",
                json!({"maxCentsPerDay": 1000}),
            ));
        }
        return Ok(());
    }
    let step = |usd: i64| usd > 0 && usd % STEP_USD == 0;
    if !step(terms.total_daily_usd)
        || !step(terms.min_daily_usd)
        || terms.total_daily_usd > MAX_TOTAL_USD
        || terms.min_daily_usd < policy.min_daily_usd
        || terms.min_daily_usd > terms.total_daily_usd
        || !(1..=1000).contains(&terms.rate_milli)
    {
        return Err(invalid(
            "DAILY_TERMS_INVALID",
            "Check the daily total, the minimum purchase and the discount",
            json!({"minDailyUsd": policy.min_daily_usd, "stepUsd": STEP_USD, "maxTotalUsd": MAX_TOTAL_USD}),
        ));
    }
    Ok(())
}

/// Why a Share cannot be put on sale at all, whatever its state right now.
pub(super) fn obstacle(
    c: &Connection,
    share: &str,
    installation: &str,
    offer: Option<&str>,
    whole: bool,
) -> Result<Option<&'static str>> {
    if let Some(reason) = daily::unsellable_reason_tx(c, share)? {
        return Ok(Some(reason));
    }
    if let Some(reason) = whole::conflict(c, share, offer, whole)? {
        return Ok(Some(reason));
    }
    if !c.batch_scalar::<bool>(
        By::Client,
        "SELECT EXISTS(SELECT 1 FROM share_daily_clients WHERE installation_id=?1 AND whole>=?2)",
        params![installation, whole],
    )? {
        return Ok(Some("client_upgrade_required"));
    }
    Ok(daily::tariff_tx(c, share)?
        .is_none()
        .then_some("pricing_unavailable"))
}

/// The Share behind an offer, provided a new buyer could use it this minute.
pub(super) fn ready(c: &Connection, o: &Offer, ts: i64) -> Result<DailyShare> {
    let share = daily::share_tx(c, &o.share)?;
    check_ready(c, o, share.as_ref(), ts)?;
    Ok(share.expect("presence checked"))
}

fn unavailable(reason: &str) -> AppError {
    conflict(
        "DAILY_SHARE_UNAVAILABLE",
        "This Share cannot take orders right now",
        json!({"reason": reason}),
    )
}

/// A temporary interruption doesn't take the offer off the market.
pub(super) fn check_listing<'a>(
    c: &Connection,
    o: &Offer,
    share: Option<&'a DailyShare>,
) -> Result<&'a DailyShare> {
    let share = share.ok_or_else(|| unavailable("share_missing"))?;
    if share.installation != o.installation || share.owner_email != o.seller_email {
        return Err(unavailable("share_changed"));
    }
    if let Some(reason) = obstacle(c, &o.share, &o.installation, Some(&o.id), o.whole)? {
        return Err(unavailable(reason));
    }
    Ok(share)
}

pub(super) fn check_ready(
    c: &Connection,
    o: &Offer,
    share: Option<&DailyShare>,
    ts: i64,
) -> Result<()> {
    let share = check_listing(c, o, share)?;
    let at = DateTime::from_timestamp_millis(ts).unwrap_or_else(Utc::now);
    if let Some(reason) = daily::blocking_reason_tx(c, &o.share, &share.app, at)? {
        return Err(unavailable(&reason));
    }
    if outage::open(c, &o.share)? {
        return Err(unavailable("outage"));
    }
    crate::store::model_filters::ensure_orders_open(c, &o.share)
}

pub(crate) struct Seller {
    pub id: String,
    pub email: String,
}

pub(super) fn own_share(c: &Connection, seller: &Seller, share: &str) -> Result<DailyShare> {
    daily::share_tx(c, share)?
        .filter(|found| found.owner_email.eq_ignore_ascii_case(&seller.email))
        .ok_or_else(|| missing("Share"))
}

pub(super) fn provider_type(
    capability: Option<&crate::share_market::ShareMarketAppCapability>,
) -> String {
    capability.map_or_else(
        || "other".into(),
        |capability| {
            capability
                .provider_type
                .clone()
                .unwrap_or_else(|| capability.provider_family.clone())
        },
    )
}

/// This account can sell and be paid.
pub(super) fn require_seller(c: &Connection, seller: &Seller, ts: i64) -> Result<()> {
    use crate::market_provider_identity::{
        MarketProviderIdentityResolution as Identity, ensure_market_provider_identity_tx,
    };
    if let Identity::Conflict(_) =
        ensure_market_provider_identity_tx(c, Some(&seller.id), &seller.email, &time(ts)?)?
    {
        return Err(AppError::Conflict(
            "the Share owner identity conflicts with an existing Market Provider".into(),
        ));
    }
    crate::market_provider_finance::require_paid_offer_setup_tx(c, &seller.id)
}

pub(crate) fn create(
    c: &Connection,
    seller: &Seller,
    share_id: &str,
    terms: &Terms,
    ts: i64,
) -> Result<String> {
    let policy = require_sales(c)?;
    check(terms, &policy)?;
    list(c, seller, share_id, terms, ts)
}

/// Terms that were checked when they were agreed, on a Share that is free.
pub(super) fn list(
    c: &Connection,
    seller: &Seller,
    share_id: &str,
    terms: &Terms,
    ts: i64,
) -> Result<String> {
    let share = own_share(c, seller, share_id)?;
    if exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_offers WHERE share_id=?1 AND status!='closed')",
        params![share_id],
    )? {
        return Err(conflict(
            "DAILY_OFFER_EXISTS",
            "This Share is already on sale",
            json!({}),
        ));
    }
    if let Some(reason) = obstacle(c, share_id, &share.installation, None, terms.whole)? {
        return Err(conflict(
            "DAILY_SHARE_NOT_SELLABLE",
            "This Share cannot be sold as daily quota",
            json!({"reason": reason}),
        ));
    }
    require_seller(c, seller, ts)?;
    let search = search::setting(c, share_id, &share, terms.allow_web_search)?;
    let new = id("sdo");
    let provider = provider_type(share.capability.as_ref());
    c.execute(
        "INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
         total_daily_usd,min_daily_usd,rate_milli,trial_enabled,status,created_ms,updated_ms,whole,allow_seven_days,allow_web_search)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'active',?12,?12,?13,?14,?15)",
        params![
            new,
            share_id,
            share.installation,
            seller.id,
            seller.email.to_ascii_lowercase(),
            share.app,
            provider,
            terms.total_daily_usd,
            terms.min_daily_usd,
            terms.rate_milli,
            terms.trial_enabled,
            ts,
            terms.whole,
            !terms.whole && terms.allow_seven_days.unwrap_or(true),search
        ],
    )?;
    event(c, &new, &seller.id, "offer_created", detail(terms), ts)?;
    Ok(new)
}

pub(super) fn detail(terms: &Terms) -> Value {
    json!({"totalDailyUsd": terms.total_daily_usd, "minDailyUsd": terms.min_daily_usd,
        "rateMilli": terms.rate_milli, "trialEnabled": terms.trial_enabled, "allowSevenDays": terms.allow_seven_days, "allowWebSearch":terms.allow_web_search, "whole": terms.whole})
}

pub(super) fn owned(c: &Connection, seller: &str, id: &str) -> Result<Offer> {
    let o = offer(c, id)?;
    if o.seller != seller {
        return Err(missing("offer"));
    }
    Ok(o)
}

/// New terms reach new orders at once and running subscriptions only at their
/// next renewal. Every open quote becomes stale through the revision.
pub(super) fn update(
    c: &Connection,
    seller: &str,
    id: &str,
    terms: &Terms,
    revision: i64,
    ts: i64,
) -> Result<()> {
    let o = owned(c, seller, id)?;
    check(terms, &policy(c)?)?;
    if o.whole != terms.whole {
        return Err(conflict(
            "DAILY_MODE_FIXED",
            "Close this listing to sell the Share in another way",
            json!({}),
        ));
    }
    if o.status == "closed" {
        return Err(conflict(
            "DAILY_OFFER_CLOSED",
            "This offer is closed",
            json!({}),
        ));
    }
    if o.revision != revision {
        return Err(conflict(
            "DAILY_REVISION_CHANGED",
            "This offer changed; reload and retry",
            json!({"revision": o.revision}),
        ));
    }
    let search = terms.allow_web_search.unwrap_or(o.allow_web_search);
    if search && !o.allow_web_search {
        let share = daily::share_tx(c, &o.share)?.ok_or_else(|| missing("Share"))?;
        search::setting(c, &o.share, &share, Some(true))?;
    }
    let weekly = !o.whole && terms.allow_seven_days.unwrap_or(o.allow_seven_days);
    c.execute(
        "UPDATE share_daily_offers SET total_daily_usd=?2,min_daily_usd=?3,rate_milli=?4,trial_enabled=?5,allow_seven_days=?7,allow_web_search=?8,
         revision=revision+1,updated_ms=?6 WHERE id=?1",
        params![
            o.id,
            terms.total_daily_usd,
            terms.min_daily_usd,
            terms.rate_milli,
            terms.trial_enabled,
            ts,
            weekly, search
        ],
    )?;
    if search && !o.allow_web_search {
        // A scheduled purchase will use the flag at activation. An in-flight
        // activation or expansion is refreshed once the Client answers.
        let changed = rows(
            c,
            "UPDATE share_daily_subscriptions SET allow_web_search=1,
            revision=revision+1,updated_ms=?2 WHERE offer_id=?1 AND allow_web_search=0
            AND status IN ('pending','active','renewing') RETURNING id",
            params![id, ts],
            |r| r.get::<_, String>(0),
        )?;
        for subscription in changed {
            control::refresh_search(c, &sub(c, &subscription)?, ts)?;
        }
    }
    if weekly != o.allow_seven_days {
        // The daily price stays locked. An earlier consent cannot authorize
        // a different number of days, even if the rate has not changed.
        c.execute(
            "UPDATE share_daily_subscriptions SET revision=revision+1,updated_ms=?2
            WHERE offer_id=?1 AND next_period_days=7 AND status IN ('active','renewing')",
            params![id, ts],
        )?;
    }
    event(c, &o.id, seller, "offer_updated", detail(terms), ts)
}

/// Pausing stops new orders and expansions. Closing also ends every
/// subscription when its paid period is over.
pub(super) fn set_status(c: &Connection, seller: &str, id: &str, to: &str, ts: i64) -> Result<()> {
    let o = owned(c, seller, id)?;
    if o.status == to {
        return Ok(());
    }
    if o.status == "closed" {
        return Err(conflict(
            "DAILY_OFFER_CLOSED",
            "This offer is closed",
            json!({}),
        ));
    }
    if to == "active" {
        require_sales(c)?;
        if let Some(reason) = obstacle(c, &o.share, &o.installation, Some(&o.id), o.whole)? {
            return Err(conflict(
                "DAILY_SHARE_NOT_SELLABLE",
                "This Share cannot be sold as daily quota",
                json!({"reason": reason}),
            ));
        }
    }
    c.execute(
        "UPDATE share_daily_offers SET status=?2,revision=revision+1,updated_ms=?3 WHERE id=?1",
        params![o.id, to, ts],
    )?;
    event(
        c,
        &o.id,
        seller,
        "offer_status",
        json!({"from": o.status, "to": to}),
        ts,
    )?;
    if to == "closed" {
        let running = rows(
            c,
            &format!(
                "SELECT {SUB} FROM share_daily_subscriptions WHERE offer_id=?1 AND kind='paid' AND status IN ('pending','active')"
            ),
            params![o.id],
            sub_row,
        )?;
        for s in running {
            if let Some(lot) = starts::waiting(c, &s, ts)? {
                orders::fail(c, &s, &lot, "offer_closed", ts)?;
                continue;
            }
            notify(
                c,
                "buyer",
                &s.buyer,
                "share_daily_declined",
                &s,
                &format!("closed:{}", o.id),
                json!({"declined": true, "atMs": s.period_end().map(|day| day * DAY_MS)}),
                ts,
            )?;
        }
    }
    Ok(())
}
