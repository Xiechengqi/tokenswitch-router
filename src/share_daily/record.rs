//! The public seller history. Only the aggregate leaves the database, and the
//! seller preview uses the same privacy thresholds as the anonymous catalog.
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    selling_days: Option<i64>,
    delivered_days: i64,
    renewals: Option<Renewals>,
    claims: Claims,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Renewals {
    completed: i64,
    renewed: i64,
    percent: Option<i64>,
    seller_stopped: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Claims {
    Private {
        pending: bool,
    },
    Counts {
        total: i64,
        seller_refunds: i64,
        admin_refunds: i64,
        timeouts: i64,
        rejected: i64,
        median_response_ms: Option<i64>,
    },
}

// The two settlement ranges use separate indexes. The first day is all-time,
// while the distinct count only visits days with some service in the window.
// A higher sequence proves the next base lot ran, including resumed renewals
// (lot_started instead of renewed). Revocation can finish long after closing.
const HISTORY: &str = "
WITH requested(seller) AS (SELECT DISTINCT value FROM json_each(?1)),
paid AS MATERIALIZED (
    SELECT provider_user_id AS seller, buyer_user_id AS buyer, id, period_seq, status,
           end_reason, seller_declined, ended_ms, updated_ms
    FROM share_daily_subscriptions
    WHERE kind='paid' AND provider_user_id IN requested AND buyer_user_id!=provider_user_id
), sales AS (
    SELECT seller,
        min((SELECT min(day) FROM share_daily_settlements WHERE subscription_id=s.id)) AS first_day,
        sum((SELECT count(DISTINCT day) FROM share_daily_settlements
             WHERE subscription_id=s.id AND day BETWEEN ?2 AND ?3
             AND service_seconds>down_seconds)) AS delivered
    FROM paid s GROUP BY seller
), periods AS (
    SELECT s.seller, s.buyer, l.period_seq<s.period_seq AS renewed,
           l.period_seq<s.period_seq OR
               (s.end_reason IN ('cancelled','balance') AND NOT s.seller_declined) AS eligible
    FROM paid s JOIN share_daily_lots l ON l.subscription_id=s.id
    WHERE l.kind='base' AND l.status IN ('active','closed') AND l.first_day+l.days BETWEEN ?2 AND ?3
      AND (l.period_seq<s.period_seq OR (
           l.period_seq=s.period_seq AND s.status IN ('closing','ended') AND s.end_reason!='exit'
           AND coalesce((SELECT created_ms FROM share_daily_events
                         WHERE subject=s.id AND kind='closing' ORDER BY seq DESC LIMIT 1),
                        s.ended_ms,s.updated_ms)>=(l.first_day+l.days)*?4))
), renewals AS (
    SELECT seller, count(DISTINCT buyer) AS buyers,
           count(DISTINCT buyer) FILTER (WHERE eligible) AS eligible_buyers,
           sum(eligible) AS completed, sum(renewed) AS renewed, sum(NOT eligible) AS stopped
    FROM periods GROUP BY seller
), claims AS (
    SELECT s.seller, s.buyer, k.resolution, f.response,
        CASE f.response WHEN 'timeout' THEN ?5
        WHEN 'refund' THEN k.resolved_ms - max(k.opened_ms,f.deadline_ms-?5)
        WHEN 'declined' THEN CAST(round((julianday(n.created_at)-2440587.5)*?4) AS INTEGER)
                              - max(k.opened_ms,f.deadline_ms-?5) END AS elapsed
    FROM paid s CROSS JOIN share_daily_claims k ON k.subscription_id=s.id
    LEFT JOIN market_claim_feedback f ON f.market='share' AND f.claim_id=k.id
    LEFT JOIN market_notification_outbox n ON f.response='declined'
        AND n.dedupe_key='share_daily_claim:'||k.id||':declined'
    WHERE k.opened_ms BETWEEN ?2*?4 AND ?6 AND f.response IS NOT 'withdrawn'
      AND (k.resolved_ms IS NULL OR k.resolution IS NOT NULL)
), ranked AS (
    SELECT *, row_number() OVER (PARTITION BY seller ORDER BY elapsed IS NULL,elapsed) AS pos,
           count(elapsed) OVER (PARTITION BY seller) AS samples FROM claims
), feedback AS (
    SELECT seller, count(DISTINCT buyer) AS buyers, count(*) AS total, max(resolution IS NULL) AS pending,
        count(*) FILTER (WHERE resolution='refund' AND response='refund') AS voluntary,
        count(*) FILTER (WHERE resolution='refund' AND coalesce(response,'manual') NOT IN ('refund','timeout')) AS admin,
        count(*) FILTER (WHERE resolution='refund' AND response='timeout') AS timeouts,
        count(*) FILTER (WHERE resolution='reject') AS rejected,
        CAST(round(avg(elapsed) FILTER (WHERE pos BETWEEN (samples+1)/2 AND (samples+2)/2)) AS INTEGER) AS median
    FROM ranked GROUP BY seller
)
SELECT q.seller, ?3-s.first_day, coalesce(s.delivered,0),
       coalesce(r.buyers=1 OR r.eligible_buyers=1,0), coalesce(r.completed,0), coalesce(r.renewed,0), coalesce(r.stopped,0),
       coalesce(f.buyers=1,0), f.pending, coalesce(f.total,0), coalesce(f.voluntary,0),
       coalesce(f.admin,0), coalesce(f.timeouts,0), coalesce(f.rejected,0), f.median
FROM requested q LEFT JOIN sales s USING(seller) LEFT JOIN renewals r USING(seller) LEFT JOIN feedback f USING(seller)";

fn history_params(sellers: &[&str], ts: i64) -> impl crate::db::Params {
    let today = day_of(ts);
    params![
        json!(sellers).to_string(),
        today - 89,
        today,
        DAY_MS,
        72 * HOUR_MS,
        ts
    ]
}

pub(super) fn of<'a>(
    c: &Connection,
    sellers: impl IntoIterator<Item = &'a str>,
    ts: i64,
) -> Result<BTreeMap<String, Record>> {
    let sellers: Vec<_> = sellers.into_iter().collect();
    if sellers.is_empty() {
        return Ok(BTreeMap::new());
    }
    let records = rows(c, HISTORY, history_params(&sellers, ts), |r| {
        let renewals = if r.get(3)? {
            None
        } else {
            let completed: i64 = r.get(4)?;
            let renewed: i64 = r.get(5)?;
            Some(Renewals {
                completed,
                renewed,
                percent: (completed >= 5).then(|| (100 * renewed + completed / 2) / completed),
                seller_stopped: r.get(6)?,
            })
        };
        let claims = if r.get(7)? {
            Claims::Private { pending: r.get(8)? }
        } else {
            Claims::Counts {
                total: r.get(9)?,
                seller_refunds: r.get(10)?,
                admin_refunds: r.get(11)?,
                timeouts: r.get(12)?,
                rejected: r.get(13)?,
                median_response_ms: r.get(14)?,
            }
        };
        Ok((
            r.get(0)?,
            Record {
                selling_days: r
                    .get::<_, Option<i64>>(1)?
                    .filter(|days| *days >= WEEK_DAYS),
                delivered_days: r.get(2)?,
                renewals,
                claims,
            },
        ))
    })?;
    Ok(records.into_iter().collect())
}

