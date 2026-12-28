//! One seller digest per UTC day. The outbox also remembers exactly which
//! revisions it covered, including across restarts and the initial rollout.
use super::*;
use crate::market_notifications::enqueue_user_notification_tx;
use listing_advice::{IDLE_MS, Market};
use std::collections::BTreeMap;

const IDLE: &str = "share_daily_listing_idle";

fn item(c: &Connection, market: &mut Market, o: &Offer, ts: i64) -> Result<Option<Value>> {
    let advice = market.review(c, o, ts)?;
    if advice["everSold"] != false {
        return Ok(None);
    }
    // Without peers nothing was compared, so the price cannot be called fine.
    let reason = match advice["reasons"][0]["kind"].as_str() {
        None if advice["peers"] == 0 => Some("alone"),
        kind => kind,
    };
    Ok(Some(json!({
        "offerId":o.id,"revision":o.revision,"shareId":o.share,
        "share":notice_label(views::share_name(c, &o.share)?),
        "idleDays":advice["idleDays"],"reason":reason,
    })))
}

fn digest(items: Vec<Value>) -> Value {
    json!({"role":"provider","shareId":items[0]["shareId"],"items":items})
}

pub(super) fn scan(c: &Connection, ts: i64) -> Result<()> {
    let day = day_of(ts);
    let offers = rows(c, &format!(
        "SELECT {OFFER} FROM share_daily_offers o WHERE status='active' AND updated_ms<=?1
         AND NOT EXISTS (SELECT 1 FROM share_daily_subscriptions s
           WHERE s.share_id=o.share_id AND s.offer_id=o.id AND s.kind='paid' AND s.period_seq>0)
         AND NOT EXISTS (SELECT 1 FROM market_notification_outbox n
           WHERE n.dedupe_key='daily-idle:'||o.provider_user_id||':'||?2)
         AND NOT EXISTS (SELECT 1 FROM market_notification_outbox n, json_each(n.payload_json,'$.items') i
           WHERE n.recipient_user_id=o.provider_user_id AND n.event_kind=?3
             AND i.value->>'offerId'=o.id AND i.value->>'revision'=o.revision)
         ORDER BY updated_ms,id"
    ), params![ts-IDLE_MS,day,IDLE], offer_row)?;
    let mut market = Market::default();
    let mut groups = BTreeMap::<String, Vec<Value>>::new();
    for o in offers {
        if let Some(part) = item(c, &mut market, &o, ts)? {
            groups.entry(o.seller).or_default().push(part);
        }
    }
    for (seller, parts) in groups {
        let p = digest(parts);
        let share = p["shareId"].as_str().unwrap_or_default().to_owned();
        enqueue_user_notification_tx(
            c,
            "provider",
            &seller,
            IDLE,
            "share_daily",
            &share,
            &format!("daily-idle:{seller}:{day}"),
            p,
            &time(ts)?,
        )?;
    }
    Ok(())
}

/// Recheck only members of this exact batch. A later edit gets its own clock,
/// and if the first member sold, the button should focus the next live one.
pub(crate) fn current_tx(
    c: &Connection,
    seller: &str,
    p: &Value,
    ts: i64,
) -> Result<Option<Value>> {
    let mut market = Market::default();
    let mut live = Vec::new();
    for part in p["items"].as_array().into_iter().flatten() {
        let o = c
            .query_row(
                &format!(
                    "SELECT {OFFER} FROM share_daily_offers
            WHERE id=?1 AND provider_user_id=?2 AND revision=?3 AND status='active'"
                ),
                params![part["offerId"].as_str(), seller, part["revision"].as_i64()],
                offer_row,
            )
            .optional()?;
        if let Some(o) = o
            && let Some(part) = item(c, &mut market, &o, ts)?
        {
            live.push(part);
        }
    }
    Ok((!live.is_empty()).then(|| digest(live)))
}
