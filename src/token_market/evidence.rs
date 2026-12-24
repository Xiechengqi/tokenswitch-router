//! Append-only billing facts. Wall-clock deadlines apply to receipt admission,
//! never to when a background worker happens to get the database lock.
use super::*;
use crate::share_value_pricing::ValueTokens;
use billing::Outcome;
use scheduler::{Attempt, Effect};

pub(super) const STOP_LIMIT: i64 = 864_000;
/// The longest a finished answer waits for usage nobody has confirmed.
const HARD_MS: i64 = 300_000;
pub(super) fn create(c: &Connection, id: &str, strict: bool) -> Result<()> {
    c.execute("INSERT INTO token_market_contracts(order_id,version,wait_ms,stop_limit) VALUES(?1,?2,2000,?3)",params![id,if strict{2}else{1},STOP_LIMIT])?;
    Ok(())
}
/// Shadow comparison changes only the ordinary usage algorithm. Every
/// newly created order gets the same published stop ceiling.
pub(super) fn stop_v2(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_contracts WHERE order_id=?1)",
        params![id],
        |r| r.get(0),
    )?)
}
pub(super) fn strict(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT version=2 FROM token_market_contracts WHERE order_id=?1",
        params![id],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(false))
}

/// Partial observations can disprove a proposed price, even when they
/// cannot establish a price by themselves. Never materialize omitted zeros.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub(super) struct Fields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fresh: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    read: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    write: Option<u64>,
}
impl Fields {
    pub(super) fn terminal(u: &Value) -> Self {
        Self {
            total: u["input_tokens"].as_u64(),
            fresh: None,
            output: u["output_tokens"].as_u64(),
            read: u["input_tokens_details"]["cached_tokens"].as_u64(),
            write: u["input_tokens_details"]["cache_write_tokens"].as_u64(),
        }
    }
    fn empty(&self) -> bool {
        self == &Self::default()
    }
    fn merge(&mut self, f: &Self) -> bool {
        fn agree(a: &mut Option<u64>, b: Option<u64>) -> bool {
            if a.is_none() {
                *a = b;
            }
            b.is_none() || *a == b
        }
        agree(&mut self.total, f.total)
            && agree(&mut self.fresh, f.fresh)
            && agree(&mut self.output, f.output)
            && agree(&mut self.read, f.read)
            && agree(&mut self.write, f.write)
    }
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Fact {
    state: String,
    tokens: Option<ValueTokens>,
    read: bool,
    truncated: bool,
    #[serde(default, skip_serializing_if = "Fields::empty")]
    fields: Fields,
}
pub(super) fn standard(t: Option<&str>) -> bool {
    matches!(t, None | Some("" | "default" | "standard" | "auto"))
}
fn append(c: &Connection, a: &str, src: &str, rev: i64, f: &Fact, at: i64) -> Result<bool> {
    Ok(c.execute("INSERT INTO token_market_evidence(attempt,source,revision,observed_ms,facts) VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",params![a,src,rev,at,encode(f)?])?>0)
}

/// Called before the ordinary log upsert, including authenticated backfills.
/// Only billing attributes go into the evidence ledger.
pub(crate) fn record_receipt(
    c: &Connection,
    installation: &str,
    l: &crate::models::ShareRequestLogEntry,
) -> Result<()> {
    if l.is_health_check
        || !l
            .user_email
            .as_deref()
            .is_some_and(|e| e.starts_with("token@"))
    {
        return Ok(());
    }
    let row=c.query_row("SELECT o.id,a.model,o.status,t.version,coalesce(json_extract(a.permit_source,'$.requireReceipt'),0),coalesce(json_extract(a.permit_source,'$.metered'),0) FROM token_market_attempts a
 JOIN token_market_orders o ON o.id=a.order_id AND o.attempt_id=a.id JOIN token_market_contracts t ON t.order_id=o.id
 WHERE a.id=?1 AND a.share_id=?2 AND json_extract(a.binding,'$.installation')=?3
 AND json_extract(a.binding,'$.provider')=?4 AND json_extract(a.binding,'$.email')=?5 AND a.model=?6
 AND json_extract(a.binding,'$.app')=?7 AND coalesce(json_extract(a.binding,'$.api'),'responses')=o.api
 AND (json_extract(a.binding,'$.api') IS NULL OR ?8=CASE o.api WHEN 'chat' THEN 'chat_completions' WHEN 'gemini' THEN 'gemini_generate_content' ELSE o.api END)",
 params![l.request_id,l.share_id,installation,l.provider_id,l.user_email,l.request_model,l.app_type,l.operation],
 |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,bool>(4)?,r.get::<_,bool>(5)?))).optional()?;
    let Some((id, model, status, version, require_receipt, metered)) = row else {
        // Never attach a mismatched report to someone else's order. Count it
        // separately only when it references a known market attempt.
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=?1)",
            params![l.request_id],
            |r| r.get::<_, bool>(0),
        )? {
            audit(
                c,
                "router",
                "rejected_receipt",
                &hash(&l.request_id),
                json!({"cause":"binding_or_attempt_mismatch"}),
                now(),
            )?;
        }
        return Ok(());
    };
    let split = match (l.cache_creation_5m_tokens, l.cache_creation_1h_tokens) {
        (None, None) => Some((0, 0, l.cache_creation_tokens)),
        (Some(x), Some(y)) if x.checked_add(y) == Some(l.cache_creation_tokens) => Some((x, y, 0)),
        _ => None,
    };
    let stream = l.stream_status.as_deref();
    let end = l.service_terminal.as_ref().map(|e| e.outcome.as_str());
    let truncated = stream == Some("incomplete") || end == Some("interrupted");
    let wrong = !standard(l.effective_service_tier.as_deref())
        || (!l.actual_model.is_empty() && !delivery::same_model(&l.actual_model, &model))
        || !(200..300).contains(&l.status_code)
        || end.is_some_and(|s| !matches!(s, "success" | "interrupted"))
        || (l.is_streaming
            && stream.is_some_and(|s| {
                !matches!(
                    s,
                    "completed" | "success" | "response.completed" | "incomplete"
                )
            }));
    let state = if l.usage_state == "pending" {
        "pending"
    } else if metered && !wrong {
        // The Router's own count stands. There is no figure to compare.
        "missing"
    } else if wrong || split.is_none() || (l.usage_state == "interrupted" && !truncated) {
        "conflict"
    } else if l.market_observed.is_none_or(|m| m & 3 != 3 || m & !15 != 0)
        || l.usage_estimated
        || (require_receipt && l.actual_model.is_empty())
        || l.usage_state != "observed"
        || (l.is_streaming && stream.is_none())
    {
        "missing"
    } else {
        "observed"
    };
    let tokens = split
        .filter(|_| state == "observed")
        .map(|(five, hour, unknown)| ValueTokens {
            fresh_input: l.input_tokens.into(),
            output: l.output_tokens.into(),
            cache_read: l.cache_read_tokens.into(),
            cache_write5m: five.into(),
            cache_write1h: hour.into(),
            cache_write_unknown: unknown.into(),
        });
    // An aggregate cache flag with writes alone cannot prove zero reads.
    let mask = l.market_observed.unwrap_or_default();
    let read = mask & 4 != 0;
    let fields = if state == "missing"
        && !metered
        && !l.usage_estimated
        && l.usage_state == "observed"
        && mask & !15 == 0
    {
        Fields {
            total: None,
            fresh: (mask & 1 != 0).then_some(l.input_tokens.into()),
            output: (mask & 2 != 0).then_some(l.output_tokens.into()),
            read: read.then_some(l.cache_read_tokens.into()),
            write: (mask & 8 != 0).then_some(l.cache_creation_tokens.into()),
        }
    } else {
        Fields::default()
    };
    let fact = Fact {
        state: state.into(),
        fields,
        tokens,
        read,
        truncated,
    };
    let mut ts = now();
    if status == "success" && version == 2 {
        // Even a backwards clock step cannot retroactively move a new
        // receipt into a decision already closed in an earlier transaction.
        let cutoff:Option<i64>=c.query_row("SELECT json_extract(decision_json,'$.cutoffMs') FROM token_market_contracts WHERE order_id=?1",params![id],|r|r.get(0))?;
        ts = ts.max(cutoff.unwrap_or_default());
    }
    if append(
        c,
        &l.request_id,
        "client",
        i64::try_from(l.usage_revision).unwrap_or(i64::MAX),
        &fact,
        ts,
    )? && status == "success"
        && version == 2
    {
        late(c, &id, ts)?;
    } else if status == "awaiting_usage" && matches!(fact.state.as_str(), "observed" | "conflict") {
        // Settle on arrival. Only an order still waiting for this has a
        // later deadline; the cutoff is exclusive, so it follows the fact.
        c.execute(
            "UPDATE token_market_contracts SET due_ms=max(delivered_ms+wait_ms,?2+1)
             WHERE order_id=?1 AND due_ms>max(delivered_ms+wait_ms,?2+1)",
            params![id, ts],
        )?;
    }
    Ok(())
}

