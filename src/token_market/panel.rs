//! What the Router owner sees of live routing: every request with the Shares it
//! went through, how traffic spreads, and where the next request would go.
//! Read only. Orders and attempts come from the market database, the Shares
//! that were passed over from the observation database.
use super::*;
use crate::{
    ServerState,
    metrics::{
        market_accounts::{AccountEvent, Affinity},
        market_routes::{RETENTION_MS, RouteDecision, RouteFilter, RouteRefusal},
        market_suspects::{Evidence, WINDOW_MS},
    },
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use std::collections::{BTreeMap, BTreeSet};
use supply::Snapshot;

const PAGE: usize = 50;
/// No sign of life for this long is worth a look, even for slow reasoning.
const SILENT_MS: i64 = 30_000;
/// Endings that say nothing about the choice of a Share.
const BUYER_SIDE: &str = "'invalid_request','content_refusal','content_filtered','other_cancellation','downstream_closed','downstream_stalled'";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Filter {
    model: Option<String>,
    supplier: Option<String>,
    share: Option<String>,
    /// An upstream account, by its pool.
    account: Option<String>,
    buyer: Option<String>,
    session: Option<String>,
    problem: Option<bool>,
    /// `{ms}-{order id}` or `{ms}-r{seq}`, from the last row of a page.
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Window {
    range: Option<String>,
}

impl Window {
    fn from(&self, ts: i64) -> Result<i64> {
        Ok(ts
            - match self.range.as_deref().unwrap_or("day") {
                "quarter" => 900_000,
                "day" => 86_400_000,
                "week" => RETENTION_MS,
                _ => return Err(invalid("invalid range")),
            })
    }
}

fn rows(c: &Connection, sql: &str, values: impl crate::db::Params) -> Result<Vec<Value>> {
    c.prepare(sql)?
        .query_map(values, |r| r.get::<_, String>(0))?
        .collect::<crate::db::Result<Vec<_>>>()?
        .iter()
        .map(|s| decode(s))
        .collect()
}

/// Share subdomains and buyer emails. Only the owner gets here.
fn names(c: &Connection, ids: BTreeSet<&str>) -> Result<BTreeMap<String, String>> {
    Ok(c.prepare(
        "SELECT share_id,subdomain FROM shares WHERE share_id IN (SELECT value FROM json_each(?1))
         UNION ALL SELECT id,email_normalized FROM users WHERE id IN (SELECT value FROM json_each(?1))
         UNION ALL SELECT id,label FROM token_market_keys WHERE id IN (SELECT value FROM json_each(?1))
         UNION ALL SELECT capacity_pool_id,min(subdomain)||CASE WHEN count(*)>1 THEN ' +'||(count(*)-1) ELSE '' END
           FROM shares WHERE capacity_pool_id IN (SELECT value FROM json_each(?1)) GROUP BY capacity_pool_id",
    )?
    .query_map(params![encode(&ids)?], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect::<crate::db::Result<_>>()?)
}

fn cursor(before: Option<&str>) -> Result<Option<(i64, &str)>> {
    before
        .map(|v| {
            v.split_once('-')
                .and_then(|(ms, id)| Some((ms.parse().ok()?, id)))
                .ok_or_else(|| invalid("invalid cursor"))
        })
        .transpose()
}

/// `only` limits the list to the orders of one conversation.
pub(super) fn orders(
    c: &Connection,
    f: &Filter,
    only: Option<&[String]>,
    ts: i64,
) -> Result<Vec<Value>> {
    // Refusals sort after the orders of the same millisecond, so an order
    // cursor is exact and a refusal cursor has passed all of them.
    let (ms, id) = cursor(f.before.as_deref())?.unzip();
    let id = id.map(|id| if id.starts_with('r') { "" } else { id });
    rows(
        c,
        &format!(
            "SELECT json_object('id',o.id,'atMs',o.started_ms,'model',o.model,'api',o.api,'buyer',o.buyer,'keyId',o.key_id,
               'status',o.status,'reason',o.reason,'paidUnits',cast(o.paid_units AS TEXT),'completedMs',o.completed_ms,
               'attempts',(SELECT json_group_array(json(item)) FROM (SELECT json_object('id',a.id,'position',a.position,'shareId',a.share_id,
                 'supplier',coalesce(a.binding->'admission'->>'supplier',a.binding->>'providerType'),
                 'startedMs',a.started_ms,'headMs',a.dispatched_ms,'outputMs',a.output_ms,'finishedMs',a.finished_ms,
                 'result',a.result,'effect',a.effect,'http',a.http_status,'retrySafe',a.retry_safe,
                 'why',a.decision_json->>'reason','ppm',a.decision_json->>'coefficientPpm','waitedMs',a.decision_json->>'waitedMs',
                 'offered',a.decision_json->>'offered') AS item
                 FROM token_market_attempts a WHERE a.order_id=o.id ORDER BY a.position)))
             FROM token_market_orders o
             WHERE o.started_ms>=?9 AND (?1 IS NULL OR (o.started_ms,o.id)<(?1,?2)) AND (?3 IS NULL OR o.model=?3)
               AND (?10 IS NULL OR o.buyer=?10) AND (?11 IS NULL OR o.id IN (SELECT value FROM json_each(?11)))
               AND ((?4 IS NULL AND ?5 IS NULL AND ?12 IS NULL) OR EXISTS(SELECT 1 FROM token_market_attempts a WHERE a.order_id=o.id
                 AND (?4 IS NULL OR coalesce(a.binding->'admission'->>'supplier',a.binding->>'providerType')=?4)
                 AND (?5 IS NULL OR a.share_id=?5) AND (?12 IS NULL OR a.pool=?12)))
               AND (NOT ?6 OR (o.status IN ('failed','interrupted') AND coalesce(o.reason,'') NOT IN ({BUYER_SIDE}))
                 OR EXISTS(SELECT 1 FROM token_market_attempts a WHERE a.order_id=o.id AND (a.position>1
                   OR (a.finished_ms IS NULL AND a.dispatched_ms IS NULL AND a.started_ms<?7))))
             ORDER BY o.started_ms DESC,o.id DESC LIMIT ?8"
        ),
        params![
            ms,
            id,
            f.model,
            f.supplier,
            f.share,
            f.problem.unwrap_or(false),
            ts - SILENT_MS,
            PAGE as i64 + 1,
            // As far back as the choices are kept, which also bounds the search
            // for a rare match.
            ts - RETENTION_MS,
            f.buyer,
            only.map(|ids| encode(&ids)).transpose()?,
            f.account
        ],
    )
}

fn refusal(r: &RouteRefusal) -> Value {
    let d = &r.decision;
    // Say what stood in the way without sending every Share.
    let mut why = BTreeMap::<String, usize>::new();
    for x in d.candidates.as_array().into_iter().flatten() {
        let part = |key: &str| x[key].as_str().unwrap_or_default();
        *why.entry(format!("{}:{}", part("state"), part("reason")))
            .or_default() += 1;
    }
    json!({"id":format!("r{}",r.seq),"atMs":d.at_ms,"model":d.model,"api":d.api,"buyer":d.buyer,"keyId":d.key_id,
        "status":"refused","reason":d.reason,"requests":d.requests,"obstacles":why,"attempts":[]})
}

pub(super) async fn list(
    State(state): State<ServerState>,
    Query(f): Query<Filter>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let before = match cursor(f.before.as_deref())? {
        None => None,
        Some((ms, id)) => Some((
            ms,
            match id.strip_prefix('r') {
                Some(seq) => seq.parse().map_err(|_| invalid("invalid cursor"))?,
                // All refusals of this millisecond are still to come.
                None => i64::MAX,
            },
        )),
    };
    let refused = state
        .metrics
        .store()
        .refused_routes(RouteFilter {
            before,
            model: f.model.clone(),
            supplier: f.supplier.clone(),
            share: f.share.clone(),
            pool: f.account.clone(),
            buyer: f.buyer.clone(),
            session: f.session.clone(),
            limit: PAGE as i64 + 1,
        })
        .await?;
    let only = match &f.session {
        Some(id) => Some(state.metrics.store().session_orders(id.clone()).await?),
        None => None,
    };
    let c = state.store.conn.lock().await;
    let ts = now();
    let mut items = orders(&c, &f, only.as_deref(), ts)?;
    items.extend(refused.iter().map(refusal));
    // Stable: at the same millisecond the orders stay in front.
    items.sort_by_key(|v| std::cmp::Reverse(v["atMs"].as_i64()));
    let more = items.len() > PAGE;
    items.truncate(PAGE);
    let mut ids = BTreeSet::new();
    for v in &items {
        ids.extend(v["buyer"].as_str());
        ids.extend(v["keyId"].as_str());
        for a in v["attempts"].as_array().into_iter().flatten() {
            ids.extend(a["shareId"].as_str());
        }
    }
    let names = names(&c, ids)?;
    Ok(Json(
        json!({"items":items,"hasMore":more,"names":names,"nowMs":ts}),
    ))
}

/// Every Share weighed for one request, decision by decision.
pub(super) async fn detail(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let store = state.metrics.store();
    let decisions: Vec<RouteDecision> = match id.strip_prefix('r').map(str::parse) {
        Some(Ok(seq)) => store.refused_route(seq).await?.into_iter().collect(),
        _ => store.order_routes(id).await?,
    };
    let ids = decisions
        .iter()
        .flat_map(|d| d.candidates.as_array().into_iter().flatten())
        .filter_map(|v| v["share"].as_str())
        .collect();
    let names = names(&*state.store.conn.lock().await, ids)?;
    Ok(Json(
        json!({"decisions":decisions,"names":names,"nowMs":now()}),
    ))
}

pub(super) fn traffic(c: &Connection, from: i64) -> Result<(Value, Vec<Value>)> {
    let stats: String = c.query_row(
        &format!(
            "SELECT json_object('orders',count(*),'active',coalesce(sum(o.status='active'),0),
               'judged',coalesce(sum(judged),0),'succeeded',coalesce(sum(o.status='success' AND judged),0),
               'switched',coalesce(sum(a.position>1),0),'rescued',coalesce(sum(o.status='success' AND a.position>1),0))
             FROM (SELECT *,status IN ('success','failed','interrupted') AND coalesce(reason,'') NOT IN ({BUYER_SIDE}) AS judged
               FROM token_market_orders WHERE started_ms>=?1) o
             LEFT JOIN token_market_attempts a ON a.id=o.attempt_id"
        ),
        params![from],
        |r| r.get(0),
    )?;
    let flows = rows(
        c,
        "SELECT json_object('model',model,'supplier',supplier,'shareId',share_id,'attempts',count(*),
           'failed',sum(effect IS NOT NULL AND effect NOT IN ('neutral','success','verifying')),'active',sum(finished_ms IS NULL),
           'firstMs',cast(avg(CASE WHEN effect='success' THEN output_ms-started_ms END) AS INTEGER))
         FROM (SELECT *,coalesce(binding->'admission'->>'supplier',binding->>'providerType') AS supplier
           FROM token_market_attempts WHERE started_ms>=?1)
         GROUP BY model,supplier,share_id ORDER BY count(*) DESC",
        params![from],
    )?;
    Ok((decode(&stats)?, flows))
}

