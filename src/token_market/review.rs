//! Each open claim has its own restriction, independent of risk and evidence holds.
//! All transitions run inside the caller's immediate transaction.
use super::*;

fn notify(
    c: &Connection,
    id: &str,
    kind: &str,
    seq: i64,
    ts: i64,
    restriction: Option<&str>,
) -> Result<()> {
    let (buyer, seller, model, paid, fee): (String, String, String, i64, i64) = c.query_row(
        "SELECT buyer,seller,model,paid_units,fee_units FROM token_market_orders WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    for (role, uid) in [("buyer", buyer), ("provider", seller)] {
        let mut payload =
            json!({"orderId":id,"role":role,"model":model,"amountUnits":paid.to_string()});
        if let Some(reason) = restriction {
            payload["restrictionKind"] = json!(reason);
            if role == "provider" {
                payload["earningUnits"] = json!((paid - fee).to_string());
            }
        }
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            role,
            &uid,
            kind,
            "token_order",
            id,
            &format!("token:{id}:{seq}:{role}"),
            payload,
            &time(ts)?,
        )?;
    }
    Ok(())
}

pub(super) fn revision(c: &Connection, id: &str) -> Result<i64> {
    Ok(c.query_row(
        "SELECT revision FROM token_market_reviews WHERE order_id=?1",
        params![id],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or_default())
}
pub(super) fn bump(c: &Connection, id: &str) -> Result<()> {
    c.execute(
        "INSERT INTO token_market_reviews(order_id,revision) VALUES(?1,1)
 ON CONFLICT(order_id) DO UPDATE SET revision=revision+1",
        params![id],
    )?;
    Ok(())
}
fn count(c: &Connection, id: &str) -> Result<i64> {
    Ok(c.query_row(
        "SELECT count(*) FROM token_market_restrictions WHERE order_id=?1 AND released_ms IS NULL",
        params![id],
        |r| r.get(0),
    )?)
}
fn open(c: &Connection, id: &str) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_claims WHERE order_id=?1 AND resolved_ms IS NULL)",params![id],|r|r.get(0))?)
}
fn release(c: &Connection, id: &str, actor: &str, kind: Option<&str>, ts: i64) -> Result<usize> {
    Ok(c.execute(
        "UPDATE token_market_restrictions SET released_ms=?3,released_by=?2
 WHERE order_id=?1 AND released_ms IS NULL AND (?4 IS NULL OR kind=?4)",
        params![id, actor, ts, kind],
    )?)
}

fn close(c: &Connection, id: &str, actor: &str, reason: &str, ts: i64) -> Result<bool> {
    let resolution = match reason {
        "refunded" | "historical_refund" => "refunded",
        "dismissed" => "dismissed",
        _ => "released",
    };
    if !billing::resolve_claim_tx(c, id, resolution, ts)? {
        return Ok(false);
    }
    c.execute(
        "UPDATE token_market_claims SET close_reason=?2,closed_by=?3 WHERE order_id=?1",
        params![id, reason, actor],
    )?;
    Ok(true)
}

