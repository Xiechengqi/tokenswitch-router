//! Free Share protection lives on the Router, independent of Client descriptor sync.
use crate::{
    db::{Connection, OptionalExtension, TransactionBehavior, params},
    error::AppError,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

fn db(e: crate::db::Error) -> AppError {
    AppError::Internal(format!("Free Share protection: {e}"))
}
fn invalid() -> AppError {
    AppError::BadRequest("Invalid Free Share policy or user".into())
}
const HOUR: i64 = 3_600_000;
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Off,
    Observe,
    Block,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Policy {
    enabled: bool,
    exempt_grants: bool,
    moderation: Mode,
    strikes: i64,
    zero: Mode,
    consecutive: i64,
    min_input: i64,
    min_total: i64,
    hours: i64,
    low: Mode,
    percent: i64,
    samples: i64,
    rate: Mode,
    rpm: i64,
    volume: Mode,
    hourly_tokens: i64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            exempt_grants: true,
            moderation: Mode::Block,
            strikes: 1,
            zero: Mode::Block,
            consecutive: 10,
            min_input: 4096,
            min_total: 100000,
            hours: 1,
            low: Mode::Observe,
            percent: 60,
            samples: 30,
            rate: Mode::Observe,
            rpm: 60,
            volume: Mode::Off,
            hourly_tokens: 1_000_000,
        }
    }
}
impl Policy {
    fn validate(&self) -> Result<(), AppError> {
        for (n, min, max) in [
            (self.strikes, 1, 100),
            (self.consecutive, 10, 1000),
            (self.min_input, 4096, 1000000),
            (self.min_total, 100000, 1000000000),
            (self.hours, 1, 24),
            (self.percent, 1, 99),
            (self.samples, 30, 10000),
            (self.rpm, 10, 10000),
            (self.hourly_tokens, 100000, 1000000000),
        ] {
            if !(min..=max).contains(&n) {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Change {
    Block { email: String, note: String },
    Release { id: String },
    Policy { policy: Policy, revision: i64 },
    Preview { policy: Policy },
}

pub(crate) fn denied() -> AppError {
    AppError::coded_forbidden(
        "share_user_blacklisted",
        "Your access to this Share has been restricted.",
        json!({}),
    )
}
pub(crate) fn blocked(c: &Connection, s: &str, email: &str) -> Result<bool, AppError> {
    c.query_row("SELECT EXISTS(SELECT 1 FROM share_user_blocks b JOIN users u ON u.id=b.user_id JOIN shares s INDEXED BY shares_request_meta
             ON s.share_id=b.share_id WHERE b.share_id=?1 AND u.email_normalized=lower(?2) AND
             b.released_ms IS NULL AND s.free_access=1 AND lower(s.owner_email)<>u.email_normalized)",params![s,email],|r|r.get(0)).map_err(db)
}
pub(crate) fn denied_shares(
    c: &Connection,
    email: Option<&str>,
) -> Result<HashSet<String>, AppError> {
    let Some(email) = email else {
        return Ok(HashSet::new());
    };
    c.prepare(
        "SELECT b.share_id FROM share_user_blocks b JOIN users u ON u.id=b.user_id JOIN shares s ON
             s.share_id=b.share_id WHERE u.email_normalized=lower(?1) AND b.released_ms IS NULL AND
             s.free_access=1 AND lower(s.owner_email)<>u.email_normalized",
    )
    .map_err(db)?
    .query_map(params![email], |r| r.get(0))
    .map_err(db)?
    .collect::<crate::db::Result<_>>()
    .map_err(db)
}

struct Settings {
    owner: String,
    policy: Policy,
    revision: i64,
    since: i64,
    grants: BTreeMap<String, crate::models::ShareUserGrant>,
}
fn settings(c: &Connection, s: &str, actor: Option<&str>) -> Result<Settings, AppError> {
    let (owner, raw, revision, since, grants) = c
        .query_row(
            "SELECT coalesce(s.owner_email,''),p.policy,coalesce(p.revision,0),
                coalesce(p.since_ms,0),s.user_grants_json
         FROM shares s LEFT JOIN share_protection p USING(share_id)
         WHERE s.share_id=?1 AND s.free_access=1",
            params![s],
            |r| {
                let owner: String = r.get(0)?;
                let policy: Option<String> = r.get(1)?;
                Ok((
                    owner,
                    policy,
                    r.get(2)?,
                    r.get(3)?,
                    super::parse_share_user_grants(r.get(4)?)?,
                ))
            },
        )
        .optional()
        .map_err(db)?
        .ok_or_else(|| AppError::NotFound("Free Share unavailable".into()))?;
    if actor.is_some_and(|a| !owner.eq_ignore_ascii_case(a)) {
        return Err(AppError::Forbidden("Share owner required".into()));
    }
    let policy = raw
        .map(|v| serde_json::from_str(&v))
        .transpose()
        .map_err(|e| AppError::Internal(e.to_string()))?
        .unwrap_or_default();
    Ok(Settings {
        owner,
        policy,
        revision,
        since,
        grants,
    })
}
impl Settings {
    fn exempt(&self, email: &str, now: i64) -> bool {
        self.owner.eq_ignore_ascii_case(email)
            || self.policy.exempt_grants
                && crate::share_account_identity::active_share_grant(&self.grants, email, now)
                    .is_some()
    }
}
fn event(
    c: &Connection,
    s: &str,
    user: Option<&str>,
    kind: &str,
    detail: &Value,
    now: i64,
) -> Result<(), AppError> {
    c.execute(
        "INSERT INTO share_protection_events(share_id,user_id,kind,detail,created_ms)
             VALUES(?1,?2,?3,?4,?5)",
        params![s, user, kind, detail.to_string(), now],
    )
    .map_err(db)?;
    Ok(())
}
fn block(
    c: &Connection,
    s: &str,
    user: &str,
    reason: &str,
    note: &str,
    evidence: &Value,
    now: i64,
) -> Result<(), AppError> {
    let changed = c
        .execute(
            "INSERT INTO share_user_blocks(id,share_id,user_id,reason,note,evidence,created_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT DO NOTHING",
            params![
                uuid::Uuid::new_v4().to_string(),
                s,
                user,
                reason,
                note,
                evidence.to_string(),
                now
            ],
        )
        .map_err(db)?;
    if changed > 0 {
        event(c, s, Some(user), "block", &json!({"reason":reason}), now)?;
    }
    Ok(())
}
pub(crate) fn change(
    c: &Connection,
    s: &str,
    owner: &str,
    change: Change,
) -> Result<Value, AppError> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    let mut cfg = settings(&tx, s, Some(owner))?;
    let now = Utc::now().timestamp_millis();
    match change {
        Change::Block { email, note } => {
            let email = email.trim().to_lowercase();
            if email.eq_ignore_ascii_case(owner) || note.chars().count() > 256 {
                return Err(invalid());
            }
            let uid: String = tx
                .query_row(
                    "SELECT id FROM users WHERE email_normalized=?1",
                    params![email],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db)?
                .ok_or_else(invalid)?;
            block(&tx, s, &uid, "manual", note.trim(), &json!({}), now)?;
        }
        Change::Release { id } => {
            let uid:String=tx.query_row("SELECT user_id FROM share_user_blocks WHERE share_id=?1 AND id=?2 AND released_ms IS NULL",params![s,id],|r|r.get(0)).optional().map_err(db)?.ok_or_else(||AppError::Conflict("Block already released".into()))?;
            tx.execute(
                "UPDATE share_user_blocks SET released_ms=?1 WHERE id=?2 AND share_id=?3",
                params![now, id, s],
            )
            .map_err(db)?;
            event(&tx, s, Some(&uid), "release", &json!({}), now)?;
        }
        Change::Policy { policy, revision } => {
            policy.validate()?;
            if revision != cfg.revision {
                return Err(AppError::Conflict(
                    "Policy changed. Refresh before saving.".into(),
                ));
            }
            let raw = json!(policy);
            tx.execute("INSERT INTO share_protection(share_id,policy,revision,since_ms,enabled)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(share_id) DO UPDATE SET
             policy=excluded.policy,revision=excluded.revision,since_ms=excluded.since_ms,enabled=excluded.enabled,dirty=0",params![s,raw.to_string(),revision+1,now,i64::from(policy.enabled)]).map_err(db)?;
            event(&tx, s, None, "policy", &raw, now)?;
        }
        Change::Preview { policy } => {
            policy.validate()?;
            cfg.policy = policy;
            cfg.since = now - 24 * HOUR;
            let result = evaluate(&tx, s, &cfg, now, true)?;
            tx.commit().map_err(db)?;
            return Ok(result);
        }
    }
    tx.commit().map_err(db)?;
    Ok(json!({"ok":true}))
}

pub(crate) fn read(
    c: &Connection,
    s: &str,
    actor: Option<&str>,
    days: i64,
) -> Result<Value, AppError> {
    let tx = c.transaction().map_err(db)?;
    let c = &*tx;
    let cfg = settings(c, s, actor)?;
    let manage = actor.is_some();
    let mut stmt = c
        .prepare(
            "SELECT CASE WHEN ?2 THEN b.id END,u.email_normalized,b.reason,
                CASE WHEN ?2 THEN b.note END,b.evidence,b.created_ms,b.released_ms,b.review
         FROM share_user_blocks b JOIN users u ON u.id=b.user_id
         WHERE b.share_id=?1 AND (b.released_ms IS NULL OR ?2=1)
         ORDER BY b.created_ms DESC",
        )
        .map_err(db)?;
    let rows = stmt
        .query_map(params![s, i64::from(manage)], |r| {
            let review: bool = r.get(7)?;
            let reason: String = if review { "review".into() } else { r.get(2)? };
            let mut row = json!({
                "email":r.get::<_,String>(1)?,
                "reason":reason,
                "created":r.get::<_,i64>(5)?
            });
            // Public fields are explicitly selected. Never serialize arbitrary audit evidence.
            if !review || manage {
                let evidence: Value =
                    serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
                for k in ["requests", "input", "read", "tokens"] {
                    if let Some(n) = evidence[k].as_i64() {
                        row[k] = json!(n)
                    }
                }
            }
            if manage {
                row["id"] = json!(r.get::<_, String>(0)?);
                row["note"] = json!(r.get::<_, String>(3)?);
                row["released"] = json!(r.get::<_, Option<i64>>(6)?);
            }
            Ok(row)
        })
        .map_err(db)?
        .collect::<crate::db::Result<Vec<_>>>()
        .map_err(db)?;
    let mut result = json!({"policy":cfg.policy,"blocks":rows});
    if manage {
        result["revision"] = json!(cfg.revision);
        let now = Utc::now().timestamp_millis();
        let start = now - 24 * HOUR * days;
        let mut stmt=c.prepare(
            "WITH hits AS (
                SELECT user_id,count(*) AS n FROM request_moderation_events
                WHERE share_id=?1 AND counted=1 AND revoked_ms IS NULL AND created_ms>=?2 GROUP BY user_id
             ), usage AS (
                SELECT lower(trim(user_email)) AS email,count(*) AS requests,sum(input_tokens) AS input,
                    sum(CASE WHEN cache_usage_observed=1 AND usage_estimated=0 AND usage_state='observed'
                        THEN cache_read_tokens ELSE 0 END) AS hits,
                    sum(CASE WHEN cache_usage_observed=1 AND usage_estimated=0 AND usage_state='observed'
                        THEN input_tokens+cache_read_tokens ELSE 0 END) AS total,max(created_at) AS last
                FROM share_request_logs WHERE share_id=?1 AND is_health_check=0 AND created_at>=?3
                GROUP BY lower(trim(user_email))
             ), subjects AS (
                SELECT u.id FROM usage l JOIN users u ON u.email_normalized=l.email
                UNION SELECT user_id FROM hits
             )
             SELECT u.email_normalized,l.requests,l.input,l.hits,l.total,h.n,l.last
             FROM subjects a JOIN users u ON u.id=a.id LEFT JOIN usage l ON l.email=u.email_normalized
             LEFT JOIN hits h ON h.user_id=u.id WHERE u.email_normalized<>lower(?4)
             ORDER BY l.last DESC").map_err(db)?;
        let users = stmt
            .query_map(params![s, start, start / 1000, cfg.owner], |r| {
                let n = |i| r.get::<_, Option<i64>>(i).map(|v| v.unwrap_or_default());
                Ok(json!({
                    "email":r.get::<_,String>(0)?,"requests":n(1)?,"input":n(2)?,
                    "read":n(3)?,"total":n(4)?,"strikes":n(5)?,"last":n(6)?
                }))
            })
            .map_err(db)?
            .collect::<crate::db::Result<Vec<_>>>()
            .map_err(db)?;
        result["users"] = json!(users);
        let mut stmt=c.prepare(
            "SELECT u.email_normalized,e.kind,e.detail,e.created_ms FROM share_protection_events e
             LEFT JOIN users u ON u.id=e.user_id WHERE e.share_id=?1 ORDER BY e.id DESC LIMIT 100"
        ).map_err(db)?;
        let events = stmt
            .query_map(params![s], |r| {
                let detail =
                    serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or_default();
                Ok(json!({
                    "email":r.get::<_,Option<String>>(0)?,"kind":r.get::<_,String>(1)?,
                    "detail":detail,"created":r.get::<_,i64>(3)?
                }))
            })
            .map_err(db)?
            .collect::<crate::db::Result<Vec<_>>>()
            .map_err(db)?;
        result["events"] = json!(events);
    }
    drop(stmt);
    tx.commit().map_err(db)?;
    Ok(result)
}

fn moderation(
    c: &Connection,
    s: &str,
    user: &str,
    since: i64,
    now: i64,
) -> Result<Value, AppError> {
    let from = since.max(now - 24 * HOUR);
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM request_moderation_events WHERE share_id=?1 AND user_id=?2 AND
             counted=1 AND revoked_ms IS NULL AND created_ms>?3 AND created_ms<=?4",
            params![s, user, from, now],
            |r| r.get(0),
        )
        .map_err(db)?;
    Ok(json!({"requests":n,"fromMs":from}))
}
// Called within the moderation writer transaction, after its own deduplication.
pub(crate) fn on_strike(c: &Connection, s: &str, user: &str) -> Result<(), AppError> {
    let now = Utc::now().timestamp_millis();
    let account=c.query_row("SELECT u.email_normalized,max(p.since_ms,coalesce((SELECT max(released_ms) FROM
             share_user_blocks WHERE share_id=?1 AND user_id=?2),0)) FROM share_protection p JOIN shares
             sh USING(share_id) JOIN users u ON u.id=?2 WHERE p.share_id=?1 AND p.enabled=1 AND
             sh.free_access=1",params![s,user],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))).optional().map_err(db)?;
    let Some((email, since)) = account else {
        return Ok(());
    };
    let cfg = settings(c, s, None)?;
    let mode = cfg.policy.moderation;
    if mode == Mode::Off || cfg.exempt(&email, now) || blocked(c, s, &email)? {
        return Ok(());
    }
    let data = moderation(c, s, user, since, now)?;
    if data["requests"].as_i64().unwrap_or(0) >= cfg.policy.strikes {
        if mode == Mode::Block {
            block(c, s, user, "moderation", "", &data, now)?
        } else {
            event(c, s, Some(user), "moderation", &data, now)?
        }
    }
    Ok(())
}

#[derive(Default)]
struct Cache {
    count: i64,
    input: i64,
    read: i64,
    zeros: i64,
    zero_input: i64,
    last: i64,
}
impl Cache {
    fn add(&mut self, input: i64, read: i64, time: i64, p: &Policy) {
        self.count += 1;
        self.input += input;
        self.read += read;
        self.last = time;
        if read > 0 {
            self.zeros = 0;
            self.zero_input = 0;
        } else if input >= p.min_input {
            self.zeros += 1;
            self.zero_input += input
        }
    }
}
#[derive(Default)]
struct Activity {
    uid: String,
    email: String,
    strikes: i64,
    from: i64,
    groups: BTreeMap<(String, String, String), Cache>,
    minutes: BTreeMap<i64, i64>,
    tokens: i64,
    last: i64,
}
type Finding = (&'static str, Mode, Value);

fn findings(
    a: &Activity,
    p: &Policy,
    peers: &HashMap<(String, String, String), HashSet<String>>,
) -> Vec<Finding> {
    let mut items = Vec::new();
    for (key, g) in &a.groups {
        // Require another account to demonstrate actual reuse on this provider/model.
        let healthy = peers
            .get(key)
            .is_some_and(|users| users.iter().any(|u| u != &a.uid));
        let mode = |m| {
            if !healthy && m == Mode::Block {
                Mode::Observe
            } else {
                m
            }
        };
        if g.zeros >= p.consecutive && g.zero_input >= p.min_total {
            items.push(("zero",mode(p.zero),json!({"requests":g.zeros,"input":g.zero_input,"read":0,"last":g.last,"verified":healthy})));
        }
        if g.count >= p.samples
            && g.input + g.read >= p.min_total
            && g.read * 100 < (g.input + g.read) * p.percent
        {
            items.push(("low",mode(p.low),json!({"requests":g.count,"input":g.input,"read":g.read,"last":g.last,"verified":healthy})));
        }
    }
    if let Some((_, n)) = a.minutes.iter().find(|(m, n)| {
        **n > p.rpm && (1..=2).all(|i| a.minutes.get(&(**m - i)).is_some_and(|v| *v > p.rpm))
    }) {
        items.push(("rate", p.rate, json!({"requests":n,"last":a.last})));
    }
    if a.tokens >= p.hourly_tokens {
        items.push(("volume", p.volume, json!({"tokens":a.tokens,"last":a.last})))
    }
    items
}

// Rebuild only dirty Shares from canonical, revision-deduplicated logs. A bounded
// scan avoids permanent decisions from incomplete windows under heavy traffic.
fn evaluate(
    c: &Connection,
    s: &str,
    cfg: &Settings,
    now: i64,
    preview: bool,
) -> Result<Value, AppError> {
    let p = &cfg.policy;
    let mut activity = BTreeMap::<String, Activity>::new();
    let mut peers = HashMap::<_, HashSet<String>>::new();
    let start = cfg.since.max(now - 24 * HOUR);
    let mut q=c.prepare("SELECT l.created_at,u.id,u.email_normalized,l.provider_id,l.app_type,
                coalesce(nullif(l.actual_model,''),l.model),l.input_tokens,l.cache_read_tokens,
                l.output_tokens+l.cache_creation_tokens,l.cache_usage_observed,coalesce(b.released,0)
             FROM share_request_logs l JOIN users u ON u.email_normalized=lower(trim(l.user_email))
             LEFT JOIN (SELECT user_id,max(released_ms) released FROM share_user_blocks WHERE share_id=?1
             GROUP BY user_id) b ON b.user_id=u.id
             WHERE l.share_id=?1 AND l.created_at>?2 AND l.created_at<=?3 AND l.is_health_check=0 AND
             l.request_kind='text'
             AND l.status_code BETWEEN 200 AND 299 AND l.usage_state='observed' AND l.usage_estimated=0
             AND ((l.stream_status IS NULL AND l.is_streaming=0) OR l.stream_status='completed')
             ORDER BY l.created_at,l.request_id LIMIT 50001").map_err(db)?;
    let rows = q
        .query_map(params![s, start / 1000, now / 1000], |r| {
            Ok((
                r.get::<_, i64>(0)? * 1000,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                (
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ),
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, bool>(9)?,
                r.get::<_, i64>(10)?,
            ))
        })
        .map_err(db)?;
    for (index, row) in rows.enumerate() {
        if index >= 50000 {
            if !preview {
                event(c, s, None, "overflow", &json!({}), now)?
            }
            return Ok(json!({"overflow":true,"wouldBlock":0,"observed":0}));
        }
        let (time, uid, email, key, input, read, other, observed, released) = row.map_err(db)?;
        if time <= released || input < 0 || read < 0 || other < 0 {
            continue;
        }
        let a = activity.entry(uid.clone()).or_insert_with(|| Activity {
            uid: uid.clone(),
            email,
            ..Default::default()
        });
        a.last = time;
        if time > now - HOUR {
            a.tokens += input + read + other;
            *a.minutes.entry(time / 60000).or_default() += 1;
        }
        if !observed || input + read == 0 || key.0.trim().is_empty() || key.2.trim().is_empty() {
            continue;
        }
        if time > now - HOUR && read > 0 {
            peers.entry(key.clone()).or_default().insert(uid);
        }
        let group = a.groups.entry(key).or_default();
        group.add(input, read, time, p);
        if time <= now - p.hours * HOUR {
            group.zeros = 0;
            group.zero_input = 0
        }
    }
    drop(q);
    if p.moderation != Mode::Off {
        let mut stmt = c
            .prepare(
                "SELECT u.id,u.email_normalized,count(*),max(?2,coalesce(b.released,0))
             FROM request_moderation_events e JOIN users u ON u.id=e.user_id
             LEFT JOIN (SELECT user_id,max(released_ms) released FROM share_user_blocks
             WHERE share_id=?1 GROUP BY user_id) b ON b.user_id=u.id
             WHERE e.share_id=?1 AND e.counted=1 AND e.revoked_ms IS NULL
             AND e.created_ms>max(?2,coalesce(b.released,0)) AND e.created_ms<=?3
             GROUP BY u.id,u.email_normalized,b.released",
            )
            .map_err(db)?;
        for row in stmt
            .query_map(params![s, start, now], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(db)?
        {
            let (uid, email, strikes, from) = row.map_err(db)?;
            let a = activity.entry(uid.clone()).or_insert_with(|| Activity {
                uid,
                email,
                ..Default::default()
            });
            a.strikes = strikes;
            a.from = from;
        }
    }
    let blocked = c
        .prepare("SELECT user_id FROM share_user_blocks WHERE share_id=?1 AND released_ms IS NULL")
        .map_err(db)?
        .query_map(params![s], |r| r.get(0))
        .map_err(db)?
        .collect::<crate::db::Result<HashSet<String>>>()
        .map_err(db)?;
    let mut actions = Vec::new();
    for a in activity.values() {
        if cfg.exempt(&a.email, now) || blocked.contains(&a.uid) {
            continue;
        }
        let mut hits = findings(a, p, &peers);
        if a.strikes >= p.strikes {
            hits.insert(
                0,
                (
                    "moderation",
                    p.moderation,
                    json!({"requests":a.strikes,"fromMs":a.from}),
                ),
            );
        }
        hits.retain(|(_, mode, _)| *mode != Mode::Off);
        hits.sort_by_key(|(_, mode, _)| *mode != Mode::Block);
        if let Some(hit) = hits.into_iter().next() {
            actions.push((&a.uid, hit));
        }
    }
    let count = actions
        .iter()
        .filter(|(_, (_, m, _))| *m == Mode::Block)
        .count();
    let paused = count >= 5 && count * 2 >= activity.len();
    if !preview {
        for (uid, (reason, mode, data)) in &actions {
            if *mode == Mode::Block && !paused {
                block(c, s, uid, reason, "", data, now)?
            } else {
                let kind = if paused && *mode == Mode::Block {
                    "review"
                } else {
                    reason
                };
                let recent:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM share_protection_events WHERE share_id=?1 AND user_id=?2 AND
             kind=?3 AND created_ms>?4)",params![s,uid,kind,now-HOUR],|r|r.get(0)).map_err(db)?;
                if !recent {
                    event(c, s, Some(uid), kind, data, now)?
                }
            }
        }
    }
    Ok(json!({"wouldBlock":count,"observed":actions.len()-count,"paused":paused}))
}
pub(super) fn process(c: &Connection) -> Result<bool, AppError> {
    let now = Utc::now().timestamp_millis();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db)?;
    let id = tx
        .query_row(
            "SELECT share_id FROM share_protection JOIN shares USING(share_id) WHERE enabled=1 AND
             dirty=1 AND free_access=1 AND checked_ms<?1 ORDER BY checked_ms LIMIT 1",
            params![now - 300000],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(db)?;
    let Some(id) = id else {
        tx.commit().map_err(db)?;
        return Ok(false);
    };
    let cfg = settings(&tx, &id, None)?;
    evaluate(&tx, &id, &cfg, now, false)?;
    tx.execute(
        "UPDATE share_protection SET dirty=0,checked_ms=?1 WHERE share_id=?2",
        params![now, id],
    )
    .map_err(db)?;
    tx.commit().map_err(db)?;
    Ok(true)
}
pub(crate) async fn run(store: super::AppStore) -> anyhow::Result<()> {
    loop {
        let result = {
            let c = store.conn.lock().await;
            process(&c)
        };
        match result {
            Ok(true) => {
                tokio::task::yield_now().await;
                continue;
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(%e,"Free Share evaluation failed"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_permanent_zero_cache_decision_without_a_peer_hit_in_the_same_group() {
        let p = Policy::default();
        let mut a = Activity {
            uid: "alice".into(),
            ..Default::default()
        };
        let key = ("provider".into(), "codex".into(), "model".into());
        let mut peers = HashMap::new();
        for _ in 0..9 {
            a.groups
                .entry(key.clone())
                .or_default()
                .add(10000, 0, 1, &p)
        }
        assert!(findings(&a, &p, &peers).is_empty());
        a.groups.get_mut(&key).unwrap().add(10000, 0, 1, &p);
        assert_eq!(findings(&a, &p, &peers)[0].1, Mode::Observe);
        peers.insert(key.clone(), HashSet::from(["alice".to_string()]));
        assert_eq!(findings(&a, &p, &peers)[0].1, Mode::Observe);
        peers.get_mut(&key).unwrap().insert("bob".into());
        assert_eq!(findings(&a, &p, &peers)[0].1, Mode::Block);
        a.groups.get_mut(&key).unwrap().add(1, 1, 2, &p);
        assert!(findings(&a, &p, &peers).is_empty());
    }

    #[test]
    fn high_frequency_needs_three_adjacent_minutes_and_low_cache_is_token_weighted() {
        let p = Policy::default();
        let mut a = Activity::default();
        a.minutes = BTreeMap::from([(1, 61), (2, 61), (4, 61)]);
        assert!(findings(&a, &p, &HashMap::new()).is_empty());
        a.minutes.insert(3, 61);
        assert_eq!(findings(&a, &p, &HashMap::new())[0].0, "rate");
        a.minutes.clear();
        let k = ("p".into(), "app".into(), "model".into());
        let g = a.groups.entry(k.clone()).or_default();
        for _ in 0..29 {
            g.add(1, 99, 0, &p)
        }
        g.add(100000, 1, 1, &p);
        assert_eq!(findings(&a, &p, &HashMap::new())[0].0, "low");
        assert_eq!(findings(&a, &p, &HashMap::new())[0].1, Mode::Observe);
    }
}
