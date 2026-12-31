//! A plan changes delivery and dispatch only. No availability samples or
//! settlement times are synthesized here.
use super::*;
use offers::Seller;
use serde::Deserialize;

mod api;
mod notices;
mod routing;
#[cfg(test)]
mod tests;
pub(crate) use api::router;
pub(crate) use notices::{copy, current_tx};
pub(crate) use routing::{refresh, snapshot};

const DURATIONS: [i64; 6] = [15, 30, 60, 120, 240, 480];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    client_id: String,
    request_key: String,
    start_ms: i64,
    duration_minutes: i64,
    reason: String,
}

enum Edit {
    Reschedule(i64, i64),
    Extend(i64),
    Cancel,
    Finish,
}

fn invalid_plan() -> AppError {
    invalid(
        "maintenance_invalid",
        "Invalid maintenance time or reason",
        json!({}),
    )
}

fn changed() -> AppError {
    conflict(
        "maintenance_changed",
        "Refresh the maintenance plan",
        json!({}),
    )
}

fn owner(c: &Connection, who: &Seller, client: &str) -> Result<()> {
    if !exists(
        c,
        "SELECT EXISTS(SELECT 1 FROM installations WHERE id=?1 AND lifecycle='active'
        AND owner_verified_at IS NOT NULL AND lower(trim(owner_email))=lower(trim(?2)))",
        params![client, who.email],
    )? {
        return Err(missing("Client"));
    }
    Ok(())
}

fn end_time(start: i64, minutes: i64, ts: i64) -> Result<i64> {
    if !(ts..=ts + 14 * DAY_MS).contains(&start) || !DURATIONS.contains(&minutes) {
        return Err(invalid_plan());
    }
    Ok(start + minutes * MINUTE_MS)
}

fn reminder(start: i64, ts: i64) -> Option<i64> {
    (start - ts > DAY_MS).then_some(start - HOUR_MS)
}

fn create(c: &Connection, who: &Seller, v: Create, ts: i64) -> Result<String> {
    let client = &v.client_id;
    owner(c, who, client)?;
    orders::check_key(&v.request_key)?;
    if !matches!(v.reason.as_str(), "upgrade" | "network" | "move" | "other") {
        return Err(invalid_plan());
    }
    if let Some((id, same)) = c.query_row(
        "SELECT id,installation_id=?3 AND start_ms=?4 AND end_ms-start_ms=?5*60000 AND reason=?6
         FROM market_maintenance WHERE seller=?1 AND request_key=?2",
        params![who.id,v.request_key,client,v.start_ms,v.duration_minutes,v.reason],
        |r| Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional()? {
        return if same { Ok(id) } else { Err(changed()) };
    }
    let end = end_time(v.start_ms, v.duration_minutes, ts)?;
    let id = id("maintenance");
    c.execute(
        "UPDATE market_maintenance SET status='finished',updated_ms=?2
        WHERE installation_id=?1 AND status='open' AND end_ms<=?2",
        params![client, ts],
    )?;
    if c.execute("INSERT INTO market_maintenance
        (id,installation_id,seller,request_key,start_ms,end_ms,reason,status,remind_ms,created_ms,updated_ms)
        VALUES(?1,?2,?3,?4,?5,?6,?7,'open',?8,?9,?9)
        ON CONFLICT(installation_id) WHERE status='open' DO NOTHING",
        params![id,client,who.id,v.request_key,v.start_ms,end,v.reason,reminder(v.start_ms,ts),ts])? == 0 {
        return Err(changed());
    }
    notices::notify(c, &id, "scheduled", ts)?;
    Ok(id)
}

fn edit(c: &Connection, who: &Seller, id: &str, revision: i64, edit: Edit, ts: i64) -> Result<()> {
    let (client,start,end,extended,rev,last) = c.query_row(
        "SELECT installation_id,start_ms,end_ms,extended,revision,last_change_day FROM market_maintenance
         WHERE id=?1 AND seller=?2 AND status='open'",
        params![id,who.id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,
            r.get::<_,bool>(3)?,r.get::<_,i64>(4)?,r.get::<_,Option<i64>>(5)?)))
        .optional()?.ok_or_else(||missing("Maintenance"))?;
    owner(c, who, &client)?;
    if rev != revision || ts >= end {
        return Err(changed());
    }
    let (start, end, status, extended, action) = match edit {
        Edit::Cancel if ts < start => (start, end, "cancelled", false, Some("cancelled")),
        Edit::Reschedule(at, min) if ts < start => {
            let until = end_time(at, min, ts)?;
            if (at, until) == (start, end) {
                return Err(invalid_plan());
            }
            (at, until, "open", false, Some("changed"))
        }
        Edit::Extend(min) if ts >= start && !extended => {
            if !DURATIONS.contains(&min) || end + min * MINUTE_MS > start + 8 * HOUR_MS {
                return Err(invalid_plan());
            }
            (start, end + min * MINUTE_MS, "open", true, Some("extended"))
        }
        Edit::Finish if ts >= start => (start, ts, "finished", extended, None),
        _ => return Err(changed()),
    };
    let rescheduled = action == Some("changed");
    // A start within the hour leaves no room for the reminder below.
    let notify = !rescheduled || rev <= 2 || last != Some(day_of(ts)) || start - ts <= HOUR_MS;
    // Buyers who were not told about the last change always hear the new time.
    let next = match (rescheduled, notify) {
        (true, false) => Some(start - HOUR_MS),
        (true, true) => reminder(start, ts),
        _ => None,
    };
    c.execute(
        "UPDATE market_maintenance SET start_ms=?2,end_ms=?3,status=?4,extended=?5,
        revision=revision+1,updated_ms=?6,remind_ms=?7,last_change_day=?8 WHERE id=?1",
        params![
            id,
            start,
            end,
            status,
            extended,
            ts,
            next,
            if rescheduled { Some(day_of(ts)) } else { last }
        ],
    )?;
    if let Some(action) = action.filter(|_| notify) {
        notices::notify(c, id, action, ts)?;
    }
    Ok(())
}