pub(super) async fn overview(
    State(state): State<ServerState>,
    Query(q): Query<Window>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let ts = now();
    let from = q.from(ts)?;
    let refused = state.metrics.store().refused_route_counts(from).await?;
    let network = Snapshot::new(&state).await;
    let c = state.store.conn.lock().await;
    let (mut stats, flows) = traffic(&c, from)?;
    stats["refused"] = json!(refused.values().sum::<i64>());
    let items = crate::store::matching_shares(&c, None, Some(&state.store.market_email))?;
    let mut supply = Vec::new();
    let mut unlisted = BTreeSet::new();
    for p in supply::products(&c)?
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.variants())
    {
        let view = supply::evaluate(
            &c,
            &state.store,
            &network,
            &items,
            &p,
            ts,
            supply::View::Dispatch,
        )?;
        let mut shares = scheduler::survey(&c, &view.offers, &p.model, ts)?;
        shares.extend(view.excluded);
        if shares.is_empty() {
            unlisted.insert(p.model);
        } else {
            supply.push(json!({"model":p.model,"api":p.api,"shares":shares}));
        }
    }
    // Listed for one API is listed.
    unlisted.retain(|model| supply.iter().all(|v| v["model"] != model.as_str()));
    let mut ids = BTreeSet::new();
    ids.extend(flows.iter().filter_map(|v| v["shareId"].as_str()));
    for v in &supply {
        for x in v["shares"].as_array().into_iter().flatten() {
            ids.extend(x["share"].as_str());
        }
    }
    let names = names(&c, ids)?;
    Ok(Json(
        json!({"stats":stats,"flows":flows,"refused":refused,"supply":supply,"unlisted":unlisted,"names":names,"nowMs":ts}),
    ))
}

