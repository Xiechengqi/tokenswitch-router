//! Only the disputed lots of this buyer and UTC day are held.
use super::*;

const MAX_OPEN: i64 = 5;

pub(super) fn open(
    c: &Connection,
    buyer: &orders::Buyer,
    subscription: &str,
    day: i64,
    problem: &str,
    reason: &str,
    ts: i64,
) -> Result<String> {
    let reason = reason.trim();
    market_claims::validate(problem, reason)?;
    let s = views::buyer_sub(c, &buyer.id, subscription)?;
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
    Share.open(c, &claim, problem, snapshot(c, &s, day, ts)?, ts)?;
    Ok(claim)
}

/// Restrict logs just as the buyer's daily breakdown does. Only aggregated
/// status, timing and model fields leave this query.
pub(crate) fn snapshot_for_claim(c: &Connection, id: &str, ts: i64) -> Result<Value> {
    let (subscription, day): (String, i64) = c.query_row(
        "SELECT subscription_id,day FROM share_daily_claims WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    snapshot(c, &sub(c, &subscription)?, day, ts)
}
fn snapshot(c: &Connection, s: &Sub, day: i64, ts: i64) -> Result<Value> {
    let (start, end) = breakdown::Day::window(c, s, day, ts)?;
    let raw:String=c.query_row("WITH logs AS MATERIALIZED (
        SELECT status_code AS code,first_token_ms AS ms,coalesce(nullif(trim(actual_model),''),trim(model)) AS actual
        FROM share_request_logs l INDEXED BY idx_share_request_logs_user_email_created
        WHERE user_email=?1 AND is_health_check=0 AND created_at BETWEEN ?2 AND ?3 AND share_id=?4
          AND coalesce(started_at_ms,created_at*1000)>=?5 AND coalesce(started_at_ms,created_at*1000)<?6
          AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
          AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)
    ), times AS (SELECT ms,row_number() OVER (ORDER BY ms) AS n,count(*) OVER () AS total FROM logs WHERE ms>=0)
    SELECT json_object('requests',count(*),'failed',count(*) FILTER(WHERE code NOT BETWEEN 200 AND 299),
        'errors',(SELECT json_group_array(json_object('code',code,'count',n)) FROM (
            SELECT code,count(*) AS n FROM logs WHERE code NOT BETWEEN 200 AND 299 GROUP BY code ORDER BY n DESC,code LIMIT 3)),
        'models',(SELECT json_group_array(actual) FROM (SELECT DISTINCT actual FROM logs WHERE actual!='' AND code BETWEEN 200 AND 299 ORDER BY actual)),
        'firstMs',(SELECT avg(ms) FROM times WHERE n BETWEEN (total+1)/2 AND (total+2)/2)) FROM logs",
        params![s.email,start/1000,(end-1)/1000,s.share,start,end],|r|r.get(0))?;
    let mut facts: Value =
        serde_json::from_str(&raw).map_err(|e| AppError::Internal(e.to_string()))?;
    if facts["firstMs"].is_null() {
        facts.as_object_mut().unwrap().remove("firstMs");
    }
    let (down, back, amount): (i64, i64, i64) = c.query_row(
        "SELECT max(down_seconds),sum(refund_units),
        sum(CASE WHEN payout='disputed' THEN fee_units-refund_units ELSE 0 END)
        FROM share_daily_settlements WHERE subscription_id=?1 AND day=?2",
        params![s.id, day],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    facts["downSeconds"] = json!(down);
    facts["autoRefundUnits"] = json!(units(back));
    facts["amountUnits"] = json!(units(amount));
    Ok(facts)
}

pub(crate) fn escalate(c: &Connection, claim: &str, ts: i64) -> Result<()> {
    let id: String = c.query_row(
        "SELECT subscription_id FROM share_daily_claims WHERE id=?1 AND resolved_ms IS NULL",
        params![claim],
        |r| r.get(0),
    )?;
    signal(c, claim, &sub(c, &id)?, ts, false)
}

/// Close the owner alert of a claim filed before sellers answered first.
pub(crate) fn hand_back(c: &Connection, claim: &str, ts: i64) -> Result<()> {
    let id: String = c.query_row(
        "SELECT subscription_id FROM share_daily_claims WHERE id=?1",
        params![claim],
        |r| r.get(0),
    )?;
    send_signal(c, claim, &sub(c, &id)?, ts, true)
}

fn signal(c: &Connection, claim: &str, s: &Sub, ts: i64, resolved: bool) -> Result<()> {
    if resolved && Share.waiting(c, claim)? {
        return Ok(());
    }
    send_signal(c, claim, s, ts, resolved)
}

fn send_signal(c: &Connection, claim: &str, s: &Sub, ts: i64, resolved: bool) -> Result<()> {
    let mut facts = json!({"claimId":claim,"subscriptionId":s.id,"shareId":s.share});
    // The Share and the feedback snapshot may be gone. Never fetch the claim text or reply.
    if !resolved {
        c.query_row(
            "SELECT k.day,h.subdomain,f.problem,f.response,
                    CASE WHEN json_valid(f.facts_json) THEN CAST(json_extract(f.facts_json,'$.amountUnits') AS TEXT) END
             FROM share_daily_claims k LEFT JOIN shares h ON h.share_id=?2
             LEFT JOIN market_claim_feedback f ON f.market='share' AND f.claim_id=k.id
             WHERE k.id=?1",
            params![claim,s.share],
            |r| {
                facts["day"] = r.get::<_,Option<i64>>(0)?.into();
                facts["share"] = r.get::<_,Option<String>>(1)?.into();
                facts["problem"] = r.get::<_,Option<String>>(2)?.into();
                facts["response"] = r.get::<_,Option<String>>(3)?.into();
                facts["amountUnits"] = r.get::<_,Option<String>>(4)?.into();
                Ok(())
            },
        ).optional()?;
        facts["share"] =
            subscription_name(c, &s.id, facts["share"].as_str().map(str::to_owned))?.into();
    }
    crate::market_notifications::owner_signal_tx(
        c,
        "share_daily_claim",
        "share_daily_claim",
        claim,
        facts,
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
    expected: &str,
    ts: i64,
) -> Result<()> {
    let state=c.query_row("SELECT response FROM market_claim_feedback WHERE market='share' AND claim_id=?1 AND closed_ms IS NULL",
        params![claim],|r|r.get::<_,String>(0)).optional()?.ok_or_else(||missing("claim"))?;
    if state != expected {
        return Err(conflict(
            "DAILY_CLAIM_CHANGED",
            "Refresh before deciding",
            json!({}),
        ));
    }
    finish(c, admin, claim, refund, false, note, ts)
}

pub(crate) fn finish(
    c: &Connection,
    admin: &str,
    claim: &str,
    refund: bool,
    withdraw: bool,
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
    if lots.is_empty() {
        return Err(conflict(
            "DAILY_CLAIM_CLOSED",
            "No disputed payment",
            json!({}),
        ));
    }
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
    if withdraw {
        c.execute(
            "UPDATE share_daily_claims SET resolved_ms=?2,resolved_by=?3 WHERE id=?1",
            params![claim, ts, admin],
        )?;
        event(
            c,
            &s.id,
            admin,
            "claim_withdrawn",
            json!({"claimId":claim,"day":day}),
            ts,
        )?;
        return signal(c, claim, &s, ts, true);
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
    let detail = json!({"claimId":claim,"stage":resolution,"day": day, "resolution": resolution, "timeout": admin == "timeout", "amountUnits": units(returned)});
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
