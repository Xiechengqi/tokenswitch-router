//! A transaction-local projection. The joins are indexed, only relevant gates
//! are read, and no decision can outlive its grant or the transaction.
use super::*;
use std::collections::{BTreeSet, HashMap};

fn local_scopes(share: &str, b: &Binding, model: &str) -> [String; 4] {
    [
        format!("share/{share}"),
        format!("grant/{}/{share}", b.grant_revision),
        format!("client/{}", b.installation),
        format!("binding/{}/{}/{share}/{model}", b.revision, share.len()),
    ]
}

pub(super) fn rest(
    c: &Connection,
    share: &str,
    b: &Binding,
    model: &str,
    effect: Effect,
    reason: &str,
    now: i64,
    retry_at: i64,
) -> Result<Option<i64>> {
    let (index, min, max) = match effect {
        Effect::Share => (0, 1000, 5000),
        Effect::Grant if reason == "grant_exhausted" => (1, 15000, 86_400_000),
        Effect::Grant => (1, 1000, 15000),
        Effect::Client => (2, 2000, 15000),
        Effect::Binding => (3, 30000, 60000),
        _ => return Ok(None),
    };
    let key = &local_scopes(share, b, model)[index];
    let until = retry_at.clamp(now + min, now + max);
    // Collapse simultaneous failures of a shared resource. No strike and no
    // half-open probe for a local admission refusal.
    c.execute(
        "INSERT INTO token_market_circuits(scope,until_ms,reason,touched_ms) VALUES(?1,?2,?3,?4)
        ON CONFLICT(scope) DO UPDATE SET until_ms=?2,reason=?3,touched_ms=?4
        WHERE until_ms<=?4 OR (?5 AND until_ms<?2)",
        params![key, until, reason, now, retry_at > now],
    )?;
    Ok(Some(circuit(c, key)?.until))
}

pub(in crate::token_market) fn observe(
    c: &Connection,
    o: &Offer,
    occupied: u32,
    slots: u32,
    now: i64,
) -> Result<()> {
    c.execute("INSERT INTO token_market_capacity(pool,installation,share_id,revision,observed_ms,occupied,slots)
        VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(pool,installation,share_id) DO UPDATE SET
        revision=?4,observed_ms=?5,occupied=?6,slots=?7 WHERE revision<=?4 AND observed_ms<=?5",
        params![o.pool,o.binding.installation,o.share,o.binding.revision,now,occupied,slots])?;
    Ok(())
}

pub(in crate::token_market) struct Load {
    pub until: i64,
    pub busy: bool,
    pub blocked: bool,
    pub reason: Option<String>,
    pub in_flight: i64,
    pub total: i64,
    pub capacity: Option<i64>,
    pub turn: i64,
    pub share_turn: i64,
    pub pressure: bool,
    pub quality: bool,
    /// The upstream turned the account away again on its first retry.
    pub refused: bool,
    pub(super) circuits: [Circuit; 2],
}