pub(super) fn restrict(
    c: &Connection,
    id: &str,
    actor: &str,
    kind: &str,
    note: &str,
    ts: i64,
) -> Result<()> {
    let state:String=c.query_row("SELECT payout FROM token_market_orders WHERE id=?1 AND payout IN ('pending','disputed')",
 params![id],|r|r.get(0)).optional()?.ok_or_else(||AppError::Conflict("order already final".into()))?;
    if kind == "claim" && !open(c, id)? {
        return Err(invalid("no open claim"));
    }
    let changed = c.execute(
        "INSERT INTO token_market_restrictions(id,order_id,kind,actor,reason,created_ms,review_ms)
 VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT DO NOTHING",
        params![
            Uuid::new_v4().to_string(),
            id,
            kind,
            actor,
            note,
            ts,
            ts + 86_400_000
        ],
    )?;
    if changed == 0 {
        return Ok(());
    }
    if state == "pending" {
        // A mismatch must not prevent placing a protective restriction.
        c.execute("UPDATE token_market_orders SET payout='disputed',retry_ms=NULL WHERE id=?1 AND payout='pending'",params![id])?;
    }
    let seq = audit(
        c,
        actor,
        "restrict",
        id,
        json!({"kind":kind,"note":note}),
        ts,
    )?;
    bump(c, id)?;
    if kind == "claim" {
        c.execute("UPDATE token_market_restrictions SET review_ms=(SELECT unlock_ms FROM token_market_orders WHERE id=?1)
            WHERE order_id=?1 AND kind='claim' AND released_ms IS NULL",params![id])?;
    } else if state == "pending" {
        notify(c, id, "token_restricted", seq, ts, Some(kind))?
    }
    Ok(())
}

fn order_facts(c: &Connection, id: &str, mut facts: Value) -> Result<Value> {
    if !facts.is_object() {
        facts = json!({"orderId":id});
    }
    c.query_row(
        "SELECT o.model,o.paid_units,f.problem,f.response FROM token_market_orders o
         LEFT JOIN market_claim_feedback f ON f.market='token' AND f.claim_id=o.id AND f.closed_ms IS NULL
         WHERE o.id=?1",
        params![id],
        |r| {
            facts["model"] = r.get::<_,Option<String>>(0)?.into();
            facts["amountUnits"] = r.get::<_,Option<i64>>(1)?.into();
            facts["problem"] = r.get::<_,Option<String>>(2)?.into();
            facts["response"] = r.get::<_,Option<String>>(3)?.into();
            Ok(())
        },
    ).optional()?;
    Ok(facts)
}

// Several independent review causes share a single operator fingerprint.
// Persist its transitions with the business event. The delivery outbox may
// be pruned, so it cannot tell us whether an older alert is still firing.
pub(super) fn alert(c: &Connection, id: &str, detail: Value, ts: i64) -> Result<()> {
    audit(c, "router", "review_alert", id, detail.clone(), ts)?;
    billing::signal_tx(
        c,
        "token_review_due",
        id,
        order_facts(c, id, detail)?,
        ts,
        false,
    )
}

pub(super) fn clear_resolved_alert(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let firing = c
        .query_row(
            "SELECT action='review_alert' FROM token_market_audit
         WHERE subject=?1 AND action IN ('review_alert','review_alert_closed')
         ORDER BY seq DESC LIMIT 1",
            params![id],
            |r| r.get::<_, bool>(0),
        )
        .optional()?
        .unwrap_or(false);
    if !firing || open(c, id)? || count(c, id)? != 0 {
        return Ok(());
    }
    let pending: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM token_market_reviews WHERE order_id=?1 AND blocked IS NOT NULL)
          OR EXISTS(SELECT 1 FROM token_market_exceptions WHERE order_id=?1 AND closed_ms IS NULL)",
        params![id], |r| r.get(0))?;
    if !pending {
        audit(c, "router", "review_alert_closed", id, json!({}), ts)?;
        billing::signal_tx(c, "token_review_due", id, json!({"orderId":id}), ts, true)?;
    }
    Ok(())
}

