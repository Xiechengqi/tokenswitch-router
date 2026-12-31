//! What a seller pays for taking a Client back inside a paid period: the same
//! rate the tenant would pay for leaving early, out of what this rental earned
//! and can still be refunded. It is always one service dispute: the system
//! opens and resolves it, or the Owner decides it after a violation claim.
use super::*;
use crate::market_common::MONEY_UNITS_PER_MINOR;
use crate::market_service_disputes::{
    DisputeView, RECLAIM_CONTEST, RECLAIM_PAY, open_dispute_tx, refundable_by_contract_tx,
    resolve_dispute_tx,
};
use std::collections::HashMap;

/// How long the tenant can object to a claimed violation.
const CONTEST_HOURS: i64 = 72;
const FAILED: &str = "client_cleanup_finalization_failed";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReclaimCompensation {
    pub(crate) state: String,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) cap_units: i64,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) paid_units: i64,
    pub(crate) contest_until: Option<String>,
    pub(crate) settled_at: Option<String>,
    #[serde(skip)]
    dispute: Option<String>,
    #[serde(skip)]
    contract: String,
}

fn floor_minor(units: i64) -> i64 {
    units - units % MONEY_UNITS_PER_MINOR
}

/// `period rent x rate`, whole US cents, rounded down.
fn cap_units(period: i64, rate_bps: i64) -> i64 {
    floor_minor((i128::from(period) * i128::from(rate_bps) / 10_000) as i64)
}

fn row_tx(conn: &Connection, termination: &str) -> Result<Option<ReclaimCompensation>, AppError> {
    conn.query_row(
        "SELECT state,cap_units,paid_units,contest_until,settled_at,dispute_id,contract_id
         FROM client_reclaim_compensations WHERE termination_id=?1",
        params![termination],
        |r| {
            Ok(ReclaimCompensation {
                state: r.get(0)?,
                cap_units: r.get(1)?,
                paid_units: r.get(2)?,
                contest_until: r.get(3)?,
                settled_at: r.get(4)?,
                dispute: r.get(5)?,
                contract: r.get(6)?,
            })
        },
    )
    .optional()
    .map_err(db_error("read Client reclaim compensation"))
}

/// While the Owner may still award something, the limit people read is what
/// this rental's income can really pay, not only the agreed rate.
fn awardable_tx(
    conn: &Connection,
    mut row: ReclaimCompensation,
) -> Result<ReclaimCompensation, AppError> {
    if matches!(row.state.as_str(), "contestable" | "contested") {
        row.cap_units = payable_tx(conn, &row.contract, row.cap_units)?;
    }
    Ok(row)
}

/// The stored row, with a missed objection deadline shown as `expired`.
pub(crate) fn view_tx(
    conn: &Connection,
    termination: &str,
    at: &str,
) -> Result<Option<ReclaimCompensation>, AppError> {
    let Some(mut row) = row_tx(conn, termination)? else {
        return Ok(None);
    };
    if row.state == "contestable" && !can_contest(&row, at)? {
        row.state = "expired".into();
    }
    awardable_tx(conn, row).map(Some)
}

fn can_contest(r: &ReclaimCompensation, at: &str) -> Result<bool, AppError> {
    let until = r.contest_until.as_deref().map(time).transpose()?;
    let now = time(at)?;
    Ok(until.is_some_and(|until| now < until))
}

/// Whether the terms frozen for this contract include the compensation.
const APPLIES: &str = "EXISTS(SELECT 1 FROM client_termination_quote_terms f
    WHERE f.quote_id=c.quote_id AND f.reclaim_compensation=1)";

