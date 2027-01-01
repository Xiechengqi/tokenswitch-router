//! Tells a seller that the account plan or the Share ends while buyers have
//! already paid past that day. A reminder only: the account may well renew by
//! itself, so nothing here changes what can be bought, renewed or refunded.
use super::*;
use crate::market_notifications::enqueue_user_notification_tx;
use crate::share_market::daily::{self, DailyShare};
use std::collections::BTreeMap;

const KIND: &str = "share_daily_ending";
const WINDOW: i64 = 3 * DAY_MS;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Date {
    kind: &'static str,
    at_ms: i64,
}

/// The first date still ahead. An account date that has just passed usually
/// means the Client has not reported the renewal yet, so the card asks for a
/// refresh. It is never a reason to send a notice.
pub(super) fn date(share: &DailyShare, ts: i64) -> Option<Date> {
    let account = share.account_end_ms.map(|at_ms| Date {
        kind: "account",
        at_ms,
    });
    let expiry = share.expires_ms.map(|at_ms| Date {
        kind: "share",
        at_ms,
    });
    [expiry, account]
        .into_iter()
        .flatten()
        .filter(|d| d.at_ms > ts)
        .min_by_key(|d| d.at_ms)
        .or_else(|| account.filter(|d| d.at_ms >= ts - WINDOW))
}

/// A period ends at midnight UTC. Comparing its end day strictly to the
/// expiry's UTC day also excludes an exact match at midnight.
fn impact(
    c: &Connection,
    seller: &str,
    id: &str,
    offer: Option<&str>,
    share: &DailyShare,
    date: Date,
) -> Result<Option<Value>> {
    let rows = c.batch_rows(By::Share, &format!(
        "SELECT s.buyer_user_id,s.period_first_day+s.period_days,s.installation_id,s.offer_id,
                lower(o.provider_email),o.app_type,s.share_id
         FROM (SELECT * FROM share_daily_subscriptions WHERE share_id IN (SELECT value FROM json_each(?1))
           AND provider_user_id=?2 AND {}) s JOIN share_daily_offers o ON o.id=s.offer_id
         WHERE s.period_first_day IS NOT NULL", views::PAYING_BUYERS),
        params![id,seller], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,
            r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?)))?;
    let mut buyers = std::collections::HashSet::new();
    let last = rows
        .into_iter()
        .filter_map(|(buyer, end, client, listing, email, app)| {
            if client != share.installation
                || offer.is_some_and(|o| o != listing)
                || end <= day_of(date.at_ms)
                || email != share.owner_email
                || app != share.app
            {
                return None;
            }
            buyers.insert(buyer);
            Some(end)
        })
        .max();
    let buyers = buyers.len();
    Ok(last
        .and_then(|end| end.checked_mul(DAY_MS))
        .map(|end| json!({"kind":date.kind,"atMs":date.at_ms,"buyers":buyers,"lastEndMs":end})))
}

/// For the seller's own card, paused and closed offers included.
pub(super) fn card(c: &Connection, o: &Offer, share: &DailyShare, ts: i64) -> Result<Value> {
    Ok(match date(share, ts) {
        Some(date) => json!(impact(c, &o.seller, &o.share, Some(&o.id), share, date)?),
        None => Value::Null,
    })
}

fn item(c: &Connection, seller: &str, id: &str, ts: i64) -> Result<Option<Value>> {
    let Some(share) = daily::share_tx(c, id)? else {
        return Ok(None);
    };
    let Some(date) = date(&share, ts).filter(|d| (ts + 1..=ts + WINDOW).contains(&d.at_ms)) else {
        return Ok(None);
    };
    let mut part = impact(c, seller, id, None, &share, date)?;
    if let Some(part) = &mut part {
        part["shareId"] = json!(id);
        part["share"] = json!(notice_label(share.name));
    }
    Ok(part)
}

fn day(part: &Value) -> Option<i64> {
    part["atMs"].as_i64().map(day_of)
}

fn digest(items: Vec<Value>) -> Value {
    json!({"role":"provider","shareId":items[0]["shareId"],"items":items})
}

/// Once per Share, kind of date and day. The outbox keeps what was sent, so a
/// restart does not repeat it and a renewed account gets its own notice.
fn told(c: &Connection, seller: &str, part: &Value) -> Result<bool> {
    exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox n,
            json_each(CASE WHEN json_valid(n.payload_json) THEN n.payload_json END,'$.items') i
         WHERE n.recipient_user_id=?1 AND n.event_kind=?2 AND i.type='object'
           AND i.value->>'shareId'=?3 AND i.value->>'kind'=?4 AND (i.value->>'atMs')/?5=?6)",
        params![
            seller,
            KIND,
            part["shareId"].as_str(),
            part["kind"].as_str(),
            DAY_MS,
            day(part)
        ],
    )
}

pub(super) fn scan(c: &Connection, ts: i64) -> Result<()> {
    let shares: Vec<(String, String)> = rows(
        c,
        &format!(
            "SELECT DISTINCT provider_user_id,share_id FROM share_daily_subscriptions
             WHERE {} ORDER BY 1,2",
            views::PAYING_BUYERS
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut groups = BTreeMap::<(String, i64), Vec<Value>>::new();
    for (seller, share) in shares {
        // One unreadable Share must not silence the others.
        let part = item(c, &seller, &share, ts).and_then(|part| match part {
            Some(part) if !told(c, &seller, &part)? => Ok(Some(part)),
            _ => Ok(None),
        });
        match part {
            Ok(Some(part)) => {
                if let Some(day) = day(&part) {
                    groups.entry((seller, day)).or_default().push(part);
                }
            }
            Ok(None) => {}
            Err(error) => tracing::error!(share, %error, "ending notice skipped a Share"),
        }
    }
    for ((seller, day), parts) in groups {
        let p = digest(parts);
        let share = p["shareId"].as_str().unwrap_or_default().to_owned();
        let kind = p["items"][0]["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let sent = enqueue_user_notification_tx(
            c,
            "provider",
            &seller,
            KIND,
            "share_daily",
            &share,
            &format!("daily-ending:{seller}:{day}:{kind}:{share}"),
            p,
            &time(ts)?,
        );
        if let Err(error) = sent {
            tracing::error!(share, %error, "ending notice deferred");
        }
    }
    Ok(())
}

/// Drop what was renewed, extended or left without buyers since the scan.
pub(crate) fn current_tx(
    c: &Connection,
    seller: &str,
    p: &Value,
    ts: i64,
) -> Result<Option<Value>> {
    let mut live = Vec::new();
    for old in p["items"].as_array().into_iter().flatten() {
        let Some(share) = old["shareId"].as_str() else {
            continue;
        };
        match item(c, seller, share, ts) {
            Ok(Some(part)) if part["kind"] == old["kind"] && day(&part) == day(old) => {
                live.push(part);
            }
            Err(error) => tracing::error!(share, %error, "ending recheck skipped a Share"),
            _ => {}
        }
    }
    Ok((!live.is_empty()).then(|| digest(live)))
}
