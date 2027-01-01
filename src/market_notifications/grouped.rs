//! A short collection window on the original outbox row. Only notices created
//! with per-item keys participate. Historical payloads stay untouched.
use super::*;
use chrono::TimeDelta;

#[cfg(test)]
mod tests;

const ENDED: &str = "share_daily_ended";
const EXIT: &str = "share_daily_exit_available";
const HOLD: &str = "token_restricted";

// Idempotency keys belong to the outbox, never to either public feed.
pub(crate) fn strip_group_keys(event: &str, p: &mut Value) {
    if !matches!(event, ENDED | EXIT | HOLD) {
        return;
    }
    if let Some(fields) = p.as_object_mut() {
        fields.remove("dedupeKey");
        if let Some(parts) = fields.get_mut("items").and_then(Value::as_array_mut) {
            for part in parts.iter_mut().filter_map(Value::as_object_mut) {
                part.remove("dedupeKey");
            }
        }
    }
}

// The first key is already unique. Only expand a batch on a potential
// replay, and check the exact item key before suppressing an insert.
const SEEN: &str = "SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE dedupe_key=?1)
    OR EXISTS(SELECT 1 FROM market_notification_outbox INDEXED BY idx_market_notification_outbox_recipient
      WHERE recipient_user_id=?2 AND created_at>=?6 AND event_kind=?3 AND audience=?4
        AND CASE WHEN instr(payload_json,?5)>0 AND json_valid(payload_json) THEN
          EXISTS(SELECT 1 FROM json_each(payload_json,'$.items') AS part
            WHERE part.type='object' AND part.value->>'dedupeKey'=?1)
        END)";

// Bound the recipient index by the original event, never the replay clock.
// Closing and restriction records are immutable. Exit and unsold listing
// keys include the time. Unknown formats still check the whole recipient.
fn earliest(
    c: &Connection,
    event: &str,
    key: &str,
    p: &Value,
    window: TimeDelta,
) -> Result<String, AppError> {
    let origin = match event {
        ENDED if key.starts_with("share_daily:") => c
            .query_row(
                "SELECT (SELECT created_ms FROM share_daily_events
             WHERE subject=?1 AND kind='closing' ORDER BY seq DESC LIMIT 1)",
                params![p["subscriptionId"].as_str()],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .and_then(DateTime::from_timestamp_millis),
        HOLD if key.starts_with("token:") => c
            .query_row(
                "SELECT (SELECT created_ms FROM token_market_audit
             WHERE seq=?1 AND subject=?2 AND action='restrict')",
                params![key.rsplit(':').nth(1), p["orderId"].as_str()],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .and_then(DateTime::from_timestamp_millis),
        EXIT if key.starts_with("share_daily:") => key
            .rsplit_once(':')
            .and_then(|(_, ms)| ms.parse().ok())
            .and_then(DateTime::from_timestamp_millis),
        ENDED if key.starts_with("client_gone:") => p["shareId"]
            .as_str()
            .and_then(|id| key.strip_prefix(&format!("client_gone:{id}:")))
            .and_then(|time| parse(time).ok()),
        _ => None,
    };
    Ok(origin
        .and_then(|t| t.checked_sub_signed(window))
        .map(|t| t.to_rfc3339())
        .unwrap_or_default())
}

// Move the read boundary forward without changing the event id or timestamp.
// A mark-all from before the append must not acknowledge the new item.
const APPEND: &str = "UPDATE market_notification_outbox
    SET rowid=(SELECT max(rowid)+1 FROM market_notification_outbox),
        payload_json=CASE WHEN json_type(payload_json,'$.items')='array'
          THEN json_insert(payload_json,'$.items[#]',json(?7))
          ELSE json_object('role',?2,'reason',?4,'items',json_array(json(payload_json),json(?7))) END
    WHERE rowid=(
      SELECT rowid FROM market_notification_outbox INDEXED BY idx_market_notification_outbox_recipient
      WHERE recipient_user_id=?1 AND created_at>=?5 AND audience=?2 AND event_kind=?3
        AND status='queued' AND attempts=0 AND read_at IS NULL AND julianday(next_attempt_at)>julianday(?6)
        AND CASE WHEN json_valid(payload_json) THEN
          payload_json->>'role'=?2 AND (?3='token_restricted' OR payload_json->>'reason' IS ?4)
          AND CASE WHEN json_type(payload_json,'$.items') IS NULL THEN
            payload_json->>'dedupeKey'=dedupe_key AND coalesce(payload_json->>'trial',0)!=1
          ELSE json_type(payload_json,'$.items')='array'
            AND json_array_length(payload_json,'$.items') BETWEEN 2 AND 199
            AND json_extract(payload_json,'$.items[0].dedupeKey')=dedupe_key
            AND json_type(payload_json,'$.items[#-1].dedupeKey')='text' END
        END
      ORDER BY created_at DESC,id DESC LIMIT 1)";