/// Fix what the reclaim may cost, in the transaction that ends the rental.
pub(super) fn freeze_tx(conn: &Connection, termination: &str, at: &str) -> Result<(), AppError> {
    let t = by_id_tx(conn, termination)?;
    let Some(contract) = t.contract_id.as_deref() else {
        return Ok(());
    };
    if t.reason != "provider_reclaim"
        || t.buyer_user_id == t.provider_user_id
        || !crate::online_client_market::reclaimed_early_tx(conn, &t.installation_id)?
    {
        return Ok(());
    }
    // A closed period has nothing left to cut short: a suspended rental, or a
    // month that ran out before the reclaim did.
    let (applies, violation): (bool, bool) = conn
        .query_row(
            &format!(
                "SELECT c.paid_started_at IS NOT NULL AND p.status='open' AND {APPLIES},
                    r.reclaim_reason IS 'tenant_violation'
                 FROM market_platform_contracts c JOIN online_client_leases r ON r.id=c.product_ref
                 JOIN market_platform_periods p ON p.id=?2 AND p.contract_id=c.id WHERE c.id=?1"
            ),
            params![contract, t.period_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_error("read Client reclaim terms"))?
        .unwrap_or_default();
    let cap = cap_units(t.period_amount_units, t.rate_bps);
    if !applies || cap == 0 {
        return Ok(());
    }
    let until = violation
        .then(|| time(at).map(|v| (v + Duration::hours(CONTEST_HOURS)).to_rfc3339()))
        .transpose()?;
    conn.execute(
        "INSERT INTO client_reclaim_compensations
            (termination_id,contract_id,cap_units,state,contest_until,attempted_at,created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?6)",
        params![
            t.id,
            contract,
            cap,
            if violation { "contestable" } else { "pending" },
            until,
            at
        ],
    )
    .map_err(db_error("record Client reclaim compensation"))?;
    Ok(())
}

fn other_dispute_open_tx(conn: &Connection, contract: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_service_disputes WHERE contract_id=?1 AND status='open')",
        params![contract],
        |r| r.get(0),
    )
    .map_err(db_error("check open service dispute"))
}

fn payable_tx(conn: &Connection, contract: &str, cap: i64) -> Result<i64, AppError> {
    let left = refundable_by_contract_tx(conn, &[contract])?;
    Ok(floor_minor(
        cap.min(left.get(contract).copied().unwrap_or(0)),
    ))
}

fn close_empty_tx(conn: &Connection, id: &str, state: &str, at: &str) -> Result<(), AppError> {
    conn.execute(
        "UPDATE client_reclaim_compensations SET state=?2,settled_at=?3 WHERE termination_id=?1",
        params![id, state, at],
    )
    .map_err(db_error("close Client reclaim compensation"))?;
    Ok(())
}

fn open_tx(
    conn: &Connection,
    t: &Termination,
    contract: &str,
    reason: &str,
    at: &str,
) -> Result<DisputeView, AppError> {
    let dispute = open_dispute_tx(conn, contract, &t.buyer_user_id, reason, at)?;
    conn.execute(
        "UPDATE client_reclaim_compensations SET dispute_id=?2 WHERE termination_id=?1",
        params![t.id, dispute.id],
    )
    .map_err(db_error("link Client reclaim dispute"))?;
    Ok(dispute)
}

/// Move one waiting row forward. `false` means it still waits, because another
/// service dispute of this rental is open and is never overridden.
fn advance_tx(conn: &Connection, t: &Termination, at: &str) -> Result<bool, AppError> {
    let Some(row) = row_tx(conn, &t.id)? else {
        return Ok(false);
    };
    let contract = t
        .contract_id
        .as_deref()
        .ok_or_else(|| AppError::Internal("reclaim contract missing".into()))?;
    let automatic = row.state == "pending";
    if row.dispute.is_some()
        || !(automatic || row.state == "contested")
        || other_dispute_open_tx(conn, contract)?
    {
        return Ok(false);
    }
    let units = payable_tx(conn, contract, row.cap_units)?;
    if units == 0 {
        // Resolving a dispute with 0 would block the tenant's later ones.
        let state = if automatic { "paid" } else { "resolved" };
        close_empty_tx(conn, &t.id, state, at)?;
        return Ok(true);
    }
    if automatic {
        let dispute = open_tx(conn, t, contract, RECLAIM_PAY, at)?;
        // `resolved_tx` writes the result back.
        resolve_dispute_tx(
            conn,
            &dispute.id,
            "system",
            dispute.version,
            "seller_reclaim_compensation",
            units,
            at,
        )?;
    } else {
        let dispute = open_tx(conn, t, contract, RECLAIM_CONTEST, at)?;
        signal_contest_tx(conn, contract, &dispute, at)?;
    }
    Ok(true)
}

