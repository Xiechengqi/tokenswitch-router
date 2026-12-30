//! Platform-funded replacement of lost Client rent for Router and entry outages.
use super::*;

#[cfg(test)]
pub(crate) mod tests;

/// A discarded control reply is neither a probe nor evidence of downtime.
/// Keep this internal exception out of lease history and buyer notifications.
pub(crate) fn skipped_probe(c: &Connection, host: &str, at: i64) -> crate::db::Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO online_client_events(lease_id,event_key,kind,recorded_at)
         SELECT id,'probe_skipped:'||?2,'probe_skipped',?3 FROM online_client_leases
         WHERE installation_id=?1 AND released_at IS NULL AND activated_at<=?3",
        params![host, at / 300, at],
    )?;
    Ok(())
}

/// Union by slot: entry outages require a healthy sample inside the window.
/// Missing slots must be complete; failed samples need a recent restart.
/// Seek back by lease, even across UTC hours and renewals.
/// lastSeenMs is the Share watch's clock and may be stale or zero. The last
/// Client sample before startup is the evidence of this machine's health.
pub(super) fn platform_probes_tx(
    c: &Connection,
    lease: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<i64, AppError> {
    c.query_row(
        "WITH RECURSIVE slots(n) AS (
            SELECT ?2/300 UNION ALL SELECT n+1 FROM slots WHERE (n+1)*300<?3
         ), starts AS MATERIALIZED (
            SELECT created_ms/1000 AS boot FROM share_daily_events
            WHERE subject='router' AND kind='router_started'
              AND created_ms BETWEEN (?2-300)*1000 AND ?3*1000-1
         ), candidates AS MATERIALIZED (
            SELECT n, CASE WHEN p.bucket IS NULL THEN n*300 ELSE (
                SELECT max(boot) FROM starts WHERE p.checked_at>=boot AND p.checked_at<boot+300
            ) END AS cutoff
            FROM slots LEFT JOIN online_client_probes p ON p.lease_id=?1 AND p.bucket=n
            WHERE (p.healthy=0 AND p.checked_at>=?2 AND p.checked_at<?3)
               OR (p.bucket IS NULL AND n*300>=?2 AND (n+1)*300<=?4
                   AND NOT EXISTS(SELECT 1 FROM online_client_events
                       WHERE lease_id=?1 AND event_key='probe_skipped:'||n))
         ), covered AS (
            SELECT n FROM candidates
            WHERE cutoff IS NOT NULL AND (
                SELECT healthy FROM online_client_probes
                WHERE lease_id=?1 AND bucket<=(cutoff-1)/300 AND checked_at<cutoff
                  AND checked_at>=coalesce((SELECT unixepoch(health_fence_at)
                      FROM market_platform_contracts WHERE product_kind='client_host' AND product_ref=?1),0)
                ORDER BY bucket DESC LIMIT 1)
            UNION
            SELECT n FROM slots JOIN online_client_probes p ON p.lease_id=?1 AND p.bucket=n
            WHERE p.healthy=1 AND p.checked_at>=?2 AND p.checked_at<?3
              AND EXISTS(SELECT 1 FROM online_client_events WHERE lease_id=?1 AND event_key='entry_down:'||n)
         )
         SELECT count(*) FROM covered",
        params![lease,start.timestamp(),(end.timestamp_millis()+999)/1000,end.timestamp()],
        |r| r.get(0),
    ).map_err(db_error("count Client probes lost during Router downtime"))
}

/// Match the marginal commission on an ordinary delivery without making a
/// commission split or advancing the period's delivered gross.
fn net(before: i64, refund: i64, bps: i64) -> Result<i64, AppError> {
    use crate::market_commission::cumulative_fee;
    let after = before
        .checked_add(refund)
        .ok_or_else(|| AppError::Internal("Client cover gross overflow".into()))?;
    let fee = cumulative_fee(after, bps)? - cumulative_fee(before, bps)?;
    Ok(refund - fee)
}

