//! The routing table of each model: its Shares in the order that takes new
//! conversations, how each did in the last day, and the order set by hand. The
//! Router owner sees every Share, a seller only their own.
use super::*;
use crate::{
    ServerState, market_finance_auth as auth,
    models::{AuthSession, ShareDescriptor},
};
use axum::{Json, extract::State, http::HeaderMap};
use scheduler::{Candidate, SITE};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use supply::{Product, Snapshot};

const DAY: i64 = 86_400_000;
/// Far more than one model has, and still a small row.
const MOST_SHARES: usize = 500;

struct Row {
    best: Candidate,
    apis: Vec<(Api, Candidate)>,
}

#[derive(Default)]
struct Placed {
    shares: Vec<String>,
    revision: i64,
    updated_ms: Option<i64>,
}

fn placed(c: &Connection, model: &str, owner: &str) -> Result<Placed> {
    let row = c
        .query_row(
            "SELECT shares_json,revision,updated_ms FROM token_market_route_orders WHERE model=?1 AND owner=?2",
            params![model, owner],
            |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    row.map_or_else(
        || Ok(Placed::default()),
        |(shares, revision, updated)| {
            Ok(Placed {
                shares: decode(&shares)?,
                revision,
                updated_ms: Some(updated),
            })
        },
    )
}

/// One row per Share, whatever the number of APIs it serves the model through.
/// The state is the best of them.
fn merge(list: Vec<(Api, Candidate)>) -> Vec<Row> {
    let rank = |x: &Candidate| match x.state {
        "ready" => 0,
        "busy" => 1,
        "cooldown" => 2,
        _ => 3,
    };
    let mut rows = Vec::<Row>::new();
    let mut at = HashMap::new();
    for (api, x) in list {
        match at.get(&x.share) {
            Some(&i) => {
                let row: &mut Row = &mut rows[i];
                if rank(&x) < rank(&row.best) {
                    row.best = x.clone();
                }
                row.apis.push((api, x));
            }
            None => {
                at.insert(x.share.clone(), rows.len());
                rows.push(Row {
                    best: x.clone(),
                    apis: vec![(api, x)],
                });
            }
        }
    }
    rows
}

/// The Shares that cannot be offered now have no rank of their own. Show each
/// one behind its neighbour from the saved order, and the others at the end.
fn arranged(rows: Vec<Row>, saved: &[String]) -> Vec<Row> {
    let (mut out, off): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|r| r.best.state != "excluded");
    let place: HashMap<_, _> = saved.iter().enumerate().map(|(i, s)| (s, i)).collect();
    let (mut listed, rest): (Vec<_>, Vec<_>) = off
        .into_iter()
        .partition(|r| place.contains_key(&r.best.share));
    listed.sort_by_key(|r| place[&r.best.share]);
    for row in listed {
        let mine = place[&row.best.share];
        let before = |r: &Row| place.get(&r.best.share).is_some_and(|p| *p < mine);
        let i = match out.iter().rposition(before) {
            Some(i) => i + 1,
            None => out
                .iter()
                .position(|r| place.contains_key(&r.best.share))
                .unwrap_or(out.len()),
        };
        out.insert(i, row);
    }
    out.extend(rest);
    out
}

/// The time one Share or account could not serve because of a limit or repeated
/// failures. Overlapping ones are one cooldown.
struct Rest<'a> {
    from: i64,
    until: i64,
    why: &'a str,
}
fn count(mut rests: Vec<&Rest>) -> Value {
    rests.sort_by_key(|r| (r.from, r.until));
    let (mut n, mut end, mut last) = (0, i64::MIN, None);
    for r in rests {
        if r.from > end {
            n += 1;
            last = Some(r);
        }
        end = end.max(r.until);
    }
    json!({"count":n,"lastMs":last.map(|r| r.from),"reason":last.map(|r| r.why)})
}

/// When refusals began, when each let the account take work again, and why.
type Refusals = HashMap<(String, String), Vec<(i64, i64, String)>>;