fn signal_contest_tx(
    conn: &Connection,
    contract: &str,
    dispute: &DisputeView,
    at: &str,
) -> Result<(), AppError> {
    crate::market_notifications::owner_signal_tx(
        conn,
        "dispute_opened",
        "service_dispute",
        &dispute.id,
        json!({"contractId":contract,"reason":RECLAIM_CONTEST}),
        at,
        false,
    )
}

/// Advance in a savepoint of its own: a compensation that fails is registered
/// and retried, and never takes the refund of the unused rent with it.
fn attempt_tx(conn: &Connection, t: &Termination, at: &str) -> Result<bool, AppError> {
    conn.execute_batch("SAVEPOINT client_reclaim_pay")
        .map_err(db_error("begin Client reclaim savepoint"))?;
    match advance_tx(conn, t, at) {
        Ok(done) => {
            conn.execute_batch("RELEASE SAVEPOINT client_reclaim_pay")
                .map_err(db_error("commit Client reclaim savepoint"))?;
            if done {
                clear_failure_tx(conn, t, at)?;
            }
            Ok(done)
        }
        Err(error) => {
            conn.execute_batch(
                "ROLLBACK TO SAVEPOINT client_reclaim_pay; RELEASE SAVEPOINT client_reclaim_pay",
            )
            .map_err(db_error("rollback Client reclaim savepoint"))?;
            tracing::warn!(termination_id=%t.id,%error,"Client reclaim compensation deferred; funds unchanged");
            // The retry runs every 30 seconds; the Owner hears of it once.
            if crate::market_reconcile::case_tx(conn, FAILED, "client_termination", &t.id, at)? > 0
            {
                crate::market_notifications::owner_signal_tx(
                    conn,
                    FAILED,
                    "client_termination",
                    &t.id,
                    json!({"installationId":t.installation_id,"action":"review_financial_finalization"}),
                    at,
                    false,
                )?;
            }
            Ok(false)
        }
    }
}

fn clear_failure_tx(conn: &Connection, t: &Termination, at: &str) -> Result<(), AppError> {
    let changed = conn
        .execute(
            "UPDATE market_finance_reconciliation_cases SET status='resolved',resolved_at=?3
             WHERE code=?1 AND object_kind='client_termination' AND object_id=?2 AND status='open'",
            params![FAILED, t.id, at],
        )
        .map_err(db_error("close recovered Client reclaim case"))?;
    if changed > 0 {
        crate::market_notifications::owner_signal_tx(
            conn,
            FAILED,
            "client_termination",
            &t.id,
            json!({"installationId":t.installation_id}),
            at,
            true,
        )?;
    }
    Ok(())
}

/// Right after the unused rent went back, in the same settlement.
pub(super) fn settle_tx(conn: &Connection, t: &Termination, at: &str) -> Result<(), AppError> {
    if row_tx(conn, &t.id)?.is_some_and(|r| r.state == "pending") {
        attempt_tx(conn, t, at)?;
    }
    Ok(())
}

/// Retry what could not be paid at settlement, and hand over objections that
/// waited for another dispute. The oldest attempt goes first, so one bad
/// record cannot starve the others.
pub(crate) fn recover_isolated(
    conn: &Connection,
    at: &str,
    limit: usize,
) -> Result<usize, AppError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin Client reclaim recovery"))?;
    let ids = {
        let mut s = tx
            .prepare(
                "SELECT w.termination_id FROM client_reclaim_compensations w
                 JOIN client_market_terminations t ON t.id=w.termination_id
                 WHERE w.dispute_id IS NULL AND w.state IN ('pending','contested')
                   AND (w.state='contested'
                        OR (t.cleanup_confirmed_at IS NOT NULL AND t.status!='finance_pending'))
                   AND NOT EXISTS(SELECT 1 FROM market_service_disputes d
                        WHERE d.contract_id=w.contract_id AND d.status='open')
                 ORDER BY w.attempted_at,w.termination_id LIMIT ?1",
            )
            .map_err(db_error("prepare Client reclaim recovery"))?;
        s.query_map(params![limit.clamp(1, 200) as i64], |r| {
            r.get::<_, String>(0)
        })
        .map_err(db_error("query Client reclaim recovery"))?
        .collect::<crate::db::Result<Vec<_>>>()
        .map_err(db_error("read Client reclaim recovery"))?
    };
    let mut count = 0;
    for id in &ids {
        tx.execute(
            "UPDATE client_reclaim_compensations SET attempted_at=?2 WHERE termination_id=?1",
            params![id, at],
        )
        .map_err(db_error("rotate Client reclaim recovery"))?;
        let t = by_id_tx(&tx, id)?;
        if !attempt_tx(&tx, &t, at)? {
            continue;
        }
        count += 1;
        let row = row_tx(&tx, id)?;
        if row.is_some_and(|r| r.state == "paid" && r.paid_units > 0) {
            notify_paid_tx(&tx, &t, &["buyer", "provider"], at)?;
        }
    }
    tx.commit()
        .map_err(db_error("commit Client reclaim recovery"))?;
    Ok(count)
}