/// What the seller is owed for one hour the platform refunded. Payment and
/// audit share this reading, so they cannot disagree. The delivered gross is
/// rebuilt from the period's earlier segments, because a refund leaves no
/// commission split. No commission row means 0%, as for ordinary rent, unless
/// the contract has recorded terms: then the row is lost and nothing is paid.
fn expected_tx(c: &Connection, source: &str) -> Result<Option<(String, String, i64)>, AppError> {
    let row: Option<(String, String, i64, i64, i64)> = c.query_row(
        "SELECT s.id,k.provider_user_id,s.amount_units,coalesce(m.rate_bps,0),
            (SELECT coalesce(sum(prior.amount_units),0) FROM market_platform_monthly_segments prior
                WHERE prior.period_id=p.id AND prior.service_available=1
                  AND julianday(prior.ended_at)<=julianday(s.started_at))
         FROM market_platform_service_evidence e JOIN market_platform_contracts k ON k.id=e.contract_id
         JOIN market_platform_periods p ON p.contract_id=k.id
         JOIN market_platform_monthly_segments s ON s.period_id=p.id AND s.source_id=e.id
         LEFT JOIN market_commission_periods m ON m.contract_id=k.id AND m.source_kind='monthly_period' AND m.source_id=p.id
         WHERE e.id=?1 AND e.source_kind='client_host_health' AND e.reason_code='platform_down'
           AND k.product_kind='client_host' AND e.service_available=0 AND s.service_available=0
           AND e.started_at=s.started_at AND e.ended_at=s.ended_at
           AND (m.id IS NOT NULL OR NOT EXISTS(SELECT 1 FROM market_commission_contract_terms
               WHERE contract_id=k.id AND policy_version>0))
           AND (s.amount_units=0 OR EXISTS(
               SELECT 1 FROM market_journal_transactions j JOIN market_journal_postings w ON w.journal_id=j.id
               WHERE j.id=s.journal_id AND j.source_kind='monthly_segment' AND j.source_id=s.id AND j.action='refund'
                 AND w.account_kind='wallet_available' AND w.subject_id=k.buyer_user_id AND w.signed_units=-s.amount_units))",
        params![source], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    ).optional().map_err(db_error("read Client refund and frozen commission"))?;
    row.map(|(segment, seller, refund, bps, before)| {
        Ok((segment, seller, net(before, refund, bps)?))
    })
    .transpose()
}

/// Runs in the refund's transaction. A hold on the seller's own wallet only
/// stops spending, so it must not stop this credit and with it the buyer's
/// refund. Contract, buyer and provider holds were checked before the refund.
pub(super) fn credit_tx(c: &Connection, source: &str, now: &str) -> Result<(), AppError> {
    if let Some((segment, seller, units)) = expected_tx(c, source)?
        && units > 0
    {
        crate::market_wallet::credit_client_cover_tx(c, &seller, units, &segment, now)?;
    }
    Ok(())
}

pub(crate) fn mismatch_tx(c: &Connection, source: &str) -> Result<bool, AppError> {
    let Some((segment, seller, units)) = expected_tx(c, source)? else {
        return Ok(true);
    };
    Ok(c.query_row(
        "SELECT count(*)!=?4 OR count(*) FILTER (WHERE seal.posting_count=2
             AND (SELECT count(*) FROM market_journal_postings WHERE journal_id=j.id)=2
             AND EXISTS(SELECT 1 FROM market_journal_postings WHERE journal_id=j.id
                 AND account_kind='owner_loss' AND subject_id='owner' AND signed_units=?3)
             AND EXISTS(SELECT 1 FROM market_journal_postings WHERE journal_id=j.id
                 AND account_kind='wallet_available' AND subject_id=?2 AND signed_units=-?3))!=?4
         FROM market_journal_transactions j LEFT JOIN market_journal_seals seal ON seal.journal_id=j.id
         WHERE j.source_kind='monthly_segment' AND j.source_id=?1 AND j.action='platform_cover'",
        params![segment,seller,units,i64::from(units>0)], |r| r.get(0),
    )?)
}
