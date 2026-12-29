//! A restart may briefly disconnect many independent sellers. Only relabel
//! completed outages. The clock and the settlement ledger stay untouched.
use super::*;
use std::collections::{BTreeMap, HashSet};

mod recovery;
pub(crate) use recovery::Recovery;

#[cfg(test)]
mod tests;

const DEDUP_MS: i64 = MINUTE_MS;
const RECENT_MS: i64 = 2 * MINUTE_MS;
pub(super) const BEFORE_MS: i64 = 20_000;
const START_MS: i64 = 3 * MINUTE_MS;
pub(super) const RECOVER_MS: i64 = 5 * MINUTE_MS;

// Use the offer the worker was watching, including closed offers with sold days.
const OFFERS: &str = "WITH offers AS (
    SELECT share_id,installation_id,provider_user_id,
           row_number() OVER (PARTITION BY share_id ORDER BY created_ms DESC,id DESC) AS n
    FROM share_daily_offers WHERE created_ms<=?1
)";

#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    last_seen_ms: i64,
    #[serde(default)]
    recovery: Option<Recovery>,
    // A Client with conflicting owners counts in the denominator only.
    online: BTreeMap<String, Option<String>>,
}

fn last_seen_ms(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        "SELECT coalesce(max(evaluated_ms),0) FROM share_daily_watch",
        [],
        |r| r.get(0),
    )?)
}

