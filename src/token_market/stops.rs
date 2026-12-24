//! Version 2 stops are settled in the same transaction as acceptance.
//! No HTTP header, network error, or subsequent log implies execution.
use super::*;
use crate::share_value_pricing::ValueTokens;
use pricing::Terms;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stop {
    pub basis: String,
    pub limit: i64,
    pub gross: i64,
    pub waived: i64,
    pub estimate: i64,
    pub reference: Option<String>,
    revision: Option<i64>,
    pub tokens: Option<ValueTokens>,
    pub executed: bool,
    long: Option<bool>,
}
fn long(t: &Terms, n: u64) -> bool {
    t.price.long_context_threshold.is_some_and(|v| {
        if t.price.long_context_inclusive {
            n >= v
        } else {
            n > v
        }
    })
}

fn reference(
    c: &Connection,
    id: &str,
    terms: &Terms,
    tier: bool,
    ts: i64,
) -> Result<Option<(String, i64, i64)>> {
    let mut q=c.prepare("SELECT h.id,h.paid_units,h.usage_json,r.revision FROM token_market_orders o JOIN token_market_orders h
 ON h.buyer=o.buyer AND h.key_id=o.key_id AND h.model=o.model AND h.api=o.api AND h.supplier=o.supplier
 AND (h.supplier<>'codex' OR (h.started_ms>=(SELECT started_ms FROM token_market_source_epoch))=(o.started_ms>=(SELECT started_ms FROM token_market_source_epoch)))
 JOIN token_market_contracts v ON v.order_id=h.id AND v.version=2
 JOIN token_market_reviews r ON r.order_id=h.id AND r.valid=1 AND r.blocked IS NULL
 WHERE o.id=?1 AND h.settled_ms BETWEEN ?2 AND ?3 AND h.status='success' AND h.reason='completed'
 AND h.payout IN ('pending','credited') AND h.paid_units=h.due_units AND h.paid_units>0 AND h.seller<>h.buyer
 AND json_extract(h.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')=json_extract(o.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')
 AND NOT EXISTS(SELECT 1 FROM token_market_claims WHERE order_id=h.id AND resolved_ms IS NULL)
 AND NOT EXISTS(SELECT 1 FROM token_market_exceptions WHERE order_id=h.id)
 AND NOT EXISTS(SELECT 1 FROM market_finance_reconciliation_cases WHERE code='token_order_mismatch' AND object_id=h.id AND status='open')
 ORDER BY h.settlement_seq DESC")?;
    let rows = q.query_map(params![id, ts - 7 * 86400000, ts], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (id, paid, raw, revision) = row?;
        let Ok(tokens) = decode::<ValueTokens>(&raw) else {
            continue;
        };
        if tokens.raw_input().is_ok_and(|n| long(terms, n) == tier)
            && verified_tx(c, &id).unwrap_or(false)
        {
            return Ok(Some((id, paid, revision)));
        }
    }
    Ok(None)
}

pub(super) fn accept(c: &Connection, id: &str, ts: i64) -> Result<bool> {
    let (terms,limit,output,partial,confirmed,candidate):(String,i64,u64,Option<String>,bool,bool)=c.query_row(
 "SELECT o.terms_json,t.stop_limit,t.output_estimate,t.measured,a.output_ms IS NOT NULL AND a.dispatched_ms IS NOT NULL,t.candidate_ms IS NOT NULL
 FROM token_market_orders o JOIN token_market_contracts t ON t.order_id=o.id LEFT JOIN token_market_attempts a ON a.id=o.attempt_id
 WHERE o.id=?1",params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
    if candidate {
        return Ok(false);
    }
    let terms: Terms = decode(&terms)?;
    let bounds = billing::bounds_tx(c, id)?;
    let mut stop = Stop {
        basis: "no_confirmed_execution".into(),
        limit,
        gross: 0,
        waived: 0,
        estimate: 0,
        reference: None,
        revision: None,
        tokens: None,
        executed: confirmed,
        long: None,
    };
    // A known contradiction at acceptance vetoes both measured and
    // fallback charges. Later data never raises an accepted stop fee.
    if confirmed && evidence::contradiction(c, id)? {
        stop.basis = "stop_unverified".into();
    } else if confirmed {
        stop.basis = "stop_no_reference".into();
        if let Some(raw) = partial {
            // SQL NULL means no report. A present but invalid checkpoint
            // (including JSON null) must not fall back to a paid reference.
            if let Ok(measured) = decode::<ValueTokens>(&raw)
                && bounds.admit(&measured)
                && let Ok((amount, _)) = terms.units(&measured, 0)
            {
                stop.basis = "stop_measured".into();
                stop.gross = amount;
                stop.tokens = Some(measured);
                stop.long = measured.raw_input().ok().map(|n| long(&terms, n));
            } else {
                stop.basis = "stop_unverified".into();
            }
        } else if !long(&terms, bounds.input_cap)
            && let Some((reference, rate, revision)) = reference(c, id, &terms, false, ts)?
        {
            let tokens = ValueTokens {
                fresh_input: bounds.input_estimate,
                output: output.min(bounds.output_cap),
                ..Default::default()
            };
            if let Ok((estimate, _)) = terms.units(&tokens, 0) {
                stop.basis = "stop_reference".into();
                stop.estimate = estimate;
                stop.reference = Some(reference);
                stop.revision = Some(revision);
                stop.gross = rate;
                stop.tokens = Some(tokens);
                stop.long = Some(false);
            }
        }
    }
    let due = stop.gross.min(stop.limit).min(if stop.reference.is_some() {
        stop.estimate
    } else {
        i64::MAX
    });
    stop.waived = stop.gross - due;
    c.execute(
        "UPDATE token_market_contracts SET stop_json=?2 WHERE order_id=?1",
        params![id, encode(&stop)?],
    )?;
    c.execute(
        "UPDATE token_market_orders SET cancel_ms=?2,reference_id=?3 WHERE id=?1",
        params![id, ts, stop.reference],
    )?;
    billing::settle_tx(c, id, billing::Outcome::Stopped(&stop), ts)?;
    Ok(true)
}

pub(super) fn reprice(
    c: &Connection,
    id: &str,
    t: &Terms,
    tokens: &ValueTokens,
    reference: Option<&str>,
    due: i64,
) -> Result<bool> {
    let (raw,limit,measured,output,executed):(String,i64,Option<String>,u64,bool)=c.query_row(
        "SELECT t.stop_json,t.stop_limit,t.measured,t.output_estimate,
          a.output_ms IS NOT NULL AND a.dispatched_ms IS NOT NULL AND o.cancel_ms IS NOT NULL AND t.candidate_ms IS NULL
         FROM token_market_contracts t JOIN token_market_orders o ON o.id=t.order_id
         JOIN token_market_attempts a ON a.id=o.attempt_id AND a.order_id=o.id WHERE t.order_id=?1",
        params![id],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    )?;
    let bounds = billing::bounds_tx(c, id)?;
    let s: Stop = decode(&raw)?;
    let Ok((amount, _)) = t.units(tokens, 0) else {
        return Ok(false);
    };
    if s.limit != limit
        || s.reference.as_deref() != reference
        || s.tokens.as_ref() != Some(tokens)
        || !s.executed
        || !executed
        || s.waived < 0
        || s.gross.checked_sub(due) != Some(s.waived)
    {
        return Ok(false);
    }
    if let Some(ref_id) = reference {
        let r=c.query_row("SELECT h.paid_units,h.usage_json FROM token_market_orders o JOIN token_market_orders h
 ON h.buyer=o.buyer AND h.key_id=o.key_id AND h.supplier=o.supplier AND h.model=o.model AND h.api=o.api WHERE o.id=?1 AND h.id=?2 AND h.reason='completed'
 AND h.settlement_seq<o.settlement_seq AND h.settled_ms BETWEEN o.cancel_ms-604800000 AND o.cancel_ms
 AND h.paid_units=h.due_units AND h.buyer<>h.seller AND json_extract(h.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')=json_extract(o.terms_json,'$.coefficientPpm','$.tier','$.priceKey','$.price')",
 params![id,ref_id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
        let Some((paid, raw)) = r else {
            return Ok(false);
        };
        let h: ValueTokens = decode(&raw)?;
        Ok(s.basis == "stop_reference"
            && s.revision.is_some()
            && s.long == Some(false)
            && !long(t, bounds.input_cap)
            && measured.is_none()
            && *tokens
                == ValueTokens {
                    fresh_input: bounds.input_estimate,
                    output: output.min(bounds.output_cap),
                    ..Default::default()
                }
            && s.estimate == amount
            && s.gross == paid
            && due == paid.min(limit).min(amount)
            && h.raw_input().is_ok_and(|n| Some(long(t, n)) == s.long))
    } else {
        Ok(s.basis == "stop_measured"
            && amount == s.gross
            && due == amount.min(limit)
            && measured
                .as_deref()
                .and_then(|raw| decode::<ValueTokens>(raw).ok())
                .as_ref()
                == Some(tokens)
            && s.long == tokens.raw_input().ok().map(|n| long(t, n)))
    }
}
