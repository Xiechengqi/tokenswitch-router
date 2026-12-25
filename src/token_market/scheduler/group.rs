//! Which upstream accounts one buyer may reach. A small fixed group keeps a
//! buyer whose traffic gets accounts banned from touching all of them, and
//! leaves a short list of suspects behind every ban. Counted per supplier.
use super::*;
use std::collections::{HashMap, HashSet};

/// An account counts against the buyer for this long after its last request.
const TTL_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::token_market) struct Limits {
    /// Accounts a buyer is normally spread over. 0 turns the grouping off.
    pub group: usize,
    /// Accounts a buyer may touch within a day, borrowed ones included.
    pub daily: usize,
}

impl Limits {
    pub fn read() -> Self {
        let value = |name: &str, default: usize| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(default)
        };
        let group = value("TOKENSWITCH_TOKEN_MARKET_BUYER_ACCOUNTS", 3);
        Self {
            group,
            daily: value("TOKENSWITCH_TOKEN_MARKET_BUYER_ACCOUNTS_DAILY", 5).max(group),
        }
    }
}

/// Offers seen from one buyer. Without a limit every account is a member.
#[derive(Default)]
pub(super) struct Group {
    /// 0 for a member, then the order in which others may be borrowed.
    tiers: HashMap<String, usize>,
    known: HashSet<String>,
    full: HashSet<String>,
}

fn prefix(buyer: &str) -> String {
    format!("reach/{buyer}/")
}

/// The accounts of the last day by supplier. They share the table of sessions,
/// which also forgets on its own.
fn recent(c: &Connection, buyer: &str, now: i64) -> Result<Vec<(String, String)>> {
    let start = prefix(buyer);
    // The keys that start with the prefix, straight from the primary key.
    let end = format!("{}0", &start[..start.len() - 1]);
    Ok(c.prepare(
        "SELECT binding,share_id FROM token_market_sessions WHERE session_key>?1 AND session_key<?2 AND expires_ms>?3",
    )?
    .query_map(params![start, end, now], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect::<crate::db::Result<_>>()?)
}

/// The same accounts for the same buyer, whatever comes and goes around them.
fn affinity(buyer: &str, pool: &str) -> String {
    hash(json!(["group", buyer, pool]).to_string())
}

/// `closed` buyers get no replacement for an account they lost.
pub(super) fn read<'a>(
    c: &Connection,
    buyer: &str,
    offers: impl Iterator<Item = &'a Offer>,
    limits: Limits,
    closed: bool,
    now: i64,
) -> Result<Group> {
    let mut out = Group::default();
    if limits.group == 0 {
        return Ok(out);
    }
    let mut used = HashMap::<String, HashSet<String>>::new();
    for (pool, supplier) in recent(c, buyer, now)? {
        used.entry(supplier).or_default().insert(pool);
    }
    let mut suppliers = HashMap::<&str, HashSet<&str>>::new();
    for o in offers {
        suppliers
            .entry(o.binding.supplier())
            .or_default()
            .insert(&o.pool);
    }
    for (supplier, pools) in suppliers {
        let own = used.remove(supplier).unwrap_or_default();
        if own.len() >= limits.daily || (closed && !own.is_empty()) {
            out.full.insert(supplier.to_owned());
        }
        // Accounts already touched come first, so that a new one on the market
        // does not widen the circle of an active buyer.
        let mut pools: Vec<_> = pools
            .into_iter()
            .map(|pool| (!own.contains(pool), affinity(buyer, pool), pool))
            .collect();
        pools.sort();
        for (i, (.., pool)) in pools.into_iter().enumerate() {
            out.tiers
                .insert(pool.to_owned(), (i + 1).saturating_sub(limits.group));
        }
        out.known.extend(own);
    }
    Ok(out)
}

impl Group {
    pub fn tier(&self, pool: &str) -> usize {
        self.tiers.get(pool).copied().unwrap_or(0)
    }
    /// Whether another account would be one too many for today.
    pub fn refuses(&self, o: &Offer) -> bool {
        self.full.contains(o.binding.supplier()) && !self.known.contains(&o.pool)
    }
}

pub(super) fn touch(c: &Connection, buyer: &str, o: &Offer, now: i64) -> Result<()> {
    c.execute(
        "INSERT INTO token_market_sessions(session_key,share_id,binding,expires_ms) VALUES(?1,?2,?3,?4)
         ON CONFLICT(session_key) DO UPDATE SET share_id=?2,expires_ms=?4",
        params![
            format!("{}{}", prefix(buyer), o.pool),
            o.binding.supplier(),
            o.pool,
            now + TTL_MS
        ],
    )?;
    Ok(())
}
