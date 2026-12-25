//! Who was on the accounts that got into trouble. One lost account says little
//! about any of its buyers. A buyer behind several, out of a small circle, is
//! unlikely to be there by chance. This ranks evidence and decides nothing.
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};

use super::market_accounts::{AccountEvent, EVENT_RETENTION_MS};
use super::store::MetricsStore;
use crate::error::AppError;

const DAY_MS: i64 = 86_400_000;
/// Events and accounts compared with each other.
pub const WINDOW_MS: i64 = 30 * DAY_MS;
/// Use of an account this long before its trouble may have caused it.
const BEFORE_MS: i64 = 7 * DAY_MS;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS token_account_use (
        day INTEGER NOT NULL, buyer TEXT NOT NULL, pool TEXT NOT NULL, supplier TEXT,
        attempts INTEGER NOT NULL, first_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL,
        PRIMARY KEY(day,buyer,pool)
    );
    CREATE INDEX IF NOT EXISTS idx_token_account_use ON token_account_use(pool,day);
";

pub(super) fn count(
    c: &Connection,
    at_ms: i64,
    buyer: &str,
    pool: &str,
    supplier: Option<&str>,
) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO token_account_use VALUES(?1/86400000,?2,?3,?4,1,?1,?1) ON CONFLICT(day,buyer,pool) DO UPDATE SET
           attempts=attempts+1,first_ms=min(first_ms,?1),last_ms=max(last_ms,?1),supplier=coalesce(?4,supplier)",
    )?
    .execute(params![at_ms, buyer, pool, supplier])
    .map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    /// Was there, as others were.
    Low,
    Medium,
    /// Gets no further accounts until the evidence is gone.
    High,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suspect {
    pub id: String,
    pub level: Level,
    /// Accounts used in the window, and those lost within a week of that use.
    pub used: usize,
    pub lost: usize,
    /// All accounts of the same suppliers, and those lost.
    pub all_used: usize,
    pub all_lost: usize,
    /// How likely a buyer picked at random would meet as many lost accounts.
    pub chance: f64,
    pub attempts: i64,
    pub accounts: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBuyer {
    pub id: String,
    pub attempts: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub suspects: Vec<Suspect>,
    /// By event: who used the account in the week before, the heaviest first.
    pub buyers: HashMap<i64, Vec<EventBuyer>>,
}

/// The chance to draw at least `hit` of the `lost` among `all` in `used` draws.
fn chance(all: usize, lost: usize, used: usize, hit: usize) -> f64 {
    let ln: Vec<f64> = std::iter::once(0.0)
        .chain((1..=all).scan(0.0, |sum, n| {
            *sum += (n as f64).ln();
            Some(*sum)
        }))
        .collect();
    let choose = |n: usize, k: usize| ln[n] - ln[k] - ln[n - k];
    let most = lost.min(used);
    (hit..=most)
        .filter(|k| used - k <= all - lost)
        .map(|k| (choose(lost, k) + choose(all - lost, used - k) - choose(all, used)).exp())
        .sum::<f64>()
        .min(1.0)
}

fn level(lost: usize, chance: f64) -> Level {
    match lost {
        // A single event never singles anyone out.
        0 | 1 => Level::Low,
        _ if chance < 0.005 => Level::High,
        _ if chance < 0.05 => Level::Medium,
        _ => Level::Low,
    }
}

fn evidence(c: &Connection, events: &[AccountEvent], now: i64) -> rusqlite::Result<Evidence> {
    struct Used {
        pools: HashSet<String>,
        suppliers: BTreeSet<String>,
        attempts: i64,
        lost: BTreeSet<String>,
    }
    let mut buyers = HashMap::<String, Used>::new();
    let mut suppliers = HashMap::<String, HashSet<String>>::new();
    let mut stmt = c.prepare(
        "SELECT buyer,pool,coalesce(max(supplier),''),sum(attempts) FROM token_account_use
         WHERE day>=?1/86400000 GROUP BY buyer,pool",
    )?;
    let mut rows = stmt.query(params![now - WINDOW_MS])?;
    while let Some(r) = rows.next()? {
        let (pool, supplier): (String, String) = (r.get(1)?, r.get(2)?);
        let u = buyers.entry(r.get(0)?).or_insert_with(|| Used {
            pools: HashSet::new(),
            suppliers: BTreeSet::new(),
            attempts: 0,
            lost: BTreeSet::new(),
        });
        u.pools.insert(pool.clone());
        u.suppliers.insert(supplier.clone());
        u.attempts += r.get::<_, i64>(3)?;
        suppliers.entry(supplier).or_default().insert(pool);
    }
    let mut out = Evidence::default();
    let mut lost = HashSet::<&str>::new();
    let mut before = c.prepare(
        "SELECT buyer,sum(attempts) FROM token_account_use
         WHERE pool=?1 AND day>=(?2-?3)/86400000 AND first_ms<=?2 GROUP BY buyer ORDER BY sum(attempts) DESC,buyer",
    )?;
    for e in events {
        let list = before
            .query_map(params![e.pool, e.first_ms, BEFORE_MS], |r| {
                Ok(EventBuyer {
                    id: r.get(0)?,
                    attempts: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // A plain 403 has too many harmless causes to count against anyone.
        if e.dismissed_ms.is_none()
            && e.kind != "denied"
            && e.first_ms >= now - WINDOW_MS
            && !list.is_empty()
        {
            lost.insert(&e.pool);
            for b in &list {
                if let Some(u) = buyers.get_mut(&b.id) {
                    u.lost.insert(e.pool.clone());
                }
            }
        }
        out.buyers.insert(e.id, list);
    }
    for (id, u) in buyers {
        if u.lost.is_empty() {
            continue;
        }
        let all: HashSet<&String> = u
            .suppliers
            .iter()
            .filter_map(|s| suppliers.get(s))
            .flatten()
            .collect();
        let all_lost = all
            .iter()
            .filter(|pool| lost.contains(pool.as_str()))
            .count();
        let hit = u.lost.iter().filter(|p| u.pools.contains(*p)).count();
        let p = chance(all.len(), all_lost, u.pools.len(), hit);
        out.suspects.push(Suspect {
            id,
            level: level(hit, p),
            used: u.pools.len(),
            lost: hit,
            all_used: all.len(),
            all_lost,
            chance: p,
            attempts: u.attempts,
            accounts: u.lost.into_iter().collect(),
        });
    }
    out.suspects.sort_by(|a, b| {
        b.level
            .cmp(&a.level)
            .then(a.chance.total_cmp(&b.chance))
            .then(b.lost.cmp(&a.lost))
            .then(b.attempts.cmp(&a.attempts))
            .then(a.id.cmp(&b.id))
    });
    Ok(out)
}

impl MetricsStore {
    /// Weigh the events of the last month against who used which account.
    pub async fn account_evidence(
        &self,
        events: Vec<AccountEvent>,
        now_ms: i64,
    ) -> Result<Evidence, AppError> {
        self.routes(move |c| evidence(c, &events, now_ms)).await
    }

    pub(super) async fn prune_account_use(&self, now_ms: i64) -> Result<(), AppError> {
        self.routes(move |c| {
            c.execute(
                "DELETE FROM token_account_use WHERE day<?1/86400000",
                params![now_ms - EVENT_RETENTION_MS],
            )
            .map(|_| ())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 20_000 * DAY_MS;

    fn event(id: i64, pool: &str, kind: &str) -> AccountEvent {
        AccountEvent {
            id,
            pool: pool.into(),
            kind: kind.into(),
            source: "order".into(),
            first_ms: T,
            last_ms: T,
            signals: 1,
            share: pool.into(),
            supplier: None,
            order_id: None,
            http: None,
            code: None,
            note: None,
            dismissed_ms: None,
        }
    }

    #[test]
    fn the_odds_match_a_draw_without_replacement() {
        assert!((chance(50, 2, 3, 2) - 48.0 / 19_600.0).abs() < 1e-9);
        assert!((chance(10, 2, 10, 2) - 1.0).abs() < 1e-9);
        assert!((chance(5, 1, 2, 1) - 0.4).abs() < 1e-9);
        assert_eq!(chance(3, 0, 2, 0).round(), 1.0);
    }

    #[test]
    fn only_a_buyer_behind_several_lost_accounts_stands_out() {
        crate::db::initialize_sqlite_runtime().unwrap();
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        let used = |buyer: &str, pool: String, at: i64| {
            count(&c, at, buyer, &pool, Some("codex")).unwrap();
        };
        // Sixty accounts, three to a buyer.
        for i in 0..60 {
            used(&format!("u{}", i / 3), format!("p{i}"), T - DAY_MS);
        }
        // One of them also reached three that others use, and lost all.
        for i in [10, 20, 30] {
            used("bad", format!("p{i}"), T - 2 * DAY_MS);
        }
        // Came after the fact, and long before it.
        used("late", "p10".into(), T + 1);
        used("early", "p10".into(), T - 20 * DAY_MS);
        let mut events = vec![
            event(1, "p10", "banned"),
            event(2, "p20", "login_lost"),
            event(3, "p30", "banned"),
            event(4, "p31", "denied"),
        ];
        let v = evidence(&c, &events, T + 2).unwrap();
        let top = &v.suspects[0];
        assert_eq!((top.id.as_str(), top.level), ("bad", Level::High));
        assert_eq!(
            (top.used, top.lost, top.all_used, top.all_lost),
            (3, 3, 60, 3)
        );
        assert!(
            v.suspects[1..]
                .iter()
                .all(|s| s.level == Level::Low && s.lost == 1)
        );
        assert_eq!(v.suspects.len(), 4);
        let names = |id| {
            v.buyers[&id]
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(1), ["bad", "u3"]);
        assert_eq!(names(4), ["u10"]);

        // False alarms take the suspicion back.
        events[0].dismissed_ms = Some(T);
        events[1].dismissed_ms = Some(T);
        let v = evidence(&c, &events, T + 2).unwrap();
        assert!(v.suspects.iter().all(|s| s.level == Level::Low));
    }
}
