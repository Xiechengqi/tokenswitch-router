//! Stops are settled in the same transaction as acceptance. The charge is
//! what the generation used so far, up to a published ceiling. No HTTP
//! header, network error, or subsequent log implies execution.
use super::*;
use crate::share_value_pricing::ValueTokens;
use pricing::Terms;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stop {
    pub basis: String,
    pub limit: i64,
    /// The price of `tokens`, before the ceiling.
    pub gross: i64,
    pub waived: i64,
    /// Orders stopped under the earlier rule were compared with a past one.
    #[serde(default)]
    pub estimate: i64,
    #[serde(default)]
    pub reference: Option<String>,
    pub tokens: Option<ValueTokens>,
    pub executed: bool,
}

pub(super) fn accept(c: &Connection, id: &str, ts: i64) -> Result<bool> {
    let (terms,limit,output,measured,confirmed,candidate):(String,i64,u64,Option<String>,bool,bool)=c.query_row(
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
        tokens: None,
        executed: confirmed,
    };
    if confirmed {
        let (basis, tokens) = match &measured {
            None => ("stop_estimate", Some(bounds.estimate(output))),
            // A present but invalid report (JSON null) is a contradiction,
            // and must not fall back to a charge.
            Some(raw) => (
                "stop_measured",
                decode::<ValueTokens>(raw).ok().filter(|t| bounds.admit(t)),
            ),
        };
        let searches = search::count(c, id)?;
        let priced = tokens.and_then(|t| Some((t, terms.with_search(&t, 0, searches).ok()?.0)));
        match priced {
            // Later data never raises an accepted stop fee.
            Some((tokens, amount)) if !evidence::contradiction(c, id)? => {
                stop.basis = basis.into();
                stop.gross = amount;
                stop.waived = amount - amount.min(limit);
                stop.tokens = Some(tokens);
            }
            _ => stop.basis = "stop_unverified".into(),
        }
    }
    c.execute(
        "UPDATE token_market_contracts SET stop_json=?2 WHERE order_id=?1",
        params![id, encode(&stop)?],
    )?;
    c.execute(
        "UPDATE token_market_orders SET cancel_ms=?2 WHERE id=?1",
        params![id, ts],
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
    let s: Stop = decode(&raw)?;
    let Ok((amount, _)) = t.with_search(tokens, 0, search::count(c, id)?) else {
        return Ok(false);
    };
    let used = match &measured {
        Some(raw) => decode::<ValueTokens>(raw).ok(),
        None => Some(billing::bounds_tx(c, id)?.estimate(output)),
    };
    if s.limit != limit
        || s.reference.as_deref() != reference
        || s.tokens.as_ref() != Some(tokens)
        || used.as_ref() != Some(tokens)
        || !s.executed
        || !executed
        || s.waived < 0
        || s.gross.checked_sub(due) != Some(s.waived)
    {
        return Ok(false);
    }
    Ok(match (s.basis.as_str(), reference) {
        ("stop_measured", None) => {
            measured.is_some() && s.gross == amount && due == amount.min(limit)
        }
        ("stop_estimate", None) => {
            measured.is_none() && s.gross == amount && due == amount.min(limit)
        }
        // The earlier rule: the lower of the estimate and one past order.
        ("stop_reference", Some(id)) => {
            let paid: Option<i64> = c
                .query_row(
                    "SELECT paid_units FROM token_market_orders WHERE id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?;
            measured.is_none()
                && s.estimate == amount
                && paid == Some(s.gross)
                && due == s.gross.min(limit).min(amount)
        }
        _ => false,
    })
}