fn terminal(obs: &delivery::Observer, model: &str) -> Result<Fact> {
    let invalid = !obs.matches_execution(model);
    Ok(Fact {
        state: if invalid {
            "conflict"
        } else if !obs.usable {
            "empty"
        } else {
            "observed"
        }
        .into(),
        fields: if obs.evidence().ok().flatten().is_none() {
            obs.reported.clone()
        } else {
            Fields::default()
        },
        tokens: obs.evidence().ok().flatten(),
        read: obs.observed_read,
        truncated: obs.truncated,
    })
}

pub(super) fn deliver(
    c: &Connection,
    a: &Attempt,
    obs: &delivery::Observer,
    ts: i64,
) -> Result<bool> {
    let Some((version, wait)) = c
        .query_row(
            "SELECT version,wait_ms FROM token_market_contracts WHERE order_id=?1",
            params![a.order],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?
    else {
        return Ok(false);
    };
    let mut fact = terminal(obs, &a.model)?;
    let metered: bool = c.query_row(
        "SELECT coalesce(json_extract(permit_source,'$.metered'),0) FROM token_market_attempts WHERE id=?1",
        params![a.id],
        |r| r.get(0),
    )?;
    if metered {
        let bounds = billing::bounds_tx(c, &a.order)?;
        fact.fields = Fields::default();
        fact.tokens = Some(bounds.estimate(obs.output_estimate()));
        fact.read = true;
    }
    append(c, &a.id, "terminal", 0, &fact, ts)?;
    // The Client's record can arrive before the stream ends.
    let known = decide(c, &a.order, i64::MAX)?.tokens.is_some();
    let deadline = ts
        + if known || fact.state != "observed" {
            wait
        } else {
            HARD_MS
        };
    c.execute("UPDATE token_market_contracts SET delivered_ms=?2,due_ms=?3,session_json=?4 WHERE order_id=?1",params![a.order,ts,deadline,scheduler::pending_session(a)?])?;
    if version != 2 {
        return Ok(false);
    }
    // Release capacity, retaining the generation fence on any half-open probe.
    c.execute("UPDATE token_market_attempts SET finished_ms=?2,effect='verifying',result=?3,http_status=200 WHERE id=?1 AND finished_ms IS NULL",
 params![a.id,ts,if obs.truncated{"truncated"}else{"completed"}])?;
    Ok(true)
}

#[derive(Default)]
struct Decision {
    fields: Fields,
    tokens: Option<ValueTokens>,
    read: bool,
    source: &'static str,
    conflict: bool,
    pending: bool,
    empty: bool,
    truncated: bool,
    revision: Option<i64>,
    requires_receipt: bool,
    receipt_observed: bool,
}
impl Decision {
    fn merge(&mut self, f: &Fact) {
        if f.state == "conflict" || (f.truncated && !self.truncated) {
            self.conflict = true
        }
        self.conflict |= !self.fields.merge(&f.fields);
        let Some(n) = f.tokens else { return };
        let Some(writes) = n
            .cache_write5m
            .checked_add(n.cache_write1h)
            .and_then(|a| a.checked_add(n.cache_write_unknown))
        else {
            self.conflict = true;
            return;
        };
        let Ok(total) = n.raw_input() else {
            self.conflict = true;
            return;
        };
        self.conflict |= !self.fields.merge(&Fields {
            total: Some(total),
            fresh: f.read.then_some(n.fresh_input),
            output: Some(n.output),
            read: f.read.then_some(n.cache_read),
            write: Some(writes),
        });
        let Some(mut prior) = self.tokens else {
            self.tokens = Some(n);
            self.read = f.read;
            return;
        };
        if prior.cache_write_unknown == 0
            && n.cache_write_unknown == 0
            && (prior.cache_write5m != n.cache_write5m || prior.cache_write1h != n.cache_write1h)
        {
            self.conflict = true;
            return;
        }
        if !self.read && f.read {
            prior.cache_read = n.cache_read;
            prior.fresh_input = n.fresh_input;
            self.read = true
        }
        if prior.cache_write_unknown > 0 && n.cache_write_unknown == 0 {
            prior.cache_write_unknown = 0;
            prior.cache_write5m = n.cache_write5m;
            prior.cache_write1h = n.cache_write1h;
        }
        self.tokens = Some(prior);
    }
    fn missing_receipt(&self) -> bool {
        self.requires_receipt && !self.receipt_observed
    }
    /// An upstream that never mentions cached input had none to report, once
    /// the Client's own record had its chance to say otherwise.
    fn ready(&self) -> bool {
        self.tokens.is_some()
            && !self.conflict
            && !self.empty
            && !self.pending
            && !self.missing_receipt()
    }
}
fn decide(c: &Connection, id: &str, cutoff: i64) -> Result<Decision> {
    let mut d = Decision {
        requires_receipt: c.query_row("SELECT coalesce(json_extract(a.permit_source,'$.requireReceipt'),0) FROM token_market_orders o JOIN token_market_attempts a ON a.id=o.attempt_id WHERE o.id=?1",params![id],|row|row.get(0)).optional()?.unwrap_or(false),
        ..Decision::default()
    };
    let mut q=c.prepare("SELECT e.source,e.revision,e.facts FROM token_market_evidence e JOIN token_market_orders o ON o.attempt_id=e.attempt
 WHERE o.id=?1 AND e.observed_ms<?2 ORDER BY e.source DESC,e.revision DESC,e.facts")?;
    let rows = q.query_map(params![id, cutoff], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut prior = None;
    for row in rows {
        let (source, rev, raw) = row?;
        let f: Fact = decode(&raw)?;
        if source == "terminal" {
            d.source = "terminal";
            d.truncated = f.truncated;
            d.empty = f.state == "empty";
            d.merge(&f);
            continue;
        }
        if prior == Some(rev) {
            d.conflict = true;
        }
        prior = Some(rev);
        if d.revision.is_none() {
            d.pending = f.state == "pending";
            // A converted response can contain synthetic counters. Only the
            // newest independent observation may confirm such a delivery.
            if source == "client" && f.state == "observed" && f.tokens.is_some() {
                d.receipt_observed = true;
            }
            d.revision = Some(rev)
        }
        if matches!(f.state.as_str(), "pending" | "missing") {
            d.conflict |= !d.fields.merge(&f.fields);
            continue;
        }
        if d.source == "terminal" {
            d.source = if d.tokens.is_some() { "both" } else { "client" }
        }
        d.merge(&f);
    }
    Ok(d)
}

pub(super) fn contradiction(c: &Connection, id: &str) -> Result<bool> {
    Ok(decide(c, id, i64::MAX)?.conflict)
}

/// Rebuild the billable observation from the admitted facts. A valid
/// journal alone does not prove that we charged for the right tokens.
pub(super) fn verify_usage(c: &Connection, id: &str, usage: &ValueTokens) -> Result<bool> {
    let row = c
        .query_row(
            "SELECT t.decision_json,t.delivered_ms,t.wait_ms,o.reason,a.usage_revision
        FROM token_market_contracts t JOIN token_market_orders o ON o.id=t.order_id
        JOIN token_market_attempts a ON a.id=o.attempt_id AND a.order_id=o.id
        WHERE t.order_id=?1 AND t.decision_json IS NOT NULL AND t.delivered_ms IS NOT NULL
        AND t.due_ms IS NULL AND t.stop_json IS NULL AND a.dispatched_ms IS NOT NULL",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((raw, start, wait, end, revision)) = row else {
        return Ok(false);
    };
    let stored: Value = decode(&raw)?;
    let Some(cutoff) = stored["cutoffMs"].as_i64() else {
        return Ok(false);
    };
    if !(start.saturating_add(wait)..=start.saturating_add(HARD_MS)).contains(&cutoff) {
        return Ok(false);
    }
    let d = decide(c, id, cutoff)?;
    Ok(d.ready()
        && !d.source.is_empty()
        && d.tokens.as_ref() == Some(usage)
        && stored["usage"] == json!(usage)
        && stored["source"] == d.source
        && stored["revision"] == json!(d.revision)
        && d.revision == revision
        && stored["reason"] == end
        && end
            == if d.truncated {
                "truncated"
            } else {
                "completed"
            })
}

pub(super) fn exception(c: &Connection, id: &str, why: &str, ts: i64) -> Result<()> {
    let changed=c.execute("INSERT INTO token_market_exceptions(order_id,reason,created_ms) VALUES(?1,?2,?3)
 ON CONFLICT(order_id) DO UPDATE SET reason=?2,created_ms=?3,closed_ms=NULL,closed_by=NULL,disposition=NULL
 WHERE reason<>?2",params![id,why,ts])?;
    if changed == 0 {
        return Ok(());
    }
    let payout: Option<String> = c.query_row(
        "SELECT payout FROM token_market_orders WHERE id=?1",
        params![id],
        |r| r.get(0),
    )?;
    let before = review::revision(c, id)?;
    if matches!(payout.as_deref(), Some("pending" | "disputed")) {
        review::restrict(c, id, "router", "evidence", why, ts)?;
    }
    // A new cause behind an existing hold must invalidate stale decisions too.
    if review::revision(c, id)? == before {
        review::bump(c, id)?;
    }
    audit(
        c,
        "router",
        "usage_exception",
        id,
        json!({"reason":why}),
        ts,
    )?;
    review::alert(c, id, json!({"orderId":id,"cause":why}), ts)
}
fn late(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let all = decide(c, id, i64::MAX)?;
    let (raw,terms,carry,paid):(String,String,i64,i64)=c.query_row("SELECT usage_json,terms_json,remainder_before,paid_units FROM token_market_orders WHERE id=?1",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    // A compatible TTL refinement is useful metadata. Protect a possible
    // overcharge if it reprices below the amount actually paid.
    let price: pricing::Terms = decode(&terms)?;
    let changed = all.tokens != Some(decode(&raw)?)
        && all.tokens.is_none_or(|v| {
            price
                .units(&v, carry)
                .ok()
                .is_none_or(|(due, _)| due < paid)
        });
    if all.conflict || all.missing_receipt() || changed {
        exception(c, id, "late_usage_conflict", ts)?;
    }
    Ok(())
}

pub(super) fn settle(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let row=c.query_row("SELECT o.attempt_id,t.due_ms,t.delivered_ms+?3,t.version,o.status FROM token_market_contracts t JOIN token_market_orders o ON o.id=t.order_id
 WHERE t.order_id=?1 AND t.due_ms<=?2",params![id,ts,HARD_MS],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?))).optional()?;
    let Some((a, mut cutoff, hard, v, status)) = row else {
        return Ok(());
    };
    let mut d = decide(c, id, cutoff)?;
    if cutoff < hard
        && (d.pending || (d.revision.is_none() && !d.empty && (d.missing_receipt() || !d.read)))
        && !d.conflict
    {
        if ts < hard {
            c.execute(
                "UPDATE token_market_contracts SET due_ms=?2 WHERE order_id=?1",
                params![id, hard],
            )?;
            return Ok(());
        }
        cutoff = hard;
        d = decide(c, id, hard)?;
    }
    let reason = if d.conflict {
        "conflicting_receipt"
    } else if d.empty {
        "empty_output"
    } else if !d.ready() {
        "missing_usage"
    } else if d.truncated {
        "truncated"
    } else {
        "completed"
    };
    if v == 1 && status == "awaiting_usage" {
        // The legacy transaction must fix its own carry before comparison.
        return Ok(());
    }
    let mut decision = json!({"source":d.source,"revision":d.revision,"cutoffMs":cutoff,"reason":reason,"shadow":v==1,"usage":d.tokens});
    if v == 1 {
        let (price, carry, due): (String, i64, i64) = c.query_row(
            "SELECT terms_json,remainder_before,due_units FROM token_market_orders WHERE id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let terms: pricing::Terms = decode(&price)?;
        let bounds = billing::bounds_tx(c, id)?;
        let projected = d
            .tokens
            .filter(|t| d.ready() && bounds.admit(t))
            .and_then(|t| terms.units(&t, carry).ok())
            .map_or(0, |t| t.0);
        decision["shadowDueUnits"] = json!(projected.to_string());
        decision["deltaUnits"] = json!((projected - due).to_string());
    }
    c.execute(
        "UPDATE token_market_contracts SET due_ms=NULL,decision_json=?2 WHERE order_id=?1",
        params![id, encode(&decision)?],
    )?;
    if v == 1 || status != "awaiting_usage" {
        return Ok(());
    }
    c.execute(
        "UPDATE token_market_attempts SET usage_revision=?2 WHERE id=?1",
        params![a, d.revision],
    )?;
    if let Some(tokens) = d.tokens.filter(|_| d.ready()) {
        worker::complete_tx(c, id, tokens, ts)?
    } else {
        billing::settle_tx(c, id, Outcome::Interrupted(reason), ts)?
    }
    let (success, end): (bool, String) = c.query_row(
        "SELECT status='success',reason FROM token_market_orders WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if success {
        late(c, id, ts)?
    } else if d.conflict {
        exception(c, id, reason, ts)?
    }
    let clear = success
        && !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_exceptions WHERE order_id=?1)",
            params![id],
            |r| r.get::<_, bool>(0),
        )?;
    scheduler::finish_tx(
        c,
        &a,
        if clear {
            Effect::Success
        } else if d.requires_receipt && !d.empty && (d.missing_receipt() || d.conflict) {
            // Don't keep selling a route we cannot settle. Other models,
            // APIs and accounts retain their independent capacity.
            Effect::Model
        } else {
            Effect::Neutral
        },
        &end,
        Some(200),
        0,
        ts,
    )?;
    if clear {
        scheduler::verified_session_tx(c, id, ts)?
    }
    Ok(())
}
