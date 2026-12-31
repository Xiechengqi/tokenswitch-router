//! A reminder follows one verification, independent of listing edits and worker restarts.
use super::*;

const KIND: &str = "token_source_expiring";

fn listed(c: &Connection, market: &str, id: &str, ts: i64) -> Result<Option<(Share, Source)>> {
    let Some((install, s)) = crate::store::observed_shares(c, Some(market), Some(id))?.pop() else {
        return Ok(None);
    };
    let source = Source::load(c, &install, &s, market)?;
    Ok((source.expiring(ts) && source.listed_verified(&s, market, ts)).then_some((s, source)))
}

// The SQL bound only narrows the scan. Review::expiring decides eligibility.
fn visit(
    c: &Connection,
    market: &str,
    ts: i64,
    mut f: impl FnMut(Share, Source) -> Result<()>,
) -> Result<()> {
    let mut stmt = c.prepare(
        "SELECT share_id FROM token_market_verifications
         WHERE market=?1 AND retired_ms IS NULL AND expires_ms>?2 AND expires_ms<=?3",
    )?;
    for id in stmt.query_map(params![market, ts, ts + NOTICE_WINDOW], |r| {
        r.get::<_, String>(0)
    })? {
        match listed(c, market, &id?, ts) {
            Err(e) if e.code() == Some("share_unavailable") => continue,
            result => {
                if let Some((s, v)) = result? {
                    f(s, v)?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn owner_count(c: &Connection, market: &str, ts: i64) -> Result<i64> {
    let mut ids = source_requests::requested_shares(c, market)?;
    visit(c, market, ts, |s, _| {
        ids.insert(s.share_id);
        Ok(())
    })?;
    Ok(ids.len() as i64)
}

fn reminder(c: &Connection, s: &Share, v: &Source, ts: i64) -> Result<Option<Value>> {
    let r = &v.review;
    let last_day = r.until - r.created >= 2 * DAY && r.until - ts <= DAY;
    let pending = source_requests::pending(c, &s.share_id, &v.listing.seller, &r.key)?;
    if pending && !last_day {
        return Ok(None);
    }
    Ok(Some(json!({
        "share":listing_notices::share_label(&s.share_name,&s.subdomain),
        "verificationId":r.id, "expiresMs":r.until, "lastDay":last_day, "pending":pending,
        "today":ts.div_euclid(DAY) == r.until.div_euclid(DAY)
    })))
}

pub(in crate::token_market) fn scan_tx(c: &Connection, market: &str, ts: i64) -> Result<()> {
    visit(c, market, ts, |s, v| {
        let Some(payload) = reminder(c, &s, &v, ts)? else {
            return Ok(());
        };
        let stage = if payload["lastDay"] == true {
            "day"
        } else {
            "soon"
        };
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            &v.listing.seller,
            KIND,
            "token_verification",
            &s.share_id,
            &format!("token-source-expiring:{}:{stage}", v.review.id),
            payload,
            &time(ts)?,
        )
    })
}

// Rebuild the text inputs for each channel. A request may have arrived or
// been withdrawn while the final reminder waited for delivery.
pub(crate) fn current_tx(
    c: &Connection,
    seller: &str,
    p: &Value,
    ts: i64,
) -> Result<Option<Value>> {
    let (Some(id), Some(version)) = (
        p["notificationObjectId"].as_str(),
        p["verificationId"].as_i64(),
    ) else {
        return Ok(None);
    };
    let market = c.query_row(
        "SELECT market FROM token_market_verifications WHERE id=?1 AND share_id=?2 AND retired_ms IS NULL",
        params![version,id], |r| r.get::<_,String>(0)
    ).optional()?;
    let Some(market) = market else {
        return Ok(None);
    };
    let Some((s, v)) = listed(c, &market, id, ts)? else {
        return Ok(None);
    };
    if v.listing.seller != seller || v.review.id != version || p["expiresMs"] != v.review.until {
        return Ok(None);
    }
    Ok(reminder(c, &s, &v, ts)?.filter(|now| now["lastDay"] == p["lastDay"]))
}