pub(crate) fn act(
    c: &Connection,
    id: &str,
    actor: &str,
    action: &str,
    note: &str,
    hold: Option<&str>,
    ts: i64,
) -> Result<()> {
    let state: String = c
        .query_row(
            "SELECT payout FROM token_market_orders WHERE id=?1 AND paid_units>0",
            params![id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound("paid order not found".into()))?;
    let claimed = open(c, id)?;
    if state == "credited" || state == "refunded" {
        if state != action {
            return Err(AppError::Conflict("payment already final".into()));
        }
        if claimed {
            repair(c, id, ts)?;
        }
        return Ok(());
    }
    let notification = match action {
        "risk_hold" => return restrict(c, id, actor, "risk", note, ts),
        "disputed" => {
            return restrict(
                c,
                id,
                actor,
                if claimed { "claim" } else { "risk" },
                note,
                ts,
            );
        }
        "dismiss_claim" | "withdraw" => {
            let withdraw = action == "withdraw";
            if !close(
                c,
                id,
                actor,
                if withdraw { "withdrawn" } else { "dismissed" },
                ts,
            )? {
                return Err(invalid("no open dispute"));
            }
            let n = release(c, id, actor, Some("claim"), ts)?;
            if n > 0 && count(c, id)? == 0 {
                if verified_tx(c, id).unwrap_or(false) {
                    billing::post_payout_tx(c, id, actor, "pending", note, ts)?;
                } else {
                    // Dismissal frees the buyer's slot, never a mismatched liability.
                    evidence::exception(c, id, "reconciliation_required", ts)?;
                    // A previous exception may already have been adjudicated.
                    // An unresolved ledger difference still requires protection.
                    if count(c, id)? == 0 {
                        restrict(c, id, "router", "evidence", "reconciliation_required", ts)?;
                    }
                    crate::market_reconcile::case_tx(
                        c,
                        "token_order_mismatch",
                        "token_order",
                        id,
                        &time(ts)?,
                    )?;
                }
            }
            if !withdraw {
                c.execute(
                    "UPDATE market_claim_feedback SET note=?2 WHERE market='token' AND claim_id=?1",
                    params![id, note],
                )?;
            }
            if withdraw {
                (count(c, id)? == 0).then_some("token_released")
            } else {
                Some("token_dismissed")
            }
        }
        "pending" => {
            let mut q=c.prepare("SELECT id,kind FROM token_market_restrictions WHERE order_id=?1 AND released_ms IS NULL AND (?2 IS NULL OR id=?2)")?;
            let rows = q
                .query_map(params![id, hold], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<crate::db::Result<Vec<_>>>()?;
            if rows.len() != 1 || (hold.is_none() && rows[0].1 != "risk") {
                return Err(AppError::Conflict(
                    "select a specific active restriction".into(),
                ));
            }
            let kind = &rows[0].1;
            if kind == "claim" {
                return Err(invalid("dismiss or refund the claim"));
            }
            if kind=="evidence" && c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_exceptions WHERE order_id=?1 AND closed_ms IS NULL)",params![id],|r|r.get::<_,bool>(0))? {return Err(invalid("resolve the evidence exception first"))}
            release(c, id, actor, Some(kind), ts)?;
            if count(c, id)? == 0 {
                billing::post_payout_tx(c, id, actor, "pending", note, ts)?;
                Some("token_released")
            } else {
                None
            }
        }
        "refunded" => {
            release(c, id, actor, None, ts)?;
            billing::post_payout_tx(c, id, actor, action, note, ts)?;
            close(c, id, actor, "refunded", ts)?;
            Some("token_refunded")
        }
        "credited" if actor == "router" => {
            if claimed || count(c, id)? != 0 {
                return Err(AppError::Conflict("active payout restriction".into()));
            }
            billing::post_payout_tx(c, id, actor, action, note, ts)?;
            None
        }
        _ => return Err(invalid("invalid review action")),
    };
    clear_resolved_alert(c, id, ts)?;
    if action == "credited" && notification.is_none() {
        // post_payout_tx already logged the ordinary credit.
        return bump(c, id);
    }
    let seq = audit(
        c,
        actor,
        "review",
        id,
        json!({"action":action,"hold":hold,"note":note}),
        ts,
    )?;
    bump(c, id)?;
    if let Some(kind) = notification {
        notify(c, id, kind, seq, ts, None)?;
    }
    Ok(())
}

/// Only close legacy cases whose original movement is independently verified.
/// Unknown freezes stay restricted until the owner makes a decision.
fn repair(c: &Connection, id: &str, ts: i64) -> Result<()> {
    if !verified_tx(c, id)? {
        return Err(AppError::Conflict("reconcile this order first".into()));
    }
    let state: String = c.query_row(
        "SELECT payout FROM token_market_orders WHERE id=?1",
        params![id],
        |r| r.get(0),
    )?;
    let (reason, kind) = match state.as_str() {
        "credited" => ("historical_credit", "token_matured"),
        "refunded" => ("historical_refund", "token_refunded"),
        _ => return Ok(()),
    };
    if close(c, id, "router", reason, ts)? {
        bump(c, id)?;
        let seq = audit(
            c,
            "router",
            "repair_claim",
            id,
            json!({"reason":reason}),
            ts,
        )?;
        notify(c, id, kind, seq, ts, None)?;
    }
    Ok(())
}

pub(super) fn check(c: &Connection, id: &str, ts: i64) -> Result<()> {
    let good = verified_tx(c, id)?;
    if !good {
        crate::market_reconcile::case_tx(c, "token_order_mismatch", "token_order", id, &time(ts)?)?;
    } else if open(c, id)? {
        repair(c, id, ts)?;
    }
    c.execute(
        "UPDATE token_market_reviews SET checked_ms=?2,valid=?3 WHERE order_id=?1",
        params![id, ts, good],
    )?;
    Ok(())
}
pub(super) fn blocked(c: &Connection, id: &str, reason: &str, ts: i64) -> Result<()> {
    let changed=c.execute("INSERT INTO token_market_reviews(order_id,blocked,blocked_since) VALUES(?1,?2,?3)
 ON CONFLICT(order_id) DO UPDATE SET blocked=excluded.blocked,blocked_since=coalesce(blocked_since,excluded.blocked_since)
 WHERE blocked IS NOT excluded.blocked",params![id,reason,ts])?;
    if changed > 0 {
        bump(c, id)?;
        alert(c, id, json!({"orderId":id,"cause":reason}), ts)?;
    }
    Ok(())
}

/// Read only after authenticating the owner. A stale page may use this to
/// explain what changed, but actions always re-check inside the transaction.
pub(super) fn admin_state(c: &Connection, id: &str) -> Result<Value> {
    let raw:String=c.query_row("SELECT json_object('orderId',o.id,'revision',coalesce(r.revision,0),
        'payout',o.payout,'unlockMs',o.unlock_ms,'paidOutMs',o.paid_out_ms,
        'claimStatus',CASE WHEN k.order_id IS NULL THEN NULL ELSE coalesce(k.resolution,'open') END,
        'closeReason',k.close_reason,'blocked',r.blocked,'blockedSince',r.blocked_since,'retryMs',o.retry_ms,
        'checkedMs',r.checked_ms,'nextReviewMs',(SELECT min(review_ms) FROM token_market_restrictions WHERE order_id=o.id AND released_ms IS NULL),
        'holdSummary',(SELECT json_group_array(json_object('id',id,'kind',kind)) FROM token_market_restrictions WHERE order_id=o.id AND released_ms IS NULL),
        'openException',e.order_id IS NOT NULL AND e.closed_ms IS NULL)
        FROM token_market_orders o LEFT JOIN token_market_claims k ON k.order_id=o.id
        LEFT JOIN token_market_reviews r ON r.order_id=o.id
        LEFT JOIN token_market_exceptions e ON e.order_id=o.id WHERE o.id=?1",
        params![id],|r|r.get(0)).optional()?.ok_or_else(||AppError::NotFound("order not found".into()))?;
    let mut v: Value = decode(&raw)?;
    // One malformed receipt must not hide the queue or disable a protective
    // hold. Money movement still requires a successful independent replay.
    let verified = verified_tx(c, id).unwrap_or(false);
    let mut actions = Vec::new();
    let exception = v["openException"] == 1;
    if exception {
        actions.push("resolve_exception")
    }
    if matches!(v["payout"].as_str(), Some("pending" | "disputed")) {
        let holds = v["holdSummary"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if v["claimStatus"] == "open" {
            actions.push("dismiss_claim");
            if !holds.iter().any(|h| h["kind"] == "claim") {
                actions.push("disputed")
            }
        }
        if !holds.iter().any(|h| h["kind"] == "risk") {
            actions.push("risk_hold")
        }
        if verified {
            if holds
                .iter()
                .any(|h| h["kind"] != "claim" && !(exception && h["kind"] == "evidence"))
            {
                actions.push("pending")
            }
            let (buyer, seller): (String, String) = c.query_row(
                "SELECT buyer,seller FROM token_market_orders WHERE id=?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            use crate::market_reconcile::{FinanceScope, ensure_finance_scopes_safe_tx};
            if ensure_finance_scopes_safe_tx(
                c,
                &[FinanceScope::User(&buyer), FinanceScope::Provider(&seller)],
            )
            .is_ok()
            {
                actions.push("refunded");
            }
        }
    }
    v["allowedActions"] = json!(actions);
    v["verified"] = json!(i64::from(verified));
    Ok(v)
}
pub(super) fn buyer_actions(o: &Value, ts: i64, slots: i64) -> Value {
    if o["status"] == "active" && o["canStop"] == 1 {
        return json!(["cancel"]);
    }
    if o["claim"]["resolution"].is_null()
        && (o["claim"]["response"] == "manual"
            || o["claim"]["response"] == "waiting"
                && o["claim"]["deadlineMs"]
                    .as_i64()
                    .is_some_and(|end| end > ts))
    {
        return json!(["withdraw"]);
    }
    if slots > 0
        && matches!(o["payout"].as_str(), Some("pending" | "disputed"))
        && o["claim"].is_null()
        && o["unlockMs"].as_i64().is_some_and(|end| end > ts)
    {
        return json!(["claim"]);
    }
    json!([])
}
#[allow(clippy::too_many_arguments)]
pub(super) fn operate(
    c: &Connection,
    actor: &str,
    id: &str,
    action: &str,
    note: &str,
    hold: Option<&str>,
    operation: Option<Uuid>,
    expected: Option<i64>,
    ts: i64,
) -> Result<Value> {
    let ver = revision(c, id)?;
    let digest = hash(encode(&json!([id, action, note, hold, expected]))?);
    let op = operation
        .ok_or_else(|| invalid("operationId required"))?
        .to_string();
    if let Some((old,saved))=c.query_row("SELECT request_hash,revision FROM token_market_action_receipts WHERE actor=?1 AND operation_id=?2", params![actor,op],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))).optional()?{
  if old!=digest{return Err(AppError::Conflict("operation reused for a different decision".into()))}
  return Ok(json!({"ok":true,"operationId":op,"action":action,"revision":saved,"currentRevision":ver,"current":admin_state(c,id)?,"replayed":true}))
 }
    if expected != Some(ver) {
        return Err(AppError::coded_conflict(
            "token_review_changed",
            "Order changed. Refresh before deciding.",
            json!({"currentRevision":ver,"current":admin_state(c,id)?}),
        ));
    }
    if action == "pending" && hold.is_none() {
        return Err(invalid("holdId required"));
    }
    if action != "pending" && hold.is_some() {
        return Err(invalid("unexpected holdId"));
    }
    let current = admin_state(c, id)?;
    if !current["allowedActions"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x == action))
    {
        return Err(AppError::coded_conflict(
            "token_review_changed",
            "Action no longer available. Refresh before deciding.",
            json!({"currentRevision":ver,"current":current}),
        ));
    }
    if action == "resolve_exception" {
        if c.execute("UPDATE token_market_exceptions SET closed_ms=?2,closed_by=?3,disposition=?4 WHERE order_id=?1 AND closed_ms IS NULL",params![id,ts,actor,note])?==0{return Err(invalid("no open exception"))}
        audit(c, actor, action, id, json!({"disposition":note}), ts)?;
        bump(c, id)?;
        clear_resolved_alert(c, id, ts)?;
    } else {
        act(c, id, actor, action, note, hold, ts)?;
    }
    let rev = revision(c, id)?;
    c.execute(
        "INSERT INTO token_market_action_receipts VALUES(?1,?2,?3,?4,?5,?6)",
        params![actor, op, digest, id, rev, ts],
    )?;
    Ok(
        json!({"ok":true,"operationId":op,"action":action,"revision":rev,"currentRevision":rev,"current":admin_state(c,id)?,"replayed":false}),
    )
}

