//! The same completed UTC days inform the editor and the renewal reminder.
use super::*;

#[derive(Default)]
pub(super) struct Review {
    pub recent: Value,
    pub fit: Value,
}

pub(super) fn review(
    c: &Connection,
    s: &Sub,
    o: &Offer,
    policy: &Policy,
    ts: i64,
) -> Result<Review> {
    if s.trial || s.whole || !matches!(s.status.as_str(), "active" | "renewing") {
        return Ok(Review::default());
    }
    let today = day_of(ts);
    let start = today - PERIOD_DAYS;
    // Only paid days count. Sum the lots as in settle::quota_on, including
    // expansions and earlier periods, even on days with no usage report.
    let history = c.batch_rows(By::Subscription,
        "WITH RECURSIVE covered(day,until,quota,applied,sub) AS (
           SELECT max(first_day,?2),min(first_day+days,?3),daily_usd,applied_ms,subscription_id
           FROM share_daily_lots WHERE subscription_id IN (SELECT value FROM json_each(?1)) AND status IN ('active','closed')
             AND first_day<?3 AND first_day+days>?2
           UNION ALL SELECT day+1,until,quota,applied,sub FROM covered WHERE day+1<until
         )
         SELECT d.day,SUM(d.quota),MIN(d.applied),COALESCE(u.used_picos,'0'),COALESCE(u.unpriced_requests,0),d.sub
         FROM covered d LEFT JOIN share_daily_usage u ON u.subscription_id=d.sub AND u.day=d.day
         GROUP BY d.sub,d.day",
        params![s.id, start, today],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?, r.get::<_, i64>(4)?)),
    )?;
    if history.len() < 7 {
        return Ok(Review::default());
    }
    let spans = outage::spans(c, &s.share, start * DAY_MS)?;
    let mut days = 0;
    let mut peak = 0;
    let mut used_picos = Vec::new();
    let mut limited = false;
    for (day, quota, applied, raw, unpriced) in history {
        let Ok(used) = raw.parse::<i128>() else {
            return Ok(Review::default());
        };
        if down_ms(&spans, (day * DAY_MS).max(applied), (day + 1) * DAY_MS) <= 2 * HOUR_MS {
            days += 1;
        }
        // Even a day too short to count can prove a smaller quota unsafe.
        limited |= unpriced > 0 || used >= quota_picos(quota) * 9 / 10;
        peak = peak.max(used);
        if used > 0 {
            used_picos.push(raw);
        }
    }
    if days < 7 {
        return Ok(Review::default());
    }
    let mut review = Review {
        recent: json!({"days": days, "peakPicos": peak.to_string(), "usedPicos": used_picos}),
        fit: Value::Null,
    };
    if limited
        || !s.can_continue(ts)
        || renewal::refusal(c, s, o, ts)?.is_some()
        || crate::token_market::overflow::spent_tx(c, &s.id, start, Some(today))? > 0
    {
        return Ok(review);
    }
    if peak == 0 {
        review.fit = json!({"days": days, "peakPicos": "0", "unused": true});
    } else {
        // ceil(peak × 6/5 / step), without rounding the peak to cents first.
        let step = 5 * quota_picos(STEP_USD);
        let needed = ((peak * 6 + step - 1) / step) as i64 * STEP_USD;
        let daily = needed.max(o.least(policy)).max(s.next_min());
        let rate = s.renewal_rate.unwrap_or(o.rate);
        let saving = (day_fee(s.next(), rate) - day_fee(daily, rate)) * PERIOD_DAYS;
        if daily < s.next()
            && s.accepts_next(daily)
            && saving >= 100 * crate::market_common::MONEY_UNITS_PER_MINOR
        {
            review.fit = json!({"days": days, "peakPicos": peak.to_string(), "unused": false,
                "dailyUsd": daily, "savingUnits": units(saving)});
        }
    }
    Ok(review)
}
