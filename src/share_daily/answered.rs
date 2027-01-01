//! Only explicit, recognizable upstream model reports are evidence.
use super::*;
use content::{Change, Kind};
use content_notices::{known_model, undated};

fn base(name: &str) -> &str {
    let mut name = name.rsplit('/').next().unwrap_or_default().trim();
    loop {
        let next = match name.rsplit_once(['-', '@', ':']) {
            Some((
                stem,
                "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "latest"
                | "thinking",
            )) => stem,
            _ => name
                .split_once(':')
                .map_or_else(|| undated(name), |(stem, _)| stem),
        };
        if next == name {
            return name;
        }
        name = next;
    }
}

fn different(c: &Connection, sent: &str, reported: &str) -> Result<bool> {
    let sent = sent.trim().to_ascii_lowercase();
    let reported = reported.trim().to_ascii_lowercase();
    if base(&sent) == base(&reported) {
        return Ok(false);
    }
    // A price prefix is not evidence of an exact model. Also compare the
    // unwrapped keys so two dated releases or supplier channels stay one.
    let resolve = |name: &str| {
        let clean = base(name);
        if clean != name
            && let Some(key) = known_model(c, clean)?
        {
            return Ok(Some(key));
        }
        known_model(c, name)
    };
    Ok(matches!((resolve(&sent)?, resolve(&reported)?), (Some(a),Some(b)) if base(&a) != base(&b)))
}

/// Run only for an accepted revision with a report. Use the receipt's
/// authenticated buyer and the paid base lot covering the actual start.
pub(crate) fn record(
    c: &Connection,
    log: &crate::models::ShareRequestLogEntry,
    reported: &str,
) -> Result<()> {
    let reported = reported.trim();
    let sent = [
        &log.actual_model,
        &log.request_model,
        &log.requested_model,
        &log.model,
    ]
    .into_iter()
    .map(|v| v.trim())
    .find(|v| !v.is_empty())
    .unwrap_or_default();
    if log.is_health_check
        || !(200..300).contains(&log.status_code)
        || log.usage_state == "pending"
        || !matches!(
            log.stream_status.as_deref().unwrap_or(""),
            "" | "completed" | "success" | "response.completed"
        )
        || [sent, reported]
            .iter()
            .any(|v| v.is_empty() || v.chars().count() > 128 || v.contains(char::is_control))
        || !different(c, sent, reported)?
    {
        return Ok(());
    }
    c.execute(
        "INSERT INTO share_daily_answers(request_id,share_id,buyer_email,subscription_id,sent_model,reported_model,started_ms,usage_revision)
         SELECT l.request_id,l.share_id,s.buyer_email,s.id,?2,?3,coalesce(l.started_at_ms,l.created_at*1000) AS at_ms,l.usage_revision
         FROM share_request_logs l
         CROSS JOIN share_daily_subscriptions s INDEXED BY share_daily_paid_buyer
         CROSS JOIN share_daily_lots p INDEXED BY share_daily_record_period
         WHERE l.request_id=?1 AND s.share_id=l.share_id AND s.installation_id=l.installation_id
           AND s.buyer_email=l.user_email COLLATE NOCASE AND s.kind='paid'
           AND s.created_ms<=at_ms AND (s.ended_ms IS NULL OR s.ended_ms>at_ms)
           AND p.subscription_id=s.id AND p.kind='base' AND p.status IN ('active','closed')
           AND p.first_day+p.days>at_ms/?4 AND p.first_day<=at_ms/?4 AND p.applied_ms<=at_ms
           AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
           AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)
         ON CONFLICT(request_id) DO UPDATE SET sent_model=excluded.sent_model,reported_model=excluded.reported_model,
           usage_revision=excluded.usage_revision,started_ms=excluded.started_ms
         WHERE excluded.subscription_id=share_daily_answers.subscription_id
           AND excluded.usage_revision>share_daily_answers.usage_revision",
        params![log.request_id,sent,reported,DAY_MS],
    )?;
    Ok(())
}

pub(crate) fn expire(c: &Connection, ts: i64) -> Result<()> {
    c.execute(
        "DELETE FROM share_daily_answers WHERE started_ms<?1",
        params![ts - 30 * DAY_MS],
    )?;
    Ok(())
}