/// Compensation that arrives after the settlement notice gets its own.
fn notify_paid_tx(
    conn: &Connection,
    t: &Termination,
    roles: &[&str],
    at: &str,
) -> Result<(), AppError> {
    let Some(row) = row_tx(conn, &t.id)? else {
        return Ok(());
    };
    for role in roles {
        let user = if *role == "buyer" {
            &t.buyer_user_id
        } else {
            &t.provider_user_id
        };
        let mut payload = json!({"terminationId":t.id,"role":role,"status":t.status,"reason":t.reason,
            "action":"reclaim_paid","reclaimPaidUnits":row.paid_units.to_string(),"recordedAt":at,
            "clientReference":t.client_subdomain.as_deref().unwrap_or(&t.installation_id)});
        if *role == "buyer" {
            payload["leaseId"] = json!(t.installation_id);
        }
        crate::market_notifications::enqueue_user_notification_tx(
            conn,
            role,
            user,
            "client_termination_settled",
            "client_termination",
            &t.id,
            &format!("client_termination:{}:reclaim_paid:{role}", t.id),
            payload,
            at,
        )?;
    }
    Ok(())
}

/// The part of the settlement notice both parties read about the reclaim.
pub(super) fn notice_tx(
    conn: &Connection,
    termination: &str,
    payload: &mut serde_json::Value,
) -> Result<(), AppError> {
    if let Some(row) = row_tx(conn, termination)? {
        let row = awardable_tx(conn, row)?;
        payload["reclaimState"] = json!(row.state);
        payload["reclaimCapUnits"] = json!(row.cap_units.to_string());
        payload["reclaimPaidUnits"] = json!(row.paid_units.to_string());
        payload["contestUntil"] = json!(row.contest_until);
    }
    Ok(())
}

pub(super) fn contest_tx(
    conn: &Connection,
    termination: &str,
    actor: &str,
    at: &str,
) -> Result<Termination, AppError> {
    let t = by_id_tx(conn, termination)?;
    if t.buyer_user_id != actor {
        return Err(AppError::Forbidden(
            "only the tenant may object to this reclaim".into(),
        ));
    }
    let row = row_tx(conn, termination)?.filter(|r| r.contest_until.is_some());
    let Some(row) = row else {
        return Err(AppError::coded_conflict(
            "CLIENT_RECLAIM_NOT_CONTESTABLE",
            "this reclaim has no violation claim to object to",
            json!({}),
        ));
    };
    if row.state != "contestable" {
        return Ok(t);
    }
    if !can_contest(&row, at)? {
        return Err(AppError::coded_conflict(
            "CLIENT_RECLAIM_CONTEST_EXPIRED",
            "the 72 hours to object have passed",
            json!({}),
        ));
    }
    let contract = t.contract_id.as_deref().unwrap_or_default();
    let waiting = other_dispute_open_tx(conn, contract)?;
    if !waiting && payable_tx(conn, contract, row.cap_units)? == 0 {
        return Err(AppError::coded_conflict(
            "CLIENT_RECLAIM_NOTHING_REFUNDABLE",
            "this rental has no income left that can be refunded",
            json!({}),
        ));
    }
    conn.execute(
        "UPDATE client_reclaim_compensations SET state='contested',contested_at=?2,attempted_at=?2
         WHERE termination_id=?1",
        params![t.id, at],
    )
    .map_err(db_error("record Client reclaim objection"))?;
    if !waiting {
        let dispute = open_tx(conn, &t, contract, RECLAIM_CONTEST, at)?;
        signal_contest_tx(conn, contract, &dispute, at)?;
    }
    event_tx(
        conn,
        &t.id,
        Some(actor),
        "reclaim_contested",
        json!({}),
        None,
        at,
    )?;
    by_id_tx(conn, termination)
}