fn parse(stamp: &str) -> Result<DateTime<Utc>, AppError> {
    DateTime::parse_from_rfc3339(stamp)
        .map(|t| t.to_utc())
        .map_err(|_| AppError::Internal("invalid notification time".into()))
}

// A sibling may still be retrying when the first successful receipt arrives.
pub(super) fn hold_until(
    c: &Connection,
    user: &str,
    except: &str,
) -> Result<Option<DateTime<Utc>>, AppError> {
    let sent: Option<String> = c.query_row(
        "SELECT max(coalesce(d.sent_at,n.sent_at))
         FROM market_notification_outbox n INDEXED BY idx_market_notification_outbox_recipient
         LEFT JOIN market_notification_deliveries d ON d.event_id=n.id AND d.status='sent'
         WHERE n.recipient_user_id=?1 AND n.event_kind='token_restricted'
           AND n.audience='provider' AND n.id!=?2
           AND julianday(coalesce(d.sent_at,n.sent_at)) IS NOT NULL",
        params![user, except],
        |r| r.get(0),
    )?;
    sent.as_deref()
        .map(parse)
        .transpose()
        .map(|t| t.and_then(|v| v.checked_add_signed(TimeDelta::hours(1))))
}

/// False returns control to the ordinary single-event insert, including on a
/// failed statement. Never propagate an optional merge into the money event.
#[allow(clippy::too_many_arguments)]
pub(super) fn enqueue_tx(
    c: &Connection,
    user: &str,
    role: &str,
    event: &str,
    key: &str,
    p: &Value,
    time: &str,
    insert: impl FnOnce(&Value, &str) -> Result<usize, AppError>,
) -> bool {
    let eligible = match event {
        ENDED => p["trial"] != true && p["reason"] != "exit" && p["reason"].is_string(),
        EXIT => role == "buyer",
        HOLD => true,
        _ => return false,
    };
    let queue = || -> Result<(), AppError> {
        let window = TimeDelta::seconds(if event == HOLD { 3600 } else { 90 });
        let start = earliest(c, event, key, p, window)?;
        if c.query_row(
            SEEN,
            params![key, user, event, role, json!(key).to_string(), start],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        if !eligible || p["role"] != role || p.get("items").is_some() {
            insert(p, time)?;
            return Ok(());
        }
        let mut part = p.clone();
        if let Some(fields) = part.as_object_mut() {
            fields.remove("buyerEmail");
        }
        part["dedupeKey"] = json!(key);
        let now = parse(time)?;
        let mut due = now
            .checked_add_signed(TimeDelta::seconds(90))
            .ok_or_else(|| AppError::Internal("invalid notification deadline".into()))?;
        let since = now
            .checked_sub_signed(window)
            .map(|t| t.to_rfc3339())
            .unwrap_or_default();
        let reason = (event != HOLD).then(|| p["reason"].as_str()).flatten();
        if c.execute(
            APPEND,
            params![user, role, event, reason, since, time, part.to_string()],
        )? == 0
        {
            if event == HOLD
                && role == "provider"
                && let Some(after) = hold_until(c, user, "")?
            {
                due = due.max(after);
            }
            insert(&part, &due.to_rfc3339())?;
        }
        Ok(())
    };
    if c.execute_batch("SAVEPOINT grouped_notice").is_err() {
        return false;
    }
    if queue().is_err() || c.execute_batch("RELEASE grouped_notice").is_err() {
        let _ = c.execute_batch("ROLLBACK TO grouped_notice; RELEASE grouped_notice");
        tracing::warn!("could not group notification, queueing separately");
        return false;
    }
    true
}
