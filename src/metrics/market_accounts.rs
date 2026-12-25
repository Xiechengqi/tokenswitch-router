//! Whose traffic went through which upstream account, how well conversations
//! stay on one Share, and when an account was refused. An account is named by
//! its pool: several Shares may sell the same one. Nothing here changes routing.
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use super::market_routes::RETENTION_MS;
use super::store::MetricsStore;
use crate::error::AppError;

/// Long enough to compare one wave of bans with the next.
pub const EVENT_RETENTION_MS: i64 = 180 * 86_400_000;
/// The same trouble within a day of its last sign is still the same event.
const SAME_EVENT_MS: i64 = 86_400_000;
const QUEUE_LIMIT: usize = 1024;
/// Rows sent for one view. The counts beside them cover everything.
const MOST_ROWS: usize = 100;
const MOST_STEPS: usize = 8;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS token_account_events (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        pool TEXT NOT NULL, kind TEXT NOT NULL, source TEXT NOT NULL,
        first_ms INTEGER NOT NULL, last_ms INTEGER NOT NULL, signals INTEGER NOT NULL DEFAULT 1,
        share TEXT NOT NULL, supplier TEXT, order_id TEXT, http INTEGER, code TEXT, note TEXT,
        dismissed_ms INTEGER
    );
    CREATE INDEX IF NOT EXISTS idx_token_account_events ON token_account_events(pool,kind,last_ms);
";