// Seek the fifth report before walking a week of receipts. A revision
// replaces the whole receipt. Count only reports still bound to that revision
// and that subscription, over the same successful paid requests. Paid periods
// may overlap after a resume, so a request counts once however many cover it.
// Subscriptions that ended this week stay in: callers match their own by ID, and
// the market must keep saying so after the buyer who saw it has left.
pub(super) fn changes(c: &Connection, share: &str, ts: i64) -> Result<Vec<(String, Change)>> {
    Ok(c.batch_rows(By::Share,
        "WITH pairs AS (
           SELECT s.share_id,s.id,a.sent_model,a.reported_model,count(*) AS n
           FROM share_daily_subscriptions s INDEXED BY idx_share_daily_sub_share
           CROSS JOIN share_request_logs l INDEXED BY client_first_call
           LEFT JOIN share_daily_answers a ON a.request_id=l.request_id AND a.subscription_id=s.id
                AND a.usage_revision=l.usage_revision AND a.started_ms=coalesce(l.started_at_ms,l.created_at*1000)
           WHERE s.share_id IN (SELECT value FROM json_each(?1)) AND s.status IN ('active','renewing','closing','ended')
             AND s.kind='paid' AND (s.ended_ms IS NULL OR s.ended_ms>?2)
             AND EXISTS(SELECT 1 FROM share_daily_answers a INDEXED BY share_daily_answers_buyer
               WHERE a.share_id=s.share_id AND a.buyer_email=s.buyer_email AND a.started_ms BETWEEN ?2 AND ?3
                 AND a.subscription_id=s.id LIMIT 1 OFFSET 4)
             AND l.share_id=s.share_id AND l.user_email=s.buyer_email COLLATE NOCASE AND l.installation_id=s.installation_id
             AND l.created_at BETWEEN ?2/1000 AND ?3/1000
             AND coalesce(l.started_at_ms,l.created_at*1000) BETWEEN ?2 AND ?3
             AND EXISTS(SELECT 1 FROM share_daily_lots p INDEXED BY share_daily_record_period
               WHERE p.subscription_id=s.id AND p.kind='base' AND p.status IN ('active','closed')
                 AND p.first_day+p.days>coalesce(l.started_at_ms,l.created_at*1000)/?4
                 AND p.first_day<=coalesce(l.started_at_ms,l.created_at*1000)/?4
                 AND p.applied_ms<=coalesce(l.started_at_ms,l.created_at*1000))
             AND l.is_health_check=0 AND l.status_code BETWEEN 200 AND 299 AND l.usage_state!='pending'
             AND coalesce(l.stream_status,'') IN ('','completed','success','response.completed')
             AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
             AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)
           GROUP BY s.id,a.sent_model,a.reported_model
         ), totals AS (
           SELECT *,sum(n) OVER w AS total,sum(n) FILTER (WHERE reported_model IS NOT NULL) OVER w AS answered
           FROM pairs WINDOW w AS (PARTITION BY id)
         )
         SELECT id,sent_model,reported_model,n,share_id FROM totals
         WHERE reported_model IS NOT NULL AND answered>=5 AND answered*20>=total
         ORDER BY id,sent_model,reported_model",
        params![share,ts-WEEK_MS+1,ts,DAY_MS], |r| Ok((r.get(0)?,Change {
            kind: Kind::Answered,before:r.get(1)?,after:r.get(2)?,count:Some(r.get(3)?),
        })))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_two_distinct_known_models() {
        let c = crate::test_support::database().unwrap();
        crate::model_price_catalog::load(&c, 1_800_000_000).unwrap();
        let sent = "gpt-6.3-astra";
        c.execute("INSERT OR REPLACE INTO model_price_aliases VALUES('test-astra','exact',?1,1,'admin',1)", params![sent]).unwrap();
        for name in [
            "OPENAI/Gpt-6.3-Astra",
            "gpt-6.3-astra-20261001",
            "gpt-6.3-astra-2026-10-01",
            "gpt-6.3-astra-latest",
            "gpt-6.3-astra:free",
            "gpt-6.3-astra-high",
            "gpt-6.3-astra@low",
            "openai/test-astra-20261001-high:free",
            "gpt-5.4-mini-unrecognized",
            "unknown",
            "",
        ] {
            assert!(!different(&c, sent, name).unwrap(), "{name}");
        }
        assert!(different(&c, sent, "gpt-5.4-mini").unwrap());
        assert!(different(&c, "OPENAI/test-astra@low", "gpt-5.4-mini-20261001:free").unwrap());
        assert!(!different(&c, "unknown", "gpt-5.4-mini").unwrap());
    }
}