fn record(c: &Connection, started: i64, recovery: Option<&Recovery>) -> Result<()> {
    let recovery = recovery.map(|r| r.watched(c)).transpose()?;
    let previous: Option<i64> = c
        .query_row(
            "SELECT created_ms FROM share_daily_events WHERE subject='router'
         AND kind='router_started' ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    // A second deployment may have a different set of healthy Shares.
    if previous.is_some_and(|at| started < at + DEDUP_MS)
        && recovery.as_ref().is_none_or(Recovery::is_empty)
    {
        return Ok(());
    }
    let last_seen_ms = last_seen_ms(c)?;
    let online = rows(
        c,
        &format!(
            "{OFFERS}
        SELECT installation_id,CASE WHEN min(provider_user_id)=max(provider_user_id)
               THEN min(provider_user_id) END
        FROM offers f JOIN share_daily_watch w USING(share_id)
        WHERE n=1 AND w.evaluated_ms BETWEEN ?2 AND ?1
        AND NOT EXISTS(SELECT 1 FROM share_daily_outages o WHERE o.share_id=f.share_id
            AND o.started_ms<=?3 AND (o.ended_ms IS NULL OR o.ended_ms>?3))
        GROUP BY installation_id"
        ),
        params![
            last_seen_ms,
            last_seen_ms - RECENT_MS,
            last_seen_ms - BEFORE_MS
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?
    .into_iter()
    .collect();
    event(
        c,
        ROUTER,
        ROUTER,
        "router_started",
        json!(Snapshot {
            last_seen_ms,
            recovery,
            online
        }),
        started,
    )
}

struct Outage {
    share: String,
    client: String,
    seller: String,
    reason: String,
    span: Span,
}

fn affected(snapshot: &Snapshot, started: i64, outages: Vec<Outage>) -> Vec<Outage> {
    let mut clients = HashSet::new();
    let mut sellers = HashSet::new();
    let mut quick = Vec::new();
    let mut legacy = Vec::new();
    for o in outages {
        let Some(end) = o.span.to else { continue };
        if o.reason != outage::OFFLINE
            || o.span.from < snapshot.last_seen_ms - BEFORE_MS
            || o.span.from > started + START_MS
            || !(started..=started + RECOVER_MS).contains(&end)
        {
            continue;
        }
        let old_match = snapshot.online.get(&o.client).and_then(Option::as_ref) == Some(&o.seller);
        if old_match {
            // Keep the original denominator and evidence for longer outages.
            clients.insert(o.client.clone());
            sellers.insert(o.seller.clone());
        }
        if o.span.from >= started
            && snapshot
                .recovery
                .as_ref()
                .is_some_and(|r| r.during(&o.share, end - started).is_some())
        {
            quick.push(o);
        } else if old_match {
            legacy.push(o);
        }
    }
    if clients.len() >= 2 && clients.len() * 2 >= snapshot.online.len() && sellers.len() >= 2 {
        quick.extend(legacy);
    }
    quick
}

fn classify(c: &Connection, snapshot: &Snapshot, started: i64) -> Result<usize> {
    if snapshot.last_seen_ms <= 0 || snapshot.last_seen_ms > started {
        return Ok(0);
    }
    let outages = rows(
        c,
        &format!(
            "{OFFERS}
        SELECT o.share_id,f.installation_id,f.provider_user_id,o.reason,o.started_ms,o.ended_ms
        FROM offers f CROSS JOIN share_daily_outages o ON o.share_id=f.share_id
        WHERE n=1 AND o.started_ms BETWEEN ?2 AND ?3"
        ),
        params![
            snapshot.last_seen_ms,
            snapshot.last_seen_ms - BEFORE_MS,
            started + START_MS
        ],
        |r| {
            Ok(Outage {
                share: r.get(0)?,
                client: r.get(1)?,
                seller: r.get(2)?,
                reason: r.get(3)?,
                span: Span {
                    from: r.get(4)?,
                    to: r.get(5)?,
                },
            })
        },
    )?;
    let matches = affected(snapshot, started, outages);
    for o in &matches {
        c.execute(
            "UPDATE share_daily_outages SET reason=?3 WHERE share_id=?1 AND started_ms=?2",
            params![o.share, o.span.from, outage::ROUTER_RESTART],
        )?;
    }
    Ok(matches.len())
}

// Always consume starts in sequence. The last append-only marker is the cursor,
// even if a different process recorded the next start.
pub(super) const PENDING: &str = "FROM share_daily_events
    WHERE subject='router' AND kind='router_started' AND seq>coalesce((
        SELECT json_extract(detail_json,'$.startSeq') FROM share_daily_events
        WHERE subject='router' AND kind='router_start_checked' ORDER BY seq DESC LIMIT 1
    ),0)";

fn check_pending(c: &Connection, ts: i64) -> Result<Option<i64>> {
    while let Some((seq, started, raw)) = c
        .query_row(
            &format!("SELECT seq,created_ms,detail_json {PENDING} ORDER BY seq LIMIT 1"),
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
    {
        if ts < started + RECOVER_MS {
            return Ok(Some(started + RECOVER_MS));
        }
        // An unreadable snapshot proves nothing and must not block later starts.
        let count = match serde_json::from_str(&raw) {
            Ok(snapshot) => classify(c, &snapshot, started)?,
            Err(_) => 0,
        };
        event(
            c,
            ROUTER,
            ROUTER,
            "router_start_checked",
            json!({"startSeq":seq,"outages":count}),
            ts,
        )?;
    }
    Ok(None)
}

pub(super) struct Tracker {
    pub(super) recovery: Option<std::sync::Arc<Recovery>>,
    start: Option<i64>,
    next: Option<i64>,
}

impl Tracker {
    pub(super) fn new(ts: i64) -> Self {
        Self {
            recovery: None,
            start: Some(ts),
            next: Some(ts),
        }
    }

    /// An error postpones the evaluation. After a minute give up on the record:
    /// waiting longer would itself count as an interruption for every buyer.
    pub(super) fn before_evaluation(&mut self, c: &Connection, ts: i64) -> Result<()> {
        if let Some(started) = self.start {
            match atomic(c, |c| record(c, started, self.recovery.as_deref())) {
                Err(error) if ts < started + MINUTE_MS => return Err(error),
                Err(error) => tracing::error!(%error, "Router start not recorded"),
                Ok(()) => {}
            }
            self.start = None;
        }
        Ok(())
    }

    pub(super) fn after_evaluation(&mut self, c: &Connection, ts: i64) -> Result<()> {
        if self.next.is_some_and(|at| ts >= at) {
            self.next = atomic(c, |c| check_pending(c, ts))?;
        }
        Ok(())
    }
}