/// The most this dispute may refund, when it decides a reclaim.
pub(crate) fn dispute_cap_tx(conn: &Connection, dispute: &str) -> Result<Option<i64>, AppError> {
    conn.query_row(
        "SELECT cap_units FROM client_reclaim_compensations WHERE dispute_id=?1",
        params![dispute],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_error("read Client reclaim cap"))
}

/// Write a decided dispute back, whoever decided it.
pub(crate) fn resolved_tx(
    conn: &Connection,
    dispute: &str,
    refund_units: i64,
    at: &str,
) -> Result<(), AppError> {
    let Some((id, contested)) = conn
        .query_row(
            "SELECT termination_id,state='contested' FROM client_reclaim_compensations WHERE dispute_id=?1",
            params![dispute],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(db_error("find decided Client reclaim"))?
    else {
        return Ok(());
    };
    conn.execute(
        "UPDATE client_reclaim_compensations SET state=?2,paid_units=?3,settled_at=?4
         WHERE termination_id=?1",
        params![
            id,
            if contested { "resolved" } else { "paid" },
            refund_units,
            at
        ],
    )
    .map_err(db_error("record paid Client reclaim compensation"))?;
    event_tx(
        conn,
        &id,
        None,
        "reclaim_compensation",
        json!({"awardUnits":refund_units.to_string()}),
        None,
        at,
    )?;
    if contested && refund_units > 0 {
        notify_paid_tx(conn, &by_id_tx(conn, &id)?, &["provider"], at)?;
    }
    Ok(())
}

/// What the Owner needs next to a service dispute of a reclaimed rental.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReclaimContext {
    termination_id: String,
    /// `deciding`: this dispute decides it. `waiting`: it follows this dispute.
    state: &'static str,
    #[serde(serialize_with = "serialize_units")]
    cap_units: i64,
    violation: bool,
    seller_note: String,
}

pub(crate) fn dispute_context_tx(
    conn: &Connection,
    dispute: &str,
    contract: &str,
) -> Result<Option<ReclaimContext>, AppError> {
    let mut found = conn
        .query_row(
        "SELECT w.termination_id,w.dispute_id IS ?1,w.cap_units,w.contest_until IS NOT NULL,t.claim
         FROM client_reclaim_compensations w JOIN client_market_terminations t ON t.id=w.termination_id
         WHERE w.contract_id=?2 AND (w.dispute_id=?1 OR (w.dispute_id IS NULL
            AND w.state IN ('pending','contested')
            AND EXISTS(SELECT 1 FROM market_service_disputes d WHERE d.id=?1 AND d.status='open')))",
        params![dispute, contract],
        |r| {
            Ok(ReclaimContext {
                termination_id: r.get(0)?,
                state: if r.get(1)? { "deciding" } else { "waiting" },
                cap_units: r.get(2)?,
                violation: r.get(3)?,
                seller_note: r.get(4)?,
            })
        },
    )
    .optional()
    .map_err(db_error("read reclaim behind service dispute"))?;
    if let Some(c) = found.as_mut().filter(|c| c.state == "deciding") {
        c.cap_units = payable_tx(conn, contract, c.cap_units)?;
    }
    Ok(found)
}

/// What taking a running rental back now would cost its seller.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReclaimEstimate {
    pub(crate) rate_bps: i64,
    #[serde(serialize_with = "serialize_units")]
    pub(crate) cap_units: i64,
    /// The part this rental's refundable income covers right now.
    #[serde(serialize_with = "serialize_units")]
    pub(crate) payable_units: i64,
}