// The reminder and its durable cursor commit together. On restart only future
// starts still inside their one-hour lead time are eligible.
pub(super) fn advance(c: &Connection, ts: i64) -> Result<()> {
    let due = rows(
        c,
        "SELECT id FROM market_maintenance WHERE status='open'
        AND (end_ms<=?1 OR remind_ms<=?1)",
        params![ts],
        |r| r.get::<_, String>(0),
    )?;
    for id in due {
        atomic(c, |c| {
            let remind = c
                .query_row(
                    "UPDATE market_maintenance SET remind_ms=NULL,
                status=CASE WHEN end_ms<=?2 THEN 'finished' ELSE status END
                WHERE id=?1 AND status='open' AND (end_ms<=?2 OR remind_ms<=?2)
                RETURNING start_ms>?2",
                    params![id, ts],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?;
            if remind == Some(true) {
                notices::notify(c, &id, "reminder", ts)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// A notice has its own clock. Always use the real incident for identity,
/// refunds and exit. An early finish shortens the mute interval as well.
pub(crate) fn overlap(c: &Connection, client: &str, since: i64, until: i64) -> Result<Option<i64>> {
    Ok(c.batch_row(crate::db::By::Client,
        "SELECT max(end_ms),installation_id FROM market_maintenance
         WHERE installation_id IN (SELECT value FROM json_each(?1)) AND status IN ('open','finished')
           AND start_ms<=?2 AND end_ms>start_ms GROUP BY installation_id",
        params![client,until], |r| r.get(0)).optional()?.filter(|end|*end>since))
}

pub(crate) fn lease_overlap(
    c: &Connection,
    lease: &str,
    since: i64,
    until: i64,
) -> Result<Option<i64>> {
    let client: String = c.query_row(
        "SELECT installation_id FROM online_client_leases WHERE id=?1",
        params![lease],
        |r| r.get(0),
    )?;
    overlap(c, &client, since * 1000, until * 1000)
}

/// Only for display on legacy seats and the owner's Client list. Unknown
/// samples do not establish a continuous outage.
pub(crate) fn offline_since(c: &Connection, client: &str, ts: i64) -> Result<Option<i64>> {
    Ok(c.query_row(
        "SELECT min(checked_at)*1000 FROM installation_health_checks
         WHERE installation_id=?1 AND status='unhealthy' AND checked_at<=?2
           AND checked_at>coalesce((SELECT checked_at FROM installation_health_checks
             WHERE installation_id=?1 AND checked_at<=?2 AND status!='unhealthy'
             ORDER BY checked_at DESC LIMIT 1),0)",
        params![client, ts / 1000],
        |r| r.get(0),
    )?)
}

// No installation identifiers, seller details or internal plan IDs in public views.
pub(crate) fn view(
    c: &Connection,
    client: &str,
    ts: i64,
    buyer: Option<&str>,
    down: Option<i64>,
) -> Result<Option<Value>> {
    let mut plan = c.batch_row(crate::db::By::Client,"SELECT start_ms,end_ms,reason,installation_id FROM market_maintenance
        WHERE installation_id IN (SELECT value FROM json_each(?1)) AND status='open' AND end_ms>?2 AND (?3 OR start_ms<=?4)",
        params![client,ts,buyer.is_some(),ts+3*DAY_MS],|r| Ok(json!({
            "startMs":r.get::<_,i64>(0)?,"endMs":r.get::<_,i64>(1)?,"reason":r.get::<_,String>(2)?
        }))).optional()?;
    if let Some(user) = buyer {
        if let Some(p) = &mut plan {
            if p["startMs"].as_i64().is_some_and(|v| v <= ts) {
                p["switched"] = json!(snapshot().switched(client, user));
            }
        } else if let Some(since) = down
            && let Some(end) = overlap(c, client, since, ts)?
        {
            plan = Some(json!({"overdue":true,"endMs":end}));
        }
    }
    Ok(plan)
}