/// Longest list of buyers or accounts sent at once, and of partners in a row.
const MOST_ROWS: usize = 100;
const MOST_PARTNERS: usize = 12;

/// The same traffic from both ends: the accounts behind each buyer and the
/// buyers behind each account. `spent` is what each buyer paid in that time.
pub(super) fn people(
    view: &Affinity,
    events: &[AccountEvent],
    spent: &BTreeMap<String, String>,
) -> (Vec<Value>, Vec<Value>) {
    struct Side<'a> {
        attempts: i64,
        last_ms: i64,
        supplier: Option<&'a str>,
        shares: BTreeSet<&'a str>,
        partners: BTreeMap<&'a str, (i64, i64)>,
    }
    fn group<'a>(
        pairs: impl Iterator<Item = (&'a str, &'a str, &'a crate::metrics::market_accounts::Pair)>,
    ) -> BTreeMap<&'a str, Side<'a>> {
        let mut out = BTreeMap::<&str, Side>::new();
        for (id, partner, p) in pairs {
            let side = out.entry(id).or_insert(Side {
                attempts: 0,
                last_ms: 0,
                supplier: p.supplier.as_deref(),
                shares: BTreeSet::new(),
                partners: BTreeMap::new(),
            });
            side.attempts += p.attempts;
            side.last_ms = side.last_ms.max(p.last_ms);
            side.shares.insert(&p.share);
            let link = side.partners.entry(partner).or_default();
            link.0 += p.attempts;
            link.1 = link.1.max(p.last_ms);
        }
        out
    }
    let partners = |side: &Side| {
        let mut list: Vec<_> = side.partners.iter().collect();
        list.sort_by_key(|(id, (n, _))| (std::cmp::Reverse(*n), **id));
        list.iter()
            .take(MOST_PARTNERS)
            .map(|(id, (n, last))| json!({"id":id,"attempts":n,"lastMs":last}))
            .collect::<Vec<_>>()
    };
    let accounts = group(
        view.pairs
            .iter()
            .map(|p| (p.pool.as_str(), p.buyer.as_str(), p)),
    );
    let mut buyers: Vec<_> = group(
        view.pairs
            .iter()
            .map(|p| (p.buyer.as_str(), p.pool.as_str(), p)),
    )
    .into_iter()
    .map(|(id, side)| {
        let t = view.buyers.get(id).cloned().unwrap_or_default();
        (
            (t.peak_day, side.partners.len(), t.requests),
            json!({"id":id,"requests":t.requests,"sessions":t.sessions,"keys":t.keys,"peakDay":t.peak_day,
                "paidUnits":spent.get(id),"attempts":side.attempts,"accounts":side.partners.len(),"lastMs":side.last_ms,"partners":partners(&side)}),
        )
    })
    .collect();
    buyers.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    buyers.truncate(MOST_ROWS);

    // An account in trouble may no longer serve anyone.
    let mut troubled = BTreeMap::<&str, Vec<&AccountEvent>>::new();
    for e in events.iter().filter(|e| e.dismissed_ms.is_none()) {
        troubled.entry(&e.pool).or_default().push(e);
    }
    let ids: BTreeSet<&str> = accounts.keys().chain(troubled.keys()).copied().collect();
    let mut rows: Vec<_> = ids
        .into_iter()
        .map(|id| {
            let side = accounts.get(id);
            let own = troubled.get(id);
            let last = own.and_then(|v| v.first());
            let users = side.map_or(0, |s| s.partners.len());
            let attempts = side.map_or(0, |s| s.attempts);
            let shares = side.map_or_else(
                || last.map(|e| e.share.as_str()).into_iter().collect(),
                |s| s.shares.clone(),
            );
            (
                (own.is_some(), users, attempts),
                json!({"id":id,"supplier":side.map_or_else(|| last.and_then(|e| e.supplier.as_deref()), |s| s.supplier),
                    "shares":shares,"attempts":attempts,"users":users,"lastMs":side.map(|s| s.last_ms),
                    "events":own.map_or(0, Vec::len),"partners":side.map(partners).unwrap_or_default()}),
            )
        })
        .collect();
    rows.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    rows.truncate(MOST_ROWS);
    let plain = |v: Vec<(_, Value)>| v.into_iter().map(|(_, x)| x).collect();
    let buyers = buyers.into_iter().map(|(_, x)| x).collect();
    (buyers, plain(rows))
}