#[derive(Default)]
struct History {
    /// By account and model. An empty model stands for the whole account.
    refusals: Refusals,
    /// Checks of a Share that met an upstream limit.
    checks: HashMap<String, Vec<(i64, i64)>>,
    /// Successes and failures of one Share with one model.
    traffic: HashMap<(String, String), (i64, i64)>,
}

impl History {
    fn read(c: &Connection, ts: i64) -> Result<Self> {
        let from = ts - DAY;
        let mut out = Self::default();
        let mut stmt = c.prepare(
            "SELECT pool,CASE effect WHEN 'account' THEN '' ELSE model END,coalesce(finished_ms,started_ms),retry_at_ms,coalesce(result,'')
             FROM token_market_attempts WHERE started_ms>=?1 AND retry_at_ms IS NOT NULL
               AND effect IN ('account','model','throttled','denied','suspect')",
        )?;
        for row in stmt.query_map(params![from], |r| {
            Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?, r.get(4)?)))
        })? {
            let (key, rest) = row?;
            out.refusals.entry(key).or_default().push(rest);
        }
        // A limited check stands until the next check says otherwise.
        let mut stmt = c.prepare(
            "SELECT share_id,slot_start*1000,checked_at*1000,outcome='failure' AND (coalesce(status_code,0)=429 OR status='quota_blocked')
             FROM share_model_health_slots WHERE slot_start>=?1/1000 AND checked_at IS NOT NULL
               AND share_id IN (SELECT share_id FROM token_market_listings WHERE retired_ms IS NULL)
             ORDER BY share_id,slot_start",
        )?;
        for row in stmt.query_map(params![from], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })? {
            let (share, slot, at, limited) = row?;
            let rests: &mut Vec<(i64, i64)> = out.checks.entry(share).or_default();
            if let Some(open) = rests.last_mut().filter(|r| r.1 > at) {
                open.1 = at;
            }
            if limited {
                rests.push((at, slot + 3_600_000));
            }
        }
        let mut stmt = c.prepare(
            "SELECT share_id,model,coalesce(sum(effect='success'),0),
               coalesce(sum(effect IS NOT NULL AND effect NOT IN ('neutral','success','verifying')),0)
             FROM token_market_attempts WHERE started_ms>=?1 GROUP BY share_id,model",
        )?;
        for row in stmt.query_map(params![from], |r| {
            Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?)))
        })? {
            let (key, seen) = row?;
            out.traffic.insert(key, seen);
        }
        Ok(out)
    }
    fn cooldowns(&self, pool: &str, share: &str, model: &str) -> Value {
        let refused = |model: &str| {
            self.refusals
                .get(&(pool.to_owned(), model.to_owned()))
                .into_iter()
                .flatten()
                .map(|(from, until, why)| Rest {
                    from: *from,
                    until: *until,
                    why,
                })
                .collect::<Vec<_>>()
        };
        let mut rests = refused("");
        rests.extend(refused(model));
        rests.extend(
            self.checks
                .get(share)
                .into_iter()
                .flatten()
                .map(|(from, until)| Rest {
                    from: *from,
                    until: *until,
                    why: "upstream_limited",
                }),
        );
        count(rests.iter().collect())
    }
}

type Items = [(String, ShareDescriptor)];