/// One read for every rental on the page, keyed by contract. Rentals under the
/// old terms, in a trial or without an open paid period are absent.
pub(crate) fn estimates_tx(
    conn: &Connection,
    contracts: &[&str],
) -> Result<HashMap<String, ReclaimEstimate>, AppError> {
    if contracts.is_empty() {
        return Ok(HashMap::new());
    }
    let mut s = conn
        .prepare(&format!(
            "SELECT c.id,p.amount_units,t.rate_bps FROM json_each(?1) ids
             JOIN market_platform_contracts c ON c.id=ids.value AND c.product_kind='client_host'
             JOIN market_platform_periods p ON p.contract_id=c.id AND p.sequence=c.current_period_sequence
             JOIN client_termination_period_terms t ON t.period_id=p.id
             WHERE c.paid_started_at IS NOT NULL AND p.status='open'
               AND c.buyer_user_id!=c.provider_user_id AND {APPLIES}"
        ))
        .map_err(db_error("prepare Client reclaim estimates"))?;
    let rows = s
        .query_map(params![json!(contracts).to_string()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(db_error("query Client reclaim estimates"))?
        .collect::<crate::db::Result<Vec<_>>>()
        .map_err(db_error("read Client reclaim estimates"))?;
    let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let left = refundable_by_contract_tx(conn, &ids)?;
    Ok(rows
        .iter()
        .filter_map(|(id, amount, rate_bps)| {
            let cap = cap_units(*amount, *rate_bps);
            (cap > 0).then(|| {
                (
                    id.clone(),
                    ReclaimEstimate {
                        rate_bps: *rate_bps,
                        cap_units: cap,
                        payable_units: floor_minor(cap.min(left.get(id).copied().unwrap_or(0))),
                    },
                )
            })
        })
        .collect())
}

/// What early reclaims already took from each contract's earnings, in one read.
pub(crate) fn paid_tx(
    conn: &Connection,
    contracts: &[&str],
) -> Result<HashMap<String, i64>, AppError> {
    if contracts.is_empty() {
        return Ok(HashMap::new());
    }
    let mut s = conn
        .prepare(
            "SELECT w.contract_id,w.paid_units FROM json_each(?1) ids
             JOIN client_reclaim_compensations w ON w.contract_id=ids.value WHERE w.paid_units>0",
        )
        .map_err(db_error("prepare paid Client reclaim compensation"))?;
    s.query_map(params![json!(contracts).to_string()], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .map_err(db_error("query paid Client reclaim compensation"))?
    .collect::<crate::db::Result<_>>()
    .map_err(db_error("read paid Client reclaim compensation"))
}

/// What the tenant reads while the reclaim is still on its way.
pub(crate) fn upcoming_tx(
    conn: &Connection,
    lease: &str,
    payload: &mut serde_json::Value,
) -> Result<(), AppError> {
    let found: Option<(String, bool)> = conn
        .query_row(
            "SELECT c.id,r.reclaim_reason IS 'tenant_violation' FROM online_client_leases r
             JOIN market_platform_contracts c ON c.product_kind='client_host' AND c.product_ref=r.id
             JOIN market_platform_periods p ON p.contract_id=c.id AND p.sequence=c.current_period_sequence
             WHERE r.id=?1 AND r.reclaim_reason IS NOT 'idle' AND r.reclaim_effective_at<unixepoch(p.period_end)",
            params![lease],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_error("read upcoming Client reclaim"))?;
    let Some((contract, violation)) = found else {
        return Ok(());
    };
    let Some(estimate) = estimates_tx(conn, &[&contract])?.remove(&contract) else {
        return Ok(());
    };
    if violation {
        payload["reclaimViolation"] = json!(true);
    } else {
        payload["reclaimPayUnits"] = json!(estimate.payable_units.to_string());
    }
    Ok(())
}

/// The audit's view: what was paid is exactly what its one dispute refunded.
pub(super) fn evidence_valid_tx(conn: &Connection, termination: &str) -> Result<bool, AppError> {
    conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM client_reclaim_compensations w
            JOIN client_market_terminations t ON t.id=w.termination_id
            LEFT JOIN market_service_disputes d ON d.id=w.dispute_id
            WHERE w.termination_id=?1 AND (w.contract_id IS NOT t.contract_id
              OR t.reason!='provider_reclaim'
              OR w.paid_units!=COALESCE(d.refunded_units,0)
              OR (d.id IS NOT NULL AND (d.contract_id!=w.contract_id
                  OR d.reason_code!=CASE WHEN w.contest_until IS NULL THEN ?2 ELSE ?3 END
                  OR (d.status='resolved')!=(w.settled_at IS NOT NULL)))))",
        params![termination, RECLAIM_PAY, RECLAIM_CONTEST],
        |r| r.get(0),
    )
    .map_err(db_error("verify Client reclaim compensation"))
}

#[cfg(test)]
pub(super) mod tests;