/// One sign that the upstream turned against an account.
#[derive(Debug, Clone, Default)]
pub struct Signal {
    pub at_ms: i64,
    pub pool: String,
    pub share: String,
    pub supplier: Option<String>,
    /// `banned`, `login_lost` or `denied`.
    pub kind: &'static str,
    /// `order` for a refused sale, `health` for what the Client reports,
    /// `manual` for the Router owner.
    pub source: &'static str,
    pub order_id: Option<String>,
    pub http: Option<i64>,
    pub code: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountEvent {
    pub id: i64,
    pub pool: String,
    pub kind: String,
    pub source: String,
    pub first_ms: i64,
    pub last_ms: i64,
    pub signals: i64,
    pub share: String,
    pub supplier: Option<String>,
    pub order_id: Option<String>,
    pub http: Option<i64>,
    pub code: Option<String>,
    pub note: Option<String>,
    pub dismissed_ms: Option<i64>,
}

#[derive(Debug, Default)]
pub struct SignalLog(Mutex<Vec<Signal>>);

impl SignalLog {
    pub(super) fn push(&self, signal: Signal) {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() < QUEUE_LIMIT {
            queue.push(signal);
        }
    }
    pub(super) fn take(&self) -> Vec<Signal> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// One move of a conversation to another Share.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Move {
    pub at_ms: i64,
    pub from: String,
    pub to: String,
    pub why: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub buyer: String,
    pub requests: i64,
    pub shares: i64,
    pub accounts: i64,
    pub keys: i64,
    pub models: Vec<String>,
    pub first_ms: i64,
    pub last_ms: i64,
    pub moved: usize,
    /// The latest moves, oldest first.
    pub moves: Vec<Move>,
}

/// One buyer on one account of a Share.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pair {
    pub buyer: String,
    pub pool: String,
    pub share: String,
    pub supplier: Option<String>,
    pub attempts: i64,
    pub first_ms: i64,
    pub last_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuyerTotals {
    pub requests: i64,
    pub sessions: i64,
    pub keys: i64,
    /// Most accounts of one supplier touched in one day, by UTC.
    pub peak_day: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Affinity {
    pub requests: i64,
    /// Requests that said which conversation they belong to.
    pub tagged: i64,
    pub sessions: i64,
    /// Conversations with a second request, the only ones that can move.
    pub continued: i64,
    /// Those that stayed on one Share throughout.
    pub settled: i64,
    pub moves: BTreeMap<&'static str, i64>,
    pub conversations: Vec<Conversation>,
    #[serde(skip)]
    pub pairs: Vec<Pair>,
    #[serde(skip)]
    pub buyers: HashMap<String, BuyerTotals>,
}

/// Why a conversation is no longer on its last Share, going by what that Share
/// was doing at the moment another one was chosen.
fn why(candidates: &Value, last: &str, position: i64, model: bool, key: bool) -> &'static str {
    if position > 1 {
        return "failover";
    }
    let list = candidates.as_array();
    let find = |f: &dyn Fn(&&Value) -> bool| list.and_then(|v| v.iter().find(|x| f(x)));
    // Back from a Share that stood in while its own was full.
    if find(&|x| x["state"] == "chosen").is_some_and(|x| x["sticky"] == true) {
        return "returned";
    }
    let Some(old) = find(&|x| x["share"] == last) else {
        return "unsupported";
    };
    match old["state"].as_str().unwrap_or_default() {
        "ready" => {
            let chosen = find(&|x| x["state"] == "chosen");
            if chosen.and_then(|x| x["ppm"].as_i64()) < old["ppm"].as_i64() {
                "cheaper"
            } else if model {
                "model"
            } else if key {
                "key"
            } else {
                "unpinned"
            }
        }
        "busy" => "busy",
        "cooldown" => "cooldown",
        "price" => "price",
        _ => "unavailable",
    }
}

fn affinity(c: &Connection, from: i64) -> rusqlite::Result<Affinity> {
    let (requests, tagged) = c.query_row(
        "SELECT count(*),count(session) FROM token_route_decisions
         WHERE at_ms>=?1 AND order_id IS NOT NULL AND position=1",
        params![from],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut out = Affinity {
        requests,
        tagged,
        ..Default::default()
    };
    let mut moves = HashMap::<String, Vec<Move>>::new();
    let mut stmt = c.prepare(
        "WITH hops AS (SELECT seq,session,share,model,key_id,lag(share) OVER w AS last_share,
             lag(model) OVER w AS last_model,lag(key_id) OVER w AS last_key
           FROM token_route_decisions WHERE at_ms>=?1 AND session IS NOT NULL AND share IS NOT NULL
           WINDOW w AS (PARTITION BY session ORDER BY at_ms,seq))
         SELECT h.session,d.at_ms,h.last_share,h.share,d.position,h.model<>h.last_model,h.key_id<>h.last_key,d.candidates
         FROM hops h JOIN token_route_decisions d ON d.seq=h.seq
         WHERE h.share<>h.last_share ORDER BY d.at_ms,d.seq",
    )?;
    let mut rows = stmt.query(params![from])?;
    while let Some(r) = rows.next()? {
        let candidates = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default();
        let last: String = r.get(2)?;
        let why = why(&candidates, &last, r.get(4)?, r.get(5)?, r.get(6)?);
        *out.moves.entry(why).or_default() += 1;
        moves.entry(r.get(0)?).or_default().push(Move {
            at_ms: r.get(1)?,
            from: last,
            to: r.get(3)?,
            why,
        });
    }
    let all = c
        .prepare(
            "SELECT session,buyer,sum(position=1),count(DISTINCT share),count(DISTINCT pool),count(DISTINCT key_id),
               json_group_array(DISTINCT model),min(at_ms),max(at_ms)
             FROM token_route_decisions WHERE at_ms>=?1 AND session IS NOT NULL AND share IS NOT NULL GROUP BY session",
        )?
        .query_map(params![from], |r| {
            Ok(Conversation {
                id: r.get(0)?,
                buyer: r.get(1)?,
                requests: r.get(2)?,
                shares: r.get(3)?,
                accounts: r.get(4)?,
                keys: r.get(5)?,
                models: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                first_ms: r.get(7)?,
                last_ms: r.get(8)?,
                moved: 0,
                moves: vec![],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    out.sessions = all.len() as i64;
    for mut x in all {
        let own = moves.remove(&x.id).unwrap_or_default();
        out.continued += i64::from(x.requests > 1);
        out.settled += i64::from(x.requests > 1 && x.shares == 1);
        x.moved = own.len();
        x.moves = own[own.len().saturating_sub(MOST_STEPS)..].to_vec();
        out.conversations.push(x);
    }
    // Restless ones first, then the most recent.
    out.conversations
        .sort_by_key(|x| std::cmp::Reverse((x.moved, x.last_ms)));
    out.conversations.truncate(MOST_ROWS);

    out.pairs = c
        .prepare(
            "SELECT buyer,pool,share,max(supplier),count(*),min(at_ms),max(at_ms) FROM token_route_decisions
             WHERE at_ms>=?1 AND pool IS NOT NULL AND share IS NOT NULL GROUP BY buyer,pool,share ORDER BY count(*) DESC",
        )?
        .query_map(params![from], |r| {
            Ok(Pair {
                buyer: r.get(0)?,
                pool: r.get(1)?,
                share: r.get(2)?,
                supplier: r.get(3)?,
                attempts: r.get(4)?,
                first_ms: r.get(5)?,
                last_ms: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    out.buyers = c
        .prepare(
            "SELECT t.buyer,t.requests,t.sessions,t.keys,coalesce(p.most,0) FROM
               (SELECT buyer,sum(order_id IS NOT NULL AND position=1) AS requests,count(DISTINCT session) AS sessions,
                  count(DISTINCT key_id) AS keys FROM token_route_decisions WHERE at_ms>=?1 GROUP BY buyer) t
             LEFT JOIN (SELECT buyer,max(n) AS most FROM
                 (SELECT buyer,count(DISTINCT pool) AS n FROM token_route_decisions
                  WHERE at_ms>=?1 AND pool IS NOT NULL GROUP BY buyer,supplier,at_ms/86400000) GROUP BY buyer) p ON p.buyer=t.buyer",
        )?
        .query_map(params![from], |r| {
            Ok((
                r.get(0)?,
                BuyerTotals {
                    requests: r.get(1)?,
                    sessions: r.get(2)?,
                    keys: r.get(3)?,
                    peak_day: r.get(4)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

const EVENT: &str = "seq,pool,kind,source,first_ms,last_ms,signals,share,supplier,order_id,http,code,note,dismissed_ms";
fn event(r: &Row<'_>) -> rusqlite::Result<AccountEvent> {
    Ok(AccountEvent {
        id: r.get(0)?,
        pool: r.get(1)?,
        kind: r.get(2)?,
        source: r.get(3)?,
        first_ms: r.get(4)?,
        last_ms: r.get(5)?,
        signals: r.get(6)?,
        share: r.get(7)?,
        supplier: r.get(8)?,
        order_id: r.get(9)?,
        http: r.get(10)?,
        code: r.get(11)?,
        note: r.get(12)?,
        dismissed_ms: r.get(13)?,
    })
}

fn note(conn: &mut Connection, signals: &[Signal]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for s in signals {
        let last: Option<(i64, i64, bool)> = tx
            .query_row(
                "SELECT seq,last_ms,dismissed_ms IS NOT NULL FROM token_account_events
                 WHERE pool=?1 AND kind=?2 ORDER BY last_ms DESC LIMIT 1",
                params![s.pool, s.kind],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let manual = s.source == "manual";
        match last {
            // The Client repeats its last failure until the next request.
            Some((_, at, _)) if s.at_ms <= at && !manual => {}
            Some((seq, at, dismissed))
                if s.at_ms - at < SAME_EVENT_MS && !(manual && dismissed) =>
            {
                tx.execute(
                    "UPDATE token_account_events SET last_ms=max(last_ms,?2),signals=signals+1,order_id=coalesce(order_id,?3),
                       http=coalesce(?4,http),code=coalesce(?5,code),note=coalesce(?6,note),supplier=coalesce(supplier,?7) WHERE seq=?1",
                    params![seq, s.at_ms, s.order_id, s.http, s.code, s.note, s.supplier],
                )?;
            }
            _ => {
                tx.execute(
                    "INSERT INTO token_account_events(pool,kind,source,first_ms,last_ms,share,supplier,order_id,http,code,note)
                     VALUES(?1,?2,?3,?4,?4,?5,?6,?7,?8,?9,?10)",
                    params![s.pool, s.kind, s.source, s.at_ms, s.share, s.supplier, s.order_id, s.http, s.code, s.note],
                )?;
            }
        }
    }
    tx.commit()
}

impl MetricsStore {
    pub async fn note_accounts(&self, signals: Vec<Signal>) -> Result<(), AppError> {
        self.routes(move |c| note(c, &signals)).await
    }

    /// Set aside a false alarm, or take that back. `false` when there is none.
    pub async fn dismiss_account_event(
        &self,
        id: i64,
        at_ms: Option<i64>,
    ) -> Result<bool, AppError> {
        self.routes(move |c| {
            c.execute(
                "UPDATE token_account_events SET dismissed_ms=?2 WHERE seq=?1",
                params![id, at_ms],
            )
            .map(|n| n == 1)
        })
        .await
    }

    pub async fn account_events(&self, from: i64) -> Result<Vec<AccountEvent>, AppError> {
        self.routes(move |c| {
            c.prepare(&format!(
                "SELECT {EVENT} FROM token_account_events WHERE last_ms>=?1 ORDER BY last_ms DESC,seq DESC LIMIT 200"
            ))?
            .query_map(params![from], event)?
            .collect()
        })
        .await
    }

    /// Conversations, buyers and accounts since a time, at most a week back.
    pub async fn affinity(&self, from: i64) -> Result<Affinity, AppError> {
        self.routes(move |c| affinity(c, from)).await
    }

    pub(super) async fn prune_accounts(&self, now_ms: i64) -> Result<(), AppError> {
        debug_assert!(EVENT_RETENTION_MS > RETENTION_MS);
        self.routes(move |c| {
            c.execute(
                "DELETE FROM token_account_events WHERE last_ms<?1",
                params![now_ms - EVENT_RETENTION_MS],
            )
            .map(|_| ())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::super::market_routes::RouteDecision;
    use super::*;
    use serde_json::json;

    const T: i64 = 1_800_000_000_000;

    fn store() -> (std::path::PathBuf, MetricsStore) {
        let dir = std::env::temp_dir().join(format!("accounts-{}", uuid::Uuid::new_v4()));
        let store = MetricsStore::new(dir.join("m.db"), 30);
        (dir, store)
    }

    /// `others` are the Shares passed over: name, state and price.
    fn hop(at: i64, session: &str, share: &str, others: &[(&str, &str, i64)]) -> RouteDecision {
        let mut list = vec![
            json!({"share":share,"pool":format!("pool-{share}"),"supplier":"codex","state":"chosen","ppm":100}),
        ];
        list.extend(
            others
                .iter()
                .map(|(share, state, ppm)| json!({"share":share,"state":state,"ppm":ppm})),
        );
        RouteDecision {
            at_ms: T + at,
            order_id: Some(format!("{session}-{at}")),
            attempt_id: Some(format!("{session}-{at}-1")),
            position: 1,
            buyer: "u".into(),
            key_id: "k".into(),
            model: "m".into(),
            api: "responses".into(),
            class: "stream".into(),
            reason: None,
            requests: 1,
            candidates: json!(list),
            session: (!session.is_empty()).then(|| session.into()),
        }
    }

    #[tokio::test]
    async fn a_conversation_says_why_it_moved() {
        let (dir, store) = store();
        let mut other_model = hop(5, "s", "a", &[("b", "ready", 100)]);
        other_model.model = "n".into();
        let mut switched = hop(6, "s", "b", &[]);
        switched.position = 2;
        store
            .insert_routes(vec![
                hop(0, "s", "a", &[]),
                hop(1, "s", "a", &[("b", "ready", 200)]),
                hop(2, "s", "b", &[("a", "busy", 100)]),
                hop(3, "s", "a", &[("b", "ready", 200)]),
                hop(4, "s", "b", &[("a", "ready", 100)]),
                other_model,
                switched,
                hop(7, "s", "c", &[]),
                hop(0, "t", "a", &[]),
                hop(9, "t", "a", &[]),
                hop(0, "once", "a", &[]),
                hop(0, "", "a", &[]),
            ])
            .await
            .unwrap();
        let v = store.affinity(T).await.unwrap();
        assert_eq!((v.requests, v.tagged), (11, 10));
        assert_eq!((v.sessions, v.continued, v.settled), (3, 2, 1));
        let s = &v.conversations[0];
        assert_eq!(
            (s.id.as_str(), s.requests, s.shares, s.moved),
            ("s", 7, 3, 6)
        );
        assert_eq!(
            s.moves.iter().map(|m| m.why).collect::<Vec<_>>(),
            [
                "busy",
                "cheaper",
                "unpinned",
                "model",
                "failover",
                "unsupported"
            ]
        );
        assert_eq!(s.moves[0].from, "a");
        let back = json!([{"share":"a","state":"chosen","sticky":true,"ppm":1},{"share":"b","state":"ready","ppm":2}]);
        assert_eq!(why(&back, "b", 1, false, false), "returned");
        assert_eq!(v.moves.values().sum::<i64>(), 6);
        assert_eq!(v.pairs[0].pool, "pool-a");
        assert_eq!(v.pairs.len(), 3);
        let u = &v.buyers["u"];
        assert_eq!((u.sessions, u.peak_day), (3, 3));
        assert_eq!(store.session_orders("t".into()).await.unwrap().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn repeated_trouble_is_one_event_until_a_quiet_day() {
        let (dir, store) = store();
        let sign = |at, kind, source| Signal {
            at_ms: T + at,
            pool: "p".into(),
            share: "a".into(),
            kind,
            source,
            ..Default::default()
        };
        store
            .note_accounts(vec![
                sign(0, "login_lost", "health"),
                sign(0, "login_lost", "health"),
                sign(5, "login_lost", "order"),
                sign(6, "banned", "order"),
                sign(5 + SAME_EVENT_MS, "login_lost", "order"),
            ])
            .await
            .unwrap();
        let events = || async { store.account_events(0).await.unwrap() };
        let seen: Vec<_> = events()
            .await
            .iter()
            .map(|e| (e.kind.clone(), e.source.clone(), e.signals))
            .collect();
        assert_eq!(
            seen,
            [
                ("login_lost", "order", 1),
                ("banned", "order", 1),
                ("login_lost", "health", 2)
            ]
            .map(|(a, b, n)| (a.to_string(), b.to_string(), n))
        );
        // A false alarm stays set aside while it repeats. The owner's own mark
        // opens a new one.
        let banned = events().await[1].id;
        assert!(
            store
                .dismiss_account_event(banned, Some(T + 7))
                .await
                .unwrap()
        );
        assert!(!store.dismiss_account_event(999, Some(T)).await.unwrap());
        store
            .note_accounts(vec![sign(8, "banned", "order")])
            .await
            .unwrap();
        assert_eq!(events().await.len(), 3);
        store
            .note_accounts(vec![sign(9, "banned", "manual")])
            .await
            .unwrap();
        assert_eq!(events().await.len(), 4);
        store
            .prune_accounts(T + 10 + EVENT_RETENTION_MS)
            .await
            .unwrap();
        assert_eq!(events().await.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_older_database_gains_the_new_columns() {
        crate::db::initialize_sqlite_runtime().unwrap();
        let c = Connection::open_in_memory().unwrap();
        let old = super::super::market_routes::SCHEMA.replace(
            ",\n        session TEXT, share TEXT, pool TEXT, supplier TEXT",
            "",
        );
        c.execute_batch(&old).unwrap();
        assert!(affinity(&c, 0).is_err());
        super::super::market_routes::upgrade(&c).unwrap();
        super::super::market_routes::upgrade(&c).unwrap();
        assert_eq!(affinity(&c, 0).unwrap().requests, 0);
    }
}