/// `seller` is the user and email whose Shares are shown, or everyone's.
fn tables(
    c: &Connection,
    state: &ServerState,
    network: &Snapshot,
    items: &Items,
    seller: Option<(&str, &str)>,
    ts: i64,
) -> Result<(Vec<Value>, BTreeSet<String>)> {
    let shares: HashMap<_, _> = items
        .iter()
        .map(|(_, s)| (s.share_id.as_str(), s))
        .collect();
    let history = History::read(c, ts)?;
    let mut trial_shares = HashMap::new();
    let mut totals = HashMap::new();
    for (install, s) in items {
        let source = network.source(c, install, s, &state.store.market_email)?;
        let listing = &source.listing;
        if listing.allow_trial && seller.is_none_or(|(uid, _)| uid == listing.seller) {
            if let std::collections::hash_map::Entry::Vacant(e) =
                totals.entry(listing.seller.clone())
            {
                e.insert(trial::given(c, &listing.seller, ts, None)?.0.to_string());
            }
            trial_shares.insert(&s.share_id, totals[&listing.seller].clone());
        }
    }
    let (mut models, mut unlisted) = (Vec::new(), BTreeSet::new());
    for p in supply::products(c)?.iter().filter(|p| p.enabled) {
        let (mut offers, mut excluded) = (Vec::new(), Vec::new());
        for one in p.variants() {
            let view = supply::evaluate(
                c,
                &state.store,
                network,
                items,
                &one,
                ts,
                supply::View::Dispatch,
            )?;
            offers.extend(view.offers);
            excluded.extend(view.excluded.into_iter().map(|x| (one.api, x)));
        }
        let mut list: Vec<_> = scheduler::survey(c, &offers, &p.model, ts)?
            .into_iter()
            .map(|(i, x)| (offers[i].binding.api, x))
            .collect();
        list.extend(excluded);
        if list.is_empty() {
            unlisted.insert(p.model.clone());
            continue;
        }
        let site = placed(c, &p.model, SITE)?;
        let own = match seller {
            Some((user, _)) => placed(c, &p.model, user)?,
            None => Placed::default(),
        };
        let saved = if site.shares.is_empty() { &own } else { &site };
        let rows = arranged(merge(list), &saved.shares);
        let total = rows.len();
        let next = rows.iter().position(|r| r.best.state == "ready");
        let ready = rows.iter().filter(|r| r.best.state == "ready");
        let lowest = ready
            .clone()
            .filter_map(|r| Some(usage_check::real(r.best.ppm?, r.best.burn_milli)))
            .min();
        let ready = ready.count();
        let rows = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let s = shares.get(row.best.share.as_str())?;
                seller
                    .is_none_or(|(_, email)| s.owner_email.as_deref() == Some(email))
                    .then(|| {
                        let mut v = view(row, i + 1, next == Some(i), s, p, &history);
                        if let Some(given) = trial_shares.get(&s.share_id) {
                            v["trialTodayUnits"] = json!(given);
                        }
                        v
                    })
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            continue;
        }
        let (mine, by_site) = match seller {
            Some(_) => (own, !site.shares.is_empty()),
            None => (site, false),
        };
        models.push(json!({"model":p.model,"shares":rows,"total":total,"ready":ready,"lowestPpm":lowest,
            "manual":!mine.shares.is_empty(),"revision":mine.revision,"updatedMs":mine.updated_ms,"bySite":by_site}));
    }
    Ok((models, unlisted))
}

fn view(
    row: &Row,
    rank: usize,
    next: bool,
    s: &ShareDescriptor,
    p: &Product,
    history: &History,
) -> Value {
    let x = &row.best;
    let provider = row.apis.iter().find_map(|(api, _)| api.provider(s));
    let account = provider.and_then(|v| v.account_label.as_deref().or(v.account_email.as_deref()));
    // Only what differs between the APIs of one Share is worth a line.
    let differ: Vec<_> = row
        .apis
        .iter()
        .filter(|(_, y)| (y.state, &y.reason) != (x.state, &x.reason))
        .map(|(api, y)| json!({"api":api,"state":y.state,"reason":y.reason,"until":y.until}))
        .collect();
    let (succeeded, failed) = history
        .traffic
        .get(&(s.share_id.clone(), p.model.clone()))
        .copied()
        .unwrap_or_default();
    json!({"share":s.share_id,"rank":rank,"next":next,"supplier":x.supplier,"ppm":x.ppm,"burnMilli":x.burn_milli,"state":x.state,"reason":x.reason,
        "detail":x.detail,"until":x.until,"active":x.active,"capacity":x.capacity,
        "apis":row.apis.iter().map(|(api, _)| api).collect::<Vec<_>>(),"differ":differ,
        "account":account,"quota":provider.and_then(|v| v.quota.as_ref()),
        "succeeded":succeeded,"failed":failed,
        "cooldowns":history.cooldowns(&s.capacity_pool_id, &s.share_id, &p.model)})
}