pub(super) fn one(c: &Connection, seller: &str, ts: i64) -> Result<Record> {
    of(c, [seller], ts)?
        .remove(seller)
        .ok_or_else(|| missing("seller record"))
}

/// Only public counts enter the ranking snapshot. A private count is not zero.
pub(crate) fn forced_refunds<'a>(
    c: &Connection,
    sellers: impl IntoIterator<Item = &'a str>,
    ts: i64,
) -> Result<BTreeMap<String, i64>> {
    Ok(of(c, sellers, ts)?
        .into_iter()
        .filter_map(|(seller, record)| match record.claims {
            Claims::Private { .. } => None,
            Claims::Counts {
                admin_refunds,
                timeouts,
                ..
            } => Some((seller, admin_refunds + timeouts)),
        })
        .collect())
}

pub(crate) fn provider_record(
    c: &Connection,
    seller: &str,
    ts: i64,
    listed: bool,
) -> Result<Option<Record>> {
    let record = one(c, seller, ts)?;
    let has_claims = !matches!(record.claims, Claims::Counts { total: 0, .. });
    Ok((listed || record.delivered_days > 0 || has_claims).then_some(record))
}

#[cfg(test)]
pub(crate) fn assert_record_indexes(c: &Connection, ts: i64) {
    let plan = rows(
        c,
        &format!("EXPLAIN QUERY PLAN {HISTORY}"),
        history_params(&["seller-0", "seller-1"], ts),
        |r| r.get::<_, String>(3),
    )
    .unwrap()
    .join("\n");
    eprintln!("{plan}");
    assert!(
        plan.lines()
            .any(|line| line.contains("SEARCH share_daily_subscriptions ")
                && line.contains("provider_user_id=?"))
    );
    assert!(
        plan.lines()
            .any(|line| line.contains("SEARCH k ") && line.contains("subscription_id=?"))
    );
}
