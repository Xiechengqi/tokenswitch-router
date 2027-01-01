//! A seller's public rental history over the last 90 days: how many rentals
//! they had and how many they took back early. Only numbers leave this file.
//! The catalog and the seller read the same record.
use super::*;

const WINDOW_SECS: i64 = 90 * 86_400;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RentalRecord {
    /// Any rental to someone else, at any time. Tells "never rented" from "not lately".
    ever_rented: bool,
    /// Rentals with service in the window, running ones included.
    pub(crate) rentals: i64,
    active: i64,
    /// Rentals the seller took back before the tenant's own time was up.
    pub(crate) reclaimed: i64,
    /// Those the seller explained as a tenant violation. They still count above.
    violation_claimed: i64,
    /// Whole days. Empty for a single ended rental, which would describe one buyer.
    longest_days: Option<i64>,
    median_days: Option<i64>,
    median_reclaim_hours: Option<i64>,
    pub(crate) frequent_reclaims: bool,
}

// Apart from idle releases, a reclaim counts by what it did. It has to have run
// (a tenant leaving during the notice closes the rental as the reclaim), and it
// has to have been set for a time before the rental would have ended anyway: the
// paid month, the trial time left, or a fixed free term. An open-ended free
// rental has no end of its own. The set time decides, not the exit, so a tenant
// who leaves early under a month-end reclaim does not count against the seller.
// `schedule_tx` caps a notice at that end, hence the full day for a trial.
//
// Needs `r`, `q`, the termination `t` and the [`LEASE_TERM_JOINS`]; `?2` is the
// full notice. The compensation for an early reclaim uses the same test.
const RECLAIMED_EARLY: &str = "
    coalesce(r.reclaim_effective_at IS NOT NULL AND r.reclaim_cancelled_at IS NULL
        AND r.reclaim_reason IS NOT 'idle'
        AND coalesce(t.reason='provider_reclaim', r.reclaim_effective_at<=r.cutoff_at)
        AND CASE WHEN c.paid_started_at IS NOT NULL THEN r.reclaim_effective_at<unixepoch(p.period_end)
                 WHEN c.id IS NOT NULL THEN c.trial_seconds_remaining>0
                      AND (r.reclaim_mode='immediate' OR r.reclaim_effective_at-r.reclaim_requested_at>=?2)
                 WHEN q.free_days IS NOT NULL THEN r.reclaim_effective_at<r.grant_until
                 ELSE 1 END, 0)";
const HISTORY_JOINS: &str = "
JOIN online_client_quotes q ON q.id=r.quote_id
LEFT JOIN client_market_terminations t ON t.installation_id=r.id";

fn history_sql() -> String {
    format!(
        "
WITH requested(seller) AS (SELECT DISTINCT value FROM json_each(?1))
SELECT r.seller_id, r.activated_at, coalesce(r.cutoff_at,r.released_at), r.reclaim_reason IS 'tenant_violation',{RECLAIMED_EARLY}
FROM requested s CROSS JOIN online_client_leases r ON r.seller_id=s.seller{HISTORY_JOINS}{LEASE_TERM_JOINS}
WHERE r.activated_at IS NOT NULL AND r.buyer_id!=r.seller_id"
    )
}

/// Whether the seller took this ended rental back before its own end.
pub(crate) fn reclaimed_early_tx(c: &Connection, lease: &str) -> Result<bool, AppError> {
    c.query_row(
        &format!(
            "SELECT {RECLAIMED_EARLY} FROM online_client_leases r{HISTORY_JOINS}{LEASE_TERM_JOINS} WHERE r.id=?1"
        ),
        params![lease, seller::RECLAIM_NOTICE_SECS],
        |r| r.get(0),
    )
    .optional()
    .market()
    .map(Option::unwrap_or_default)
}

#[derive(Default)]
struct Tally {
    record: RentalRecord,
    /// Seconds of service of every ended rental, and of the reclaimed ones.
    ended: Vec<i64>,
    reclaimed: Vec<i64>,
}

fn median(values: &mut [i64]) -> i64 {
    values.sort_unstable();
    let last = values.len() - 1;
    (values[last / 2] + values[last - last / 2]) / 2
}

impl Tally {
    fn finish(mut self) -> RentalRecord {
        let ended = self.ended.len() as i64;
        let reclaimed = self.reclaimed.len() as i64;
        let mut record = self.record;
        record.rentals = record.active + ended;
        record.reclaimed = reclaimed;
        if ended > 1 {
            record.longest_days = self.ended.iter().max().map(|secs| secs / 86_400);
        }
        if ended > 2 {
            record.median_days = Some(median(&mut self.ended) / 86_400);
        }
        if reclaimed > 1 {
            record.median_reclaim_hours = Some(median(&mut self.reclaimed) / 3_600);
        }
        record.frequent_reclaims = reclaimed >= 2 && reclaimed * 3 >= ended;
        record
    }
}

#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One read for every seller on the page. The record is extra information: if it
/// cannot be read the page still works, without it.
pub(crate) fn of<'a>(
    c: &Connection,
    sellers: impl IntoIterator<Item = &'a str>,
    now: i64,
) -> HashMap<String, RentalRecord> {
    let sellers: std::collections::BTreeSet<_> = sellers.into_iter().collect();
    if sellers.is_empty() {
        return HashMap::new();
    }
    read(c, &sellers, now).unwrap_or_else(|error| {
        tracing::warn!(%error, "Client seller rental records unavailable");
        HashMap::new()
    })
}

fn read(
    c: &Connection,
    sellers: &std::collections::BTreeSet<&str>,
    now: i64,
) -> Result<HashMap<String, RentalRecord>, AppError> {
    #[cfg(test)]
    READS.set(READS.get() + 1);
    let mut tallies: HashMap<String, Tally> = sellers
        .iter()
        .map(|seller| (seller.to_string(), Tally::default()))
        .collect();
    let mut stmt = c.prepare(&history_sql()).market()?;
    let rows = stmt
        .query_map(
            params![json!(sellers).to_string(), seller::RECLAIM_NOTICE_SECS],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            },
        )
        .market()?
        .collect::<crate::db::Result<Vec<_>>>()
        .market()?;
    for (seller, started, ended, violation, reclaimed) in rows {
        let tally = tallies.entry(seller).or_default();
        tally.record.ever_rented = true;
        let Some(ended) = ended else {
            tally.record.active += 1;
            continue;
        };
        if ended < now - WINDOW_SECS {
            continue;
        }
        let used = (ended - started).max(0);
        tally.ended.push(used);
        if reclaimed {
            tally.reclaimed.push(used);
            tally.record.violation_claimed += i64::from(violation);
        }
    }
    Ok(tallies
        .into_iter()
        .map(|(seller, tally)| (seller, tally.finish()))
        .collect())
}

#[cfg(test)]
mod tests;
