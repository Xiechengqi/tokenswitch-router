//! From a Share that keeps failing to another one: leaving with a refund and
//! buying are one step. Either both happen or neither does. The right to
//! switch is the right to leave early; the new period is an ordinary one.
use super::*;
use orders::{Buyer, Quote};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Offered {
    #[serde(flatten)]
    pub quote: Quote,
    pub speed: Option<speed::Speed>,
    /// What leaving now gives back, already counted in `quote.funding`.
    pub refund_units: String,
}

/// Leaves and buys for real, reads the result, and undoes it. The preview can
/// therefore never disagree with what the order does a moment later.
fn preview(
    c: &Connection,
    buyer: &Buyer,
    id: &str,
    offer: &str,
    daily: i64,
    days: i64,
    ts: i64,
) -> Result<(i64, Quote)> {
    let undone = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let available = |c: &Connection| {
        Ok::<_, AppError>(crate::market_wallet::wallet_snapshot_tx(c, &buyer.id)?.available_units)
    };
    let before = available(&undone)?;
    settle::exit(&undone, buyer, id, ts)?;
    let refund = available(&undone)? - before;
    Ok((
        refund,
        orders::quote(&undone, buyer, offer, daily, days, false, ts)?,
    ))
}

pub(super) fn quote(
    c: &Connection,
    buyer: &Buyer,
    id: &str,
    offer: &str,
    daily: i64,
    days: Option<i64>,
    ts: i64,
) -> Result<Offered> {
    let days = match days {
        Some(days) => days,
        None => {
            let old = orders::owned_by(c, buyer, id)?.days;
            if super::offer(c, offer)?.accepts_days(old) {
                old
            } else {
                PERIOD_DAYS
            }
        }
    };
    let (refund, preview) = preview(c, buyer, id, offer, daily, days, ts)?;
    let speed = speed::market(c, &views::active(c, &policy(c)?)?, ts)?
        .remove(offer)
        .and_then(|row| row.speed);
    let saved = atomic(c, |c| {
        orders::quote(c, buyer, offer, daily, days, false, ts)
    })?;
    Ok(Offered {
        speed,
        quote: Quote {
            funding: preview.funding,
            ..saved
        },
        refund_units: units(refund),
    })
}

pub(super) fn order(
    c: &Connection,
    buyer: &Buyer,
    id: &str,
    quote: &str,
    key: &str,
    ts: i64,
) -> Result<String> {
    if let Some(found) = orders::repeated(c, &buyer.id, key, quote)? {
        return Ok(found);
    }
    settle::exit(c, buyer, id, ts)?;
    let new = orders::purchase(c, buyer, quote, key, ts)?;
    event(
        c,
        id,
        &buyer.id,
        "switched_to",
        json!({"subscriptionId": new}),
        ts,
    )?;
    event(
        c,
        &new,
        &buyer.id,
        "switched_from",
        json!({"subscriptionId": id}),
        ts,
    )?;
    Ok(new)
}