fn gates(c: &Connection, offers: &[Offer], model: &str) -> Result<HashMap<String, Circuit>> {
    let mut keys = BTreeSet::new();
    for o in offers {
        keys.extend(scopes(&o.pool, model, o.binding.api));
        keys.extend(local_scopes(&o.share, &o.binding, model));
    }
    Ok(c.prepare("SELECT scope,generation,failures,until_ms,probe,touched_ms,suspects,reason FROM token_market_circuits
      WHERE scope IN (SELECT value FROM json_each(?1))")?
      .query_map(params![encode(&keys)?],|r|Ok((r.get(0)?,Circuit{generation:r.get(1)?,failures:r.get(2)?,until:r.get(3)?,probe:r.get(4)?,touched:r.get(5)?,suspects:r.get(6)?,reason:r.get(7)?})))?
      .collect::<crate::db::Result<_>>()?)
}

pub(in crate::token_market) fn batch(
    c: &Connection,
    offers: &[Offer],
    model: &str,
    buyer: Option<&str>,
    class: Option<&str>,
    now: i64,
) -> Result<Vec<Load>> {
    if offers.is_empty() {
        return Ok(vec![]);
    }
    let gates = gates(c, offers, model)?;
    let ids: Vec<_> = offers
        .iter()
        .map(|o| {
            (
                &o.pool,
                &o.share,
                &o.binding.installation,
                o.binding.revision,
                o.binding.api,
            )
        })
        .collect();
    // started_ms can go backwards (clock adjustments or queued work). Moving the
    // 15-minute filter ahead of LIMIT would let older seqs displace recent ones.
    // Seek by API instead, so at most 32 matching attempts are read either way.
    let mut stmt=c.prepare("WITH candidates AS (
        SELECT key AS n,value->>0 AS pool,value->>1 AS share_id,value->>2 AS installation,value->>3 AS revision,value->>4 AS api FROM json_each(?1)
    ), capacity AS (
        SELECT q.pool,q.installation,min(cap.slots) AS slots,min(cap.slots)<>max(cap.slots) AS mismatch,
            max(CASE WHEN cap.observed_ms>?4-3000 THEN cap.occupied ELSE 0 END) AS occupied
        FROM candidates q JOIN token_market_capacity cap ON cap.pool=q.pool AND cap.installation=q.installation
            AND cap.share_id=q.share_id AND cap.revision=q.revision AND cap.observed_ms BETWEEN ?4-60000 AND ?4
        GROUP BY q.pool,q.installation
    )
    SELECT q.n,
      (SELECT count(*) FROM token_market_attempts a INDEXED BY token_market_attempts_pool WHERE a.pool=q.pool AND a.model=?2 AND a.finished_ms IS NULL),
      (SELECT count(*) FROM token_market_attempts a INDEXED BY token_market_attempts_pool WHERE a.pool=q.pool AND a.finished_ms IS NULL),
      (SELECT count(*) FROM token_market_attempts a INDEXED BY token_market_attempts_share WHERE a.share_id=q.share_id AND a.finished_ms IS NULL),
      coalesce((SELECT last_turn FROM token_market_turns t WHERE t.model=?2 AND t.pool=q.pool),0),
      coalesce((SELECT max(seq) FROM token_market_attempts a INDEXED BY token_market_attempts_last_turn WHERE a.share_id=q.share_id AND a.model=?2),0),
      ?3 IS NOT NULL AND EXISTS(SELECT 1 FROM share_user_blocks b WHERE b.share_id=q.share_id AND b.user_id=?3 AND released_ms IS NULL),
      cap.slots,coalesce(cap.occupied,0),
      CASE WHEN ?5 IS NOT NULL THEN (SELECT count(*)>=12 AND (sum(effect='model')*4>=count(*) OR
        (count(output_ms)>=12 AND sum(output_ms-started_ms>15000)*2>count(output_ms)))
        FROM (SELECT effect,output_ms,started_ms,decision_json FROM token_market_attempts a INDEXED BY token_market_quality_api
          WHERE json_valid(a.binding) AND a.pool=q.pool AND a.model=?2 AND coalesce(json_extract(a.binding,'$.api'),'responses')=q.api
          ORDER BY seq DESC LIMIT 32)
        WHERE started_ms>?4-900000 AND effect IN ('success','model') AND decision_json->>'class'=?5) ELSE 0 END,coalesce(cap.mismatch,0)
    FROM candidates q LEFT JOIN capacity cap ON cap.pool=q.pool AND cap.installation=q.installation
    ORDER BY q.n")?;
    let loads = stmt
        .query_map(params![encode(&ids)?, model, buyer, now, class], |row| {
            let o = &offers[row.get::<_, usize>(0)?];
            let mut circuits = scopes(&o.pool, model, o.binding.api)
                .map(|key| gates.get(&key).cloned().unwrap_or_default());
            if circuits[0].until == i64::MAX
                && o.confirmed_at_ms
                    .is_some_and(|seen| seen > circuits[0].touched && seen <= now)
            {
                circuits[0].until = 0;
            }
            let local = local_scopes(&o.share, &o.binding, model);
            let pause = circuits
                .iter()
                .chain(local.iter().filter_map(|key| gates.get(key)))
                .filter(|g| g.until > now)
                .max_by_key(|g| g.until);
            let until = pause.map_or(0, |g| g.until);
            let in_flight: i64 = row.get(1)?;
            let total: i64 = row.get(2)?;
            let share: i64 = row.get(3)?;
            let slots: Option<i64> = row.get(7)?;
            let occupied: i64 = row.get(8)?;
            // A missing observation keeps the old conservative cross-model cap.
            // A fresh Client count already includes market requests, never add it.
            // Conflicting observations cannot boost a pool's rank or cap.
            let mismatch: bool = row.get(10)?;
            let max = if mismatch {
                slots.unwrap_or(i64::MAX).min(o.share_limit)
            } else {
                slots.unwrap_or(o.share_limit)
            };
            let pressure = !mismatch && max < i64::MAX && total.max(occupied) >= (max - 1).max(1);
            let full = if circuits.iter().any(|x| x.probe.is_some())
                || (o.unconfirmed && in_flight > 0 && circuits[0].generation == 0)
            {
                Some("probing")
            } else if share >= o.concurrency {
                Some("grant_busy")
            } else if share.max(o.router_active) >= o.share_limit {
                Some("share_busy")
            } else if total >= max {
                Some("account_busy")
            } else {
                None
            };
            let reason = pause
                .map(|g| g.reason.clone())
                .or_else(|| full.map(str::to_owned));
            Ok(Load {
                until,
                busy: full.is_some(),
                reason,
                blocked: row.get(6)?,
                in_flight,
                total,
                capacity: (max < i64::MAX).then_some(max),
                turn: row.get(4)?,
                share_turn: row.get(5)?,
                pressure,
                quality: row.get(9)?,
                refused: circuits[1].failures > 1 && circuits[1].reason == "account_refused",
                circuits,
            })
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    if loads.len() != offers.len() {
        return Err(inactive());
    }
    Ok(loads)
}