fn share_ids(models: &[Value]) -> BTreeSet<&str> {
    models
        .iter()
        .flat_map(|m| m["shares"].as_array().into_iter().flatten())
        .filter_map(|x| x["share"].as_str())
        .collect()
}

pub(super) async fn all(State(state): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let network = Snapshot::new(&state).await;
    let c = state.store.conn.lock().await;
    let ts = now();
    let items = crate::store::matching_shares(&c, None, Some(&state.store.market_email))?;
    let (models, unlisted) = tables(&c, &state, &network, &items, None, ts)?;
    let names = panel::names(&c, share_ids(&models))?;
    Ok(Json(
        json!({"models":models,"unlisted":unlisted,"names":names,"nowMs":ts}),
    ))
}

pub(super) async fn own(State(state): State<ServerState>, h: HeaderMap) -> Result<Json<Value>> {
    let user = control::reader(&state, &h, false).await?;
    let network = Snapshot::new(&state).await;
    let c = state.store.conn.lock().await;
    let ts = now();
    // Most accounts sell nothing. Spare them the whole market.
    let listed: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_listings WHERE seller=?1 AND retired_ms IS NULL)",
        params![user.user_id],
        |r| r.get(0),
    )?;
    let (models, names) = if listed {
        let items = crate::store::matching_shares(&c, None, Some(&state.store.market_email))?;
        let seller = Some((user.user_id.as_str(), user.email.as_str()));
        let (models, _) = tables(&c, &state, &network, &items, seller, ts)?;
        let names = panel::names(&c, share_ids(&models))?;
        (models, names)
    } else {
        (Vec::new(), BTreeMap::new())
    };
    Ok(Json(json!({"models":models,"names":names,"nowMs":ts})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    model: String,
    /// The one the caller looked at, 0 before the first change.
    revision: i64,
    /// First to last. Empty goes back to the automatic order.
    shares: Vec<String>,
}

pub(super) async fn arrange(
    State(state): State<ServerState>,
    h: HeaderMap,
    Json(edit): Json<Edit>,
) -> Result<Json<Value>> {
    let user = auth::write_owner_session(&state, &h).await?;
    save(&state, &user, SITE, None, edit).await
}

pub(super) async fn arrange_own(
    State(state): State<ServerState>,
    h: HeaderMap,
    Json(edit): Json<Edit>,
) -> Result<Json<Value>> {
    let user = auth::write_session(&state, &h).await?;
    save(&state, &user, &user.user_id, Some(&user.email), edit).await
}

async fn save(
    state: &ServerState,
    user: &AuthSession,
    owner: &str,
    email: Option<&str>,
    edit: Edit,
) -> Result<Json<Value>> {
    let c = state.store.conn.lock().await;
    let ts = now();
    let revision = atomic(&c, |c| {
        auth::require_live_session_tx(c, user, &time(ts)?)?;
        save_tx(c, &user.user_id, owner, email, &edit, ts)
    })?;
    Ok(Json(json!({"revision":revision})))
}

fn save_tx(
    c: &Connection,
    actor: &str,
    owner: &str,
    email: Option<&str>,
    edit: &Edit,
    ts: i64,
) -> Result<i64> {
    let unique: HashSet<_> = edit.shares.iter().collect();
    if edit.shares.len() > MOST_SHARES || unique.len() != edit.shares.len() {
        return Err(invalid("invalid Share order"));
    }
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_products WHERE model=?1)",
        params![edit.model],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(AppError::NotFound("model not on the market".into()));
    }
    let known: usize = c.query_row(
        "SELECT count(*) FROM shares WHERE share_id IN (SELECT value FROM json_each(?1)) AND (?2 IS NULL OR owner_email=?2)",
        params![encode(&edit.shares)?, email],
        |r| r.get::<_, i64>(0),
    )? as usize;
    if known != edit.shares.len() {
        return Err(AppError::Conflict(
            "the Shares of this model changed, refresh required".into(),
        ));
    }
    let old = placed(c, &edit.model, owner)?;
    if old.revision != edit.revision {
        return Err(AppError::Conflict(
            "this order changed elsewhere, refresh required".into(),
        ));
    }
    if old.shares == edit.shares {
        return Ok(old.revision);
    }
    let revision = old.revision + 1;
    c.execute(
        "INSERT INTO token_market_route_orders(model,owner,shares_json,revision,updated_ms,updated_by) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(model,owner) DO UPDATE SET shares_json=?3,revision=?4,updated_ms=?5,updated_by=?6",
        params![edit.model, owner, encode(&edit.shares)?, revision, ts, actor],
    )?;
    audit(
        c,
        actor,
        "route_order",
        &edit.model,
        json!({"scope":if owner == SITE {"site"} else {"seller"},"shares":edit.shares,"from":old.shares}),
        ts,
    )?;
    Ok(revision)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{memory, offer, start, terms};
    use super::*;

    const T: i64 = 1_800_000_000_000;
    const MODEL: &str = "gpt-6.3-astra";
    const MINUTE: i64 = 60_000;

    fn row(share: &str, state: &'static str) -> Row {
        let best = Candidate {
            share: share.into(),
            state,
            ..Default::default()
        };
        Row {
            apis: vec![(Api::Responses, best.clone())],
            best,
        }
    }

    #[test]
    fn a_share_is_one_row_with_its_best_state() {
        let x = |share: &str, state| row(share, state).best;
        let rows = merge(vec![
            (Api::Responses, x("a", "cooldown")),
            (Api::Chat, x("b", "ready")),
            (Api::Chat, x("a", "ready")),
        ]);
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.best.share.as_str(), r.best.state, r.apis.len()))
            .collect();
        assert_eq!(seen, [("a", "ready", 2), ("b", "ready", 1)]);
    }

    #[test]
    fn shares_that_are_off_keep_their_place_in_the_saved_order() {
        let names = |rows: Vec<Row>, saved: &[&str]| {
            let saved: Vec<_> = saved.iter().map(|s| s.to_string()).collect();
            arranged(rows, &saved)
                .into_iter()
                .map(|r| r.best.share)
                .collect::<Vec<_>>()
        };
        let rows = || {
            vec![
                row("b", "ready"),
                row("d", "cooldown"),
                row("a", "excluded"),
                row("c", "excluded"),
                row("x", "excluded"),
            ]
        };
        assert_eq!(names(rows(), &[]), ["b", "d", "a", "c", "x"]);
        assert_eq!(
            names(rows(), &["a", "b", "c", "d"]),
            ["a", "b", "c", "d", "x"]
        );
    }

    fn share(c: &Connection, id: &str, owner: &str) {
        c.execute(
            "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,subdomain,app_type,
              token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
             VALUES(?1,?1,'i',?1,?2,?1,'codex',-1,0,0,'active','2026-01-01','2099-01-01','2026-01-01')",
            params![id, owner],
        )
        .unwrap();
        c.execute(
            "INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
             VALUES(?1,?1,'i',?2,'s','market',?1,'[]',1,1)",
            params![id, owner],
        )
        .unwrap();
    }

    #[test]
    fn overlapping_limits_are_one_cooldown() {
        let c = memory(500);
        share(&c, "a", "seller@example.org");
        let t = terms(&c);
        let refuse = |at: i64, until: i64, effect: &str| {
            let a = start(&c, &t, &[offer("a", "a")], at).unwrap();
            c.execute(
                "UPDATE token_market_attempts SET finished_ms=?2,retry_at_ms=?3,effect=?4,result='rate_limited' WHERE id=?1",
                params![a.id, at, until, effect],
            )
            .unwrap();
        };
        refuse(T, T + MINUTE, "model");
        refuse(T + 30_000, T + 10 * MINUTE, "account");
        // The account was only full.
        refuse(T + 20 * MINUTE, T + 21 * MINUTE, "account_busy");
        let slot = |n: i64, code: Option<i64>| {
            let at = (T / 1000).div_euclid(1800) * 1800 + n * 1800;
            c.execute(
                "INSERT INTO share_model_health_slots(share_id,slot_start,claim_token,claimed_at,app_type,api_type,requested_model,
                   status,status_code,checked_at,source,updated_at,outcome)
                 VALUES('a',?1,'c',?1,'codex','openai','m',CASE WHEN ?2=200 THEN 'success' ELSE 'failed' END,?2,?1+60,'test',?1,
                   CASE WHEN ?2=200 THEN 'success' ELSE 'failure' END)",
                params![at, code],
            )
            .unwrap();
        };
        // Two in a row, a success, one more, and a fault that is no limit.
        for (n, code) in [
            (2, Some(429)),
            (3, Some(429)),
            (4, Some(200)),
            (5, Some(429)),
            (6, Some(500)),
        ] {
            slot(n, code);
        }
        let read = |ts: i64| History::read(&c, ts).unwrap();
        let history = read(T + 4 * 3_600_000);
        let seen = history.cooldowns("a", "a", MODEL);
        assert_eq!(seen["count"], 3);
        assert_eq!(seen["reason"], "upstream_limited");
        // Another model only shares what hit the whole account.
        assert_eq!(history.cooldowns("a", "a", "other")["count"], 3);
        assert_eq!(history.cooldowns("b", "b", MODEL)["count"], 0);
        assert_eq!(history.traffic[&("a".to_owned(), MODEL.to_owned())], (0, 3));
        assert_eq!(read(T + 2 * DAY).cooldowns("a", "a", MODEL)["count"], 0);
    }

    #[test]
    fn an_order_is_saved_for_known_shares_against_the_latest_revision() {
        let c = memory(500);
        c.execute(
            "INSERT INTO token_market_products(model,price_key,sources_json,enabled,revision) VALUES(?1,?1,'{}',1,1)",
            params![MODEL],
        )
        .unwrap();
        share(&c, "mine", "seller@example.org");
        share(&c, "also", "seller@example.org");
        share(&c, "other", "else@example.org");
        let save = |owner: &str, email: Option<&str>, revision: i64, shares: &[&str]| {
            let edit = Edit {
                model: MODEL.into(),
                revision,
                shares: shares.iter().map(|s| s.to_string()).collect(),
            };
            save_tx(&c, "actor", owner, email, &edit, T)
        };
        let email = Some("seller@example.org");
        assert_eq!(save("s", email, 0, &["mine", "also"]).unwrap(), 1);
        // The same again is no change.
        assert_eq!(save("s", email, 1, &["mine", "also"]).unwrap(), 1);
        assert!(save("s", email, 0, &["also", "mine"]).is_err());
        assert!(save("s", email, 1, &["mine", "other"]).is_err());
        assert!(save("s", email, 1, &["mine", "mine"]).is_err());
        assert_eq!(save("s", email, 1, &[]).unwrap(), 2);
        assert_eq!(save(SITE, None, 0, &["other", "mine"]).unwrap(), 1);
        assert_eq!(placed(&c, MODEL, SITE).unwrap().shares, ["other", "mine"]);
        assert_eq!(placed(&c, MODEL, "s").unwrap().revision, 2);
        let logged: i64 = c
            .query_row(
                "SELECT count(*) FROM token_market_audit WHERE action='route_order'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(logged, 3);
        let mut edit = Edit {
            model: "unknown".into(),
            revision: 0,
            shares: vec![],
        };
        assert!(save_tx(&c, "actor", SITE, None, &edit, T).is_err());
        edit.model = MODEL.into();
        assert!(save_tx(&c, "actor", SITE, None, &edit, T).is_err());
    }
}
