//! A buyer disputes a day; an administrator decides. Until then the seller is
//! not paid for it.
use super::*;

const MAX_OPEN: i64 = 5;

pub(super) fn open(
    c: &Connection,
    buyer: &orders::Buyer,
    subscription: &str,
    day: i64,
    reason: &str,
    ts: i64,
) -> Result<String> {
    let reason = reason.trim();
    if !(5..=1000).contains(&reason.chars().count()) {
        return Err(invalid(
            "DAILY_CLAIM_REASON",
            "Describe the problem in 5 to 1000 characters",
            json!({}),
        ));
    }
    let s = orders::owned_by(c, buyer, subscription)?;
    let open: i64 = c.query_row(
        "SELECT COUNT(*) FROM share_daily_claims WHERE buyer_user_id=?1 AND resolved_ms IS NULL",
        params![buyer.id],
        |r| r.get(0),
    )?;
    if open >= MAX_OPEN {
        return Err(conflict(
            "DAILY_CLAIMS_FULL",
            "Wait until your open claims are decided",
            json!({"maxOpen": MAX_OPEN}),
        ));
    }
    if exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM share_daily_claims WHERE subscription_id=?1 AND day=?2)",
        params![s.id, day],
    )? {
        return Err(conflict(
            "DAILY_CLAIM_EXISTS",
            "This day was already disputed",
            json!({}),
        ));
    }
    // Exactly the money that is still in escrow can be disputed.
    if c.execute(
        "UPDATE share_daily_settlements SET payout='disputed' WHERE subscription_id=?1 AND day=?2
         AND payout='pending' AND unlock_ms>?3",
        params![s.id, day, ts],
    )? == 0
    {
        return Err(conflict(
            "DAILY_CLAIM_CLOSED",
            "This day is not settled yet, was refunded in full, or has been paid out",
            json!({}),
        ));
    }
    let claim = id("sdc");
    c.execute(
        "INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms) VALUES(?1,?2,?3,?4,?5,?6)",
        params![claim, s.id, buyer.id, day, reason, ts],
    )?;
    event(
        c,
        &s.id,
        &buyer.id,
        "claim_opened",
        json!({"claimId": claim, "day": day}),
        ts,
    )?;
    notify(
        c,
        "provider",
        &s.seller,
        "share_daily_claim",
        &s,
        &claim,
        json!({"day": day}),
        ts,
    )?;
    signal(c, &claim, &s, ts, false)?;
    Ok(claim)
}

fn signal(c: &Connection, claim: &str, s: &Sub, ts: i64, resolved: bool) -> Result<()> {
    crate::market_notifications::owner_signal_tx(
        c,
        "share_daily_claim",
        "share_daily_claim",
        claim,
        json!({"subscriptionId": s.id, "shareId": s.share}),
        &time(ts)?,
        resolved,
    )
}

pub(super) fn resolve(
    c: &Connection,
    admin: &str,
    claim: &str,
    refund: bool,
    note: &str,
    ts: i64,
) -> Result<()> {
    let row: Option<(String, i64, Option<i64>)> = c
        .query_row(
            "SELECT subscription_id,day,resolved_ms FROM share_daily_claims WHERE id=?1",
            params![claim],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (subscription, day, resolved) = row.ok_or_else(|| missing("claim"))?;
    if resolved.is_some() {
        return Err(conflict(
            "DAILY_CLAIM_DECIDED",
            "This claim was already decided",
            json!({}),
        ));
    }
    let s = sub(c, &subscription)?;
    let lots: Vec<String> = rows(
        c,
        "SELECT lot_id FROM share_daily_settlements WHERE subscription_id=?1 AND day=?2 AND payout='disputed'",
        params![s.id, day],
        |r| r.get(0),
    )?;
    let mut returned = 0;
    for lot in &lots {
        if refund {
            returned += settle::give_back(c, &s, lot, day, ts)?;
        } else {
            c.execute(
                "UPDATE share_daily_settlements SET payout='pending' WHERE lot_id=?1 AND day=?2",
                params![lot, day],
            )?;
        }
    }
    let resolution = if refund { "refund" } else { "reject" };
    c.execute(
        "UPDATE share_daily_claims SET resolved_ms=?2,resolution=?3,resolved_by=?4,note=?5 WHERE id=?1",
        params![claim, ts, resolution, admin, note.trim()],
    )?;
    event(
        c,
        &s.id,
        admin,
        "claim_decided",
        json!({"claimId": claim, "day": day, "resolution": resolution, "refundUnits": units(returned)}),
        ts,
    )?;
    let detail = json!({"day": day, "resolution": resolution, "amountUnits": units(returned)});
    let key = format!("{claim}:decided");
    notify(
        c,
        "buyer",
        &s.buyer,
        "share_daily_claim",
        &s,
        &key,
        detail.clone(),
        ts,
    )?;
    notify(
        c,
        "provider",
        &s.seller,
        "share_daily_claim",
        &s,
        &key,
        detail,
        ts,
    )?;
    signal(c, claim, &s, ts, true)
}