/// How well conversations stay put, how many accounts each buyer reaches, and
/// which accounts the upstream turned against.
pub(super) async fn affinity(
    State(state): State<ServerState>,
    Query(q): Query<Window>,
    h: HeaderMap,
) -> Result<Json<Value>> {
    control::reader(&state, &h, true).await?;
    let ts = now();
    let from = q.from(ts)?;
    let store = state.metrics.store();
    let view = store.affinity(from).await?;
    let events = store.account_events(ts - WINDOW_MS).await?;
    let Evidence {
        mut suspects,
        buyers: mut present,
    } = store.account_evidence(events.clone(), ts).await?;
    let c = state.store.conn.lock().await;
    let spent = c
        .prepare(
            "SELECT buyer,cast(sum(paid_units) AS TEXT) FROM token_market_orders WHERE started_ms>=?1 GROUP BY buyer",
        )?
        .query_map(params![from], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<crate::db::Result<BTreeMap<String, String>>>()?;
    let (buyers, accounts) = people(&view, &events, &spent);
    let mut listed = Vec::new();
    for e in &events {
        // It answered again since, so it is back or never was gone.
        let recovered: Option<i64> = c.query_row(
            "SELECT min(finished_ms) FROM token_market_attempts WHERE share_id=?1 AND finished_ms>?2 AND effect='success' AND pool=?3",
            params![e.share, e.last_ms, e.pool],
            |r| r.get(0),
        )?;
        let mut v = json!(e);
        v["recoveredMs"] = json!(recovered);
        // The most suspect first, then the heaviest.
        let mut on = present.remove(&e.id).unwrap_or_default();
        on.sort_by_key(|b| {
            let place = suspects.iter().position(|s| s.id == b.id);
            (place.unwrap_or(usize::MAX), std::cmp::Reverse(b.attempts))
        });
        v["buyers"] = json!(on.len());
        v["attempts"] = json!(on.iter().map(|b| b.attempts).sum::<i64>());
        on.truncate(MOST_PARTNERS);
        v["partners"] = json!(on);
        listed.push(v);
    }
    let mut ids = BTreeSet::new();
    for v in buyers.iter().chain(&accounts) {
        ids.extend(v["id"].as_str());
        for x in v["partners"].as_array().into_iter().flatten() {
            ids.extend(x["id"].as_str());
        }
        for x in v["shares"].as_array().into_iter().flatten() {
            ids.extend(x.as_str());
        }
    }
    for e in &listed {
        ids.extend(
            [&e["pool"], &e["share"]]
                .into_iter()
                .filter_map(Value::as_str),
        );
        for x in e["partners"].as_array().into_iter().flatten() {
            ids.extend(x["id"].as_str());
        }
    }
    suspects.truncate(MOST_ROWS);
    for s in &suspects {
        ids.insert(&s.id);
        ids.extend(s.accounts.iter().map(String::as_str));
    }
    for x in &view.conversations {
        ids.insert(&x.buyer);
        ids.extend(x.moves.iter().flat_map(|m| [m.from.as_str(), &m.to]));
    }
    let names = names(&c, ids)?;
    let limits = scheduler::Limits::read();
    Ok(Json(
        json!({"limits":{"group":limits.group,"daily":limits.daily},"suspects":suspects,"stats":{
            "requests":view.requests,"tagged":view.tagged,"sessions":view.sessions,"continued":view.continued,
            "settled":view.settled,"moves":view.moves,"buyers":view.buyers.len(),
            "accounts":view.pairs.iter().map(|p| &p.pool).collect::<BTreeSet<_>>().len()},
        "conversations":view.conversations,"buyers":buyers,"accounts":accounts,"events":listed,"names":names,"nowMs":ts}),
    ))
}

/// What the Router owner may say about an account.
pub(super) const KINDS: [&str; 3] = ["banned", "login_lost", "denied"];

/// Keep the owner's own mark on an account. The audit is written already.
pub(super) async fn mark(
    state: &ServerState,
    pool: &str,
    share: String,
    kind: &str,
    note: &str,
) -> Result<()> {
    let kind = KINDS
        .into_iter()
        .find(|k| *k == kind)
        .ok_or_else(|| invalid("unknown account state"))?;
    state
        .metrics
        .store()
        .note_accounts(vec![crate::metrics::market_accounts::Signal {
            at_ms: now(),
            pool: pool.to_owned(),
            share,
            kind,
            source: "manual",
            note: Some(note.to_owned()),
            ..Default::default()
        }])
        .await
}