pub(super) fn reminders(c: &Connection, ts: i64) -> Result<()> {
    let rows=c.prepare("SELECT k.order_id,CASE WHEN o.unlock_ms<=?1+3600000 THEN 2 ELSE 1 END AS stage
 FROM token_market_claims k JOIN token_market_orders o ON o.id=k.order_id LEFT JOIN token_market_reviews r ON r.order_id=o.id
 JOIN market_claim_feedback f ON f.market='token' AND f.claim_id=k.order_id AND f.response IN ('manual','declined')
 WHERE k.resolved_ms IS NULL AND o.payout IN ('pending','disputed') AND o.unlock_ms>?1 AND o.unlock_ms<=?1+86400000
 AND coalesce(r.reminded,0)<stage ORDER BY o.unlock_ms LIMIT 50")?.query_map(params![ts],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?)))?.collect::<crate::db::Result<Vec<_>>>()?;
    for (id, stage) in rows {
        c.execute("INSERT INTO token_market_reviews(order_id,reminded) VALUES(?1,?2) ON CONFLICT(order_id) DO UPDATE SET reminded=?2",params![id,stage])?;
        alert(c, &id, json!({"orderId":id,"stage":stage}), ts)?;
    }
    // A disabled seller or an unresolved posting failure can last longer
    // than a claim. Remind once per day until payment can safely resume.
    let blocked = c
        .prepare(
            "SELECT r.order_id,r.blocked FROM token_market_reviews r
        WHERE r.blocked IS NOT NULL AND r.blocked_since<=?1
        AND NOT EXISTS(SELECT 1 FROM token_market_audit a WHERE a.subject=r.order_id
            AND a.action='review_alert' AND a.created_ms>?1)
        ORDER BY r.blocked_since LIMIT 50",
        )?
        .query_map(params![ts - 86_400_000], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    for (id, cause) in blocked {
        alert(
            c,
            &id,
            json!({"orderId":id,"cause":cause,"stage":"overdue"}),
            ts,
        )?;
    }
    let holds=c.prepare("SELECT DISTINCT h.order_id FROM token_market_restrictions h WHERE released_ms IS NULL AND review_ms<=?1
        AND (reminded_ms IS NULL OR reminded_ms<=?1-86400000)
        AND (h.kind!='claim' OR EXISTS(SELECT 1 FROM market_claim_feedback f WHERE f.market='token' AND f.claim_id=h.order_id AND f.response IN ('manual','declined'))) LIMIT 50")?.query_map(params![ts],|r|r.get::<_,String>(0))?.collect::<crate::db::Result<Vec<_>>>()?;
    for id in holds {
        c.execute("UPDATE token_market_restrictions SET reminded_ms=?2 WHERE order_id=?1 AND released_ms IS NULL AND review_ms<=?2",params![id,ts])?;
        alert(c, &id, json!({"orderId":id,"stage":"overdue"}), ts)?;
    }
    Ok(())
}

pub(crate) fn escalate(c: &Connection, id: &str, ts: i64) -> Result<()> {
    bump(c, id)?;
    let facts = order_facts(c, id, json!({"orderId":id}))?;
    billing::signal_tx(c, "token_dispute", id, facts, ts, false)
}

/// Use the same initial queue wait as the order receipt. The observation
/// contains only independent counts, never the prompt or the buyer's key.
/// Close the owner alert of a claim filed before sellers answered first.
pub(crate) fn hand_back(c: &Connection, id: &str, ts: i64) -> Result<()> {
    billing::signal_tx(c, "token_dispute", id, json!({"orderId":id}), ts, true)
}

pub(crate) fn snapshot(c: &Connection, id: &str) -> Result<Value> {
    let (mut facts,usage)=c.query_row("SELECT o.status,o.reason,o.paid_units,coalesce(t.decision_json->>'usage',o.usage_json),o.completed_ms-o.started_ms,
        a.output_ms-o.started_ms,coalesce(first.decision_json->>'waitedMs',0),x.input_count,x.output_count
        FROM token_market_orders o LEFT JOIN token_market_attempts a ON a.id=o.attempt_id
        LEFT JOIN token_market_contracts t ON t.order_id=o.id AND t.version=2 AND o.status='success'
        LEFT JOIN token_market_attempts first ON first.order_id=o.id AND first.position=1
        LEFT JOIN usage_observations x ON x.market='token' AND x.request_id=o.id WHERE o.id=?1",params![id],|r|{
            let wait=r.get::<_,i64>(6)?;
            let mut facts=json!({"status":r.get::<_,String>(0)?,"reason":r.get::<_,Option<String>>(1)?,
                "amountUnits":r.get::<_,i64>(2)?.to_string(),"totalMs":(r.get::<_,Option<i64>>(4)?.unwrap_or_default()+wait).max(0)});
            if let Some(first)=r.get::<_,Option<i64>>(5)? {facts["firstMs"]=json!((first+wait).max(0));}
            if let Some(input)=r.get::<_,Option<i64>>(7)? {facts["router"]=json!({"input":input,"output":r.get::<_,i64>(8)?});}
            Ok((facts,r.get::<_,Option<String>>(3)?))
        })?;
    if let Some(tokens) = usage
        .as_deref()
        .and_then(|s| decode::<crate::share_value_pricing::ValueTokens>(s).ok())
    {
        facts["reported"] = json!({"input":tokens.raw_input().ok(),"output":tokens.output});
    }
    Ok(facts)
}
