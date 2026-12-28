//! The marketplace decision is local to Router; host delivery is an outbox.
use super::*;
use std::collections::HashSet;

/// Stop new orders before runtime GC checks the remaining obligations. The
/// writer transaction serializes this with checkout, heartbeats and relisting.
pub(crate) fn unlist_offline_tx(
    tx: &Transaction<'_>,
    cutoff: &str,
    connected: &HashSet<String>,
    now: i64,
) -> Result<usize, AppError> {
    let candidates = {
        let mut stmt = tx
            .prepare(
                "SELECT l.installation_id, l.state!='unlisted' FROM online_client_listings l
                 JOIN installations i ON i.id=l.installation_id
                 WHERE i.last_seen_at < ?1 AND (
                     l.state!='unlisted' OR (l.unlist_pending=1 AND NOT EXISTS (
                         SELECT 1 FROM online_client_protection p WHERE p.installation_id=l.installation_id
                     ))
                 )",
            )
            .market()?;
        stmt.query_map(params![cutoff], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        })
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?
    };
    let mut unlisted = 0;
    for (id, listed) in candidates {
        // A live control tunnel can precede the first heartbeat after reconnect.
        if connected.contains(&id) {
            continue;
        }
        if listed {
            request_unlist(tx, &id, now)?;
            unlisted += 1;
        } else {
            // Settlement can finish while the host is disconnected. Leave
            // exactly one unlock command ready for its next connection.
            schedule_unlist(tx, &id)?;
        }
    }
    Ok(unlisted)
}

pub(crate) fn request_unlist(c: &Connection, id: &str, now: i64) -> Result<(), AppError> {
    c.execute("UPDATE online_client_listings SET state='unlisted',unlist_pending=1,
        unlisted_at=?2,revision=revision+1,challenge=NULL,challenge_until=NULL,paused_at=NULL,updated_at=?2
        WHERE installation_id=?1 AND state!='unlisted'",params![id,now]).market()?;
    schedule_unlist(c, id)
}

pub(super) fn schedule_unlist(c: &Connection, id: &str) -> Result<(), AppError> {
    let ready:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_listings l
        WHERE l.installation_id=?1 AND l.state='unlisted' AND l.unlist_pending=1
        AND NOT EXISTS(SELECT 1 FROM online_client_leases r WHERE r.installation_id=?1 AND r.released_at IS NULL)
        AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.host_id=?1 AND (t.cleanup_confirmed_at IS NULL OR t.status='finance_pending'))
        AND NOT EXISTS(SELECT 1 FROM online_client_operations o WHERE o.installation_id=?1 AND o.sequence=l.sequence AND json_extract(o.request_json,'$.action.operation')='unlist'))",params![id],|r|r.get(0)).market()?;
    if ready {
        let seq = advance(c, id)?;
        queue(c, id, seq, json!({"operation":"unlist"}))?;
    }
    Ok(())
}
