//! The platform replaces only the seller's lost net income. Escrow and
//! commission still use the buyer's full refund, including Router outages.
use super::*;

/// Shared provider totals, next payment and daily lines. Fully refunded
/// days are absent from the service income view but can still have a cover.
pub(crate) const INCOME: &str = "SELECT date(x.day*86400,'unixepoch') AS day, d.subscription_id,
    x.cover_units AS amount,
    CASE WHEN x.status='credited' THEN x.cover_units ELSE 0 END AS credited,
    CASE WHEN x.status='pending' AND d.payout!='disputed' THEN x.cover_units ELSE 0 END AS pending,
    CASE WHEN d.payout='disputed' THEN x.cover_units ELSE 0 END AS restricted,
    strftime('%Y-%m-%dT%H:%M:%fZ',d.unlock_ms/1000.0,'unixepoch') AS unlock_at
    FROM share_daily_covers x JOIN share_daily_settlements d USING(lot_id,day)
    WHERE x.seller_user_id=?1 AND x.status!='void' AND d.payout!='refunded'";

/// Preserve the escrow view. Only explicit covers need payment evidence,
/// so a day settled before rollout is never inferred to be missing money.
pub(crate) const MISMATCHES: &str = "SELECT id FROM share_daily_mismatches
    UNION ALL
    SELECT x.lot_id AS id FROM share_daily_covers x
    LEFT JOIN share_daily_settlements d USING(lot_id,day)
    LEFT JOIN share_daily_lots l ON l.id=x.lot_id
    LEFT JOIN market_journal_transactions j ON j.source_kind='share_daily_day'
        AND j.source_id=x.lot_id||':'||x.day AND j.action='platform_cover'
    WHERE d.lot_id IS NULL OR l.provider_user_id IS NOT x.seller_user_id
       OR x.cover_units>d.refund_units OR x.platform_down_seconds>d.down_seconds
       OR (x.status='void')!=(d.payout='refunded')
       OR (x.status='credited')!=(j.id IS NOT NULL)
       OR (x.status='credited' AND (
           d.payout NOT IN ('none','credited') OR x.paid_ms<d.unlock_ms
           OR NOT EXISTS(SELECT 1 FROM market_journal_seals WHERE journal_id=j.id AND posting_count=2)
           OR NOT EXISTS(SELECT 1 FROM market_journal_postings WHERE journal_id=j.id
               AND account_kind='owner_loss' AND subject_id='owner' AND signed_units=x.cover_units)
           OR NOT EXISTS(SELECT 1 FROM market_journal_postings WHERE journal_id=j.id
               AND account_kind='wallet_available' AND subject_id=x.seller_user_id AND signed_units=-x.cover_units)
       ))";

/// A restart can relabel outages from just before the last watch. Earlier
/// days can settle as usual. A missing or stale start cannot block billing.
pub(super) fn known_until(c: &Connection, ts: i64) -> Result<i64> {
    let from: Option<i64> = c.query_row(
        &format!(
            "SELECT min(coalesce(nullif(json_extract(detail_json,'$.lastSeenMs'),0),created_ms)-?1)
             {} AND created_ms>?2 AND created_ms<=?3",
            restart::PENDING
        ),
        params![restart::BEFORE_MS, ts - restart::RECOVER_MS, ts],
        |r| r.get(0),
    )?;
    Ok(from.unwrap_or(ts))
}

/// Count only time exclusively down on the Router. The watch normally
/// produces disjoint intervals. Take their union here so even an overlap
/// cannot turn a seller outage into a platform expense.
pub(super) fn platform_seconds(
    c: &Connection,
    share: &str,
    spans: &[Span],
    start: i64,
    end: i64,
) -> Result<i64> {
    let mut through = start;
    let mut union = 0;
    for span in spans {
        let to = span.to.unwrap_or(end).min(end);
        union += (to - span.from.max(through)).max(0);
        through = through.max(to);
    }
    let seller = down_ms(&outage::seller_spans(c, share, start)?, start, end);
    // Round each duration exactly as the buyer's refund does.
    Ok((union / 1000 - seller / 1000).max(0))
}

pub(super) fn amount(fee: i64, bps: i64, back: i64, seller_back: i64) -> i64 {
    let net = |gross| gross - commission(gross, bps);
    net(fee - seller_back) - net(fee - back)
}

pub(super) fn record(
    c: &Connection,
    l: &Lot,
    day: i64,
    units: i64,
    seconds: i64,
    ts: i64,
) -> Result<()> {
    if units > 0 {
        c.execute(
            "INSERT INTO share_daily_covers(lot_id,day,seller_user_id,cover_units,platform_down_seconds,status,created_ms)
             VALUES(?1,?2,?3,?4,?5,'pending',?6)",
            params![l.id, day, l.seller, units, seconds, ts],
        )?;
    }
    Ok(())
}

// Include fully refunded days and any outstanding payment on an already
// credited day. A lot can be closed before its cover matures.
pub(super) const DUE: &str = "SELECT d.lot_id,d.day,d.unlock_ms FROM share_daily_covers x
     JOIN share_daily_settlements d USING(lot_id,day)
     WHERE x.status='pending' AND d.payout IN ('none','credited') AND d.unlock_ms<=?1
       AND (d.retry_ms IS NULL OR d.retry_ms<=?1)";

pub(super) fn pay(c: &Connection, lot: &str, day: i64, ts: i64) -> Result<()> {
    let due: Option<(String, i64)> = c
        .query_row(
            "SELECT x.seller_user_id,x.cover_units FROM share_daily_covers x
         JOIN share_daily_settlements d USING(lot_id,day)
         WHERE x.lot_id=?1 AND x.day=?2 AND x.status='pending'
           AND d.payout IN ('credited','none') AND d.unlock_ms<=?3",
            params![lot, day, ts],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((seller, units)) = due else {
        return Ok(());
    };
    crate::market_wallet::credit_daily_cover_tx(
        c,
        &seller,
        units,
        &format!("{lot}:{day}"),
        &time(ts)?,
    )?;
    if c.execute(
        "UPDATE share_daily_covers SET status='credited',paid_ms=?3
         WHERE lot_id=?1 AND day=?2 AND status='pending'",
        params![lot, day, ts],
    )? != 1
    {
        return Err(AppError::Internal(
            "daily cover changed during payment".into(),
        ));
    }
    Ok(())
}

pub(super) fn void(c: &Connection, lot: &str, day: i64) -> Result<()> {
    c.execute(
        "UPDATE share_daily_covers SET status='void' WHERE lot_id=?1 AND day=?2 AND status='pending'",
        params![lot, day],
    )?;
    Ok(())
}
