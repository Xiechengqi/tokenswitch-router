//! A room owner's replies to people who actually spoke in the public chat.
use super::*;
use crate::store::client_chat::termination_chat_participant_tx;

#[cfg(test)]
mod tests;

struct Reply {
    room: String,
    installation: String,
    label: String,
    owner: String,
    name: String,
    generation: i64,
    archived: bool,
    seq: i64,
}

// Keep the anchor even after moderation deletes it. Earlier visible replies in
// the same batch can still be sent, but never under a different owner.
fn reply_tx(c: &Connection, seq: i64) -> Result<Option<Reply>, AppError> {
    Ok(c.query_row(
        "SELECT r.id,r.installation_id,r.client_label_snapshot,m.author_user_id,m.author_label,
                r.owner_generation,r.status='archived'
         FROM chat_messages m JOIN chat_rooms r ON r.id=m.room_id
         LEFT JOIN installations i ON i.id=r.installation_id
         WHERE m.seq=?1 AND m.author_kind='user' AND
           ((r.status='active' AND i.lifecycle='active' AND i.owner_verified_at IS NOT NULL
             AND lower(trim(i.owner_email))=lower(r.owner_email_snapshot)
             AND m.author_email=lower(r.owner_email_snapshot))
            OR (r.status='archived' AND coalesce(r.owner_user_id_snapshot=m.author_user_id,
                m.author_email=lower(r.owner_email_snapshot))))",
        params![seq],
        |r| {
            Ok(Reply {
                room: r.get(0)?,
                installation: r.get(1)?,
                label: r.get(2)?,
                owner: r.get(3)?,
                name: r.get(4)?,
                generation: r.get(5)?,
                archived: r.get(6)?,
                seq,
            })
        },
    )
    .optional()?)
}

fn recipients_tx(
    c: &Connection,
    reply: &Reply,
    at: DateTime<Utc>,
) -> Result<Vec<String>, AppError> {
    if reply.archived {
        if !termination_chat_participant_tx(c, &reply.installation, &reply.owner)? {
            return Ok(Vec::new());
        }
        let other = c
            .query_row(
                "SELECT u.id FROM client_market_terminations t JOIN users u
                ON u.id IN (t.buyer_user_id,t.provider_user_id)
             WHERE t.installation_id=?1 AND u.id!=?2 AND u.status='active'
               AND u.email_verified_at IS NOT NULL",
                params![reply.installation, reply.owner],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        return Ok(other.into_iter().collect());
    }
    // Visits can be removed independently of messages and are never evidence
    // of participation. Sequence breaks ties between simultaneous questions.
    let mut stmt = c.prepare(
        "SELECT m.author_user_id FROM chat_messages m JOIN users u ON u.id=m.author_user_id
         WHERE m.room_id=?1 AND m.author_user_id!=?2 AND m.author_kind='user'
           AND m.status='visible' AND m.seq<?3
           AND julianday(m.created_at) BETWEEN julianday(?4)-30 AND julianday(?4)
           AND u.status='active' AND u.email_verified_at IS NOT NULL
         GROUP BY m.author_user_id ORDER BY max(julianday(m.created_at)) DESC,max(m.seq) DESC LIMIT 50",
    )?;
    Ok(stmt
        .query_map(
            params![reply.room, reply.owner, reply.seq, at.to_rfc3339()],
            |r| r.get(0),
        )?
        .collect::<Result<Vec<_>, _>>()?)
}

// Isolate the whole fan-out. A partial set of notices must not escape, and
// neither a database error nor the text that triggered it belongs in the log.
fn best_effort(c: &Connection, work: impl FnOnce() -> Result<(), AppError>) {
    if c.execute_batch("SAVEPOINT chat_reply").is_err() {
        tracing::warn!("chat reply notification savepoint unavailable");
        return;
    }
    if work().is_err() || c.execute_batch("RELEASE chat_reply").is_err() {
        let _ = c.execute_batch("ROLLBACK TO chat_reply; RELEASE chat_reply");
        tracing::warn!("chat reply notification update failed");
    }
}

pub(crate) fn on_message_tx(c: &Connection, seq: i64, now: DateTime<Utc>) {
    best_effort(c, || enqueue_tx(c, seq, now));
}

fn parse(time: &str) -> Result<DateTime<Utc>, AppError> {
    DateTime::parse_from_rfc3339(time)
        .map(|t| t.to_utc())
        .map_err(|_| AppError::Internal("invalid chat notification time".into()))
}

// The aggregate can still be queued while one of its two channels has
// succeeded. Use the channel receipt when available, even across restarts.
fn previous_send_tx(
    c: &Connection,
    user: &str,
    room: &str,
    first: i64,
    seq: i64,
) -> Result<(i64, Option<DateTime<Utc>>), AppError> {
    let (through, sent): (i64, Option<String>) = c.query_row(
        "SELECT coalesce(max(json_extract(n.payload_json,'$.lastSeq')),0),
                max(coalesce(d.sent_at,n.sent_at))
         FROM market_notification_outbox n LEFT JOIN market_notification_deliveries d
           ON d.event_id=n.id AND d.status='sent'
         WHERE n.object_kind='chat_room' AND n.object_id=?1 AND n.event_kind='chat_reply'
           AND n.recipient_user_id=?2 AND json_extract(n.payload_json,'$.lastSeq')>=?3
           AND json_extract(n.payload_json,'$.lastSeq')<?4
           AND (d.sent_at IS NOT NULL OR n.sent_at IS NOT NULL)",
        params![room, user, first, seq],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((through, sent.as_deref().map(parse).transpose()?))
}

fn enqueue_tx(c: &Connection, seq: i64, now: DateTime<Utc>) -> Result<(), AppError> {
    use sha2::{Digest, Sha256};
    let Some(reply) = reply_tx(c, seq)? else {
        return Ok(());
    };
    if !share_account::safe_id(&reply.installation) || !share_account::safe_id(&reply.name) {
        return Ok(());
    }
    let label = reply.label.trim();
    let label =
        (share_account::safe_id(label) && label != reply.installation && !label.contains("://"))
            .then_some(label);
    let stamp = now.to_rfc3339();
    for user in recipients_tx(c, &reply, now)? {
        // Give each update a fresh rowid: a mark-all opened before the new
        // reply must not acknowledge it. Keep earlier receipts for the hour.
        let prior = c.query_row(
            "SELECT id,payload_json,CASE WHEN status='queued' AND attempts=0 THEN next_attempt_at END
             FROM market_notification_outbox WHERE object_kind='chat_room' AND object_id=?1
               AND event_kind='chat_reply' AND recipient_user_id=?2 AND read_at IS NULL
               AND json_extract(payload_json,'$.merged') IS NULL
             ORDER BY rowid DESC LIMIT 1",
            params![reply.room,user], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).optional()?;
        let mut first = seq;
        let mut count = 1;
        let mut due = now + chrono::Duration::minutes(2);
        if let Some((id, raw, pending)) = prior {
            let old: Value = serde_json::from_str(&raw).unwrap_or_default();
            if old["lastSeq"].as_i64().is_some_and(|last| last >= seq) {
                continue;
            }
            first = old["firstSeq"].as_i64().unwrap_or(seq);
            if old["generation"] == reply.generation && old["archived"] == reply.archived {
                count += old["count"].as_i64().unwrap_or(0);
                if old["count"] != 0
                    && let Some(next) = pending
                {
                    due = parse(&next)?;
                }
            }
            if let (_, Some(sent)) = previous_send_tx(c, &user, &reply.room, first, seq)? {
                due = due.max(sent + chrono::Duration::hours(1));
            }
            c.execute("UPDATE market_notification_outbox SET payload_json=json_set(payload_json,'$.merged',1),
                status=CASE WHEN status='queued' AND attempts=0 THEN 'suppressed' ELSE status END
                WHERE id=?1",params![id])?;
        }
        // The author and recipient IDs are private; a sequence is globally unique.
        let key = format!(
            "chat_reply:{seq}:{}",
            hex::encode(Sha256::digest(user.as_bytes()))
        );
        enqueue_user_notification_tx(
            c,
            "buyer",
            &user,
            "chat_reply",
            "chat_room",
            &reply.room,
            &key,
            json!({"installationId":reply.installation,"clientLabel":label,"name":reply.name,
                "count":count,"firstSeq":first,"lastSeq":seq,"generation":reply.generation,
                "archived":reply.archived}),
            &stamp,
        )?;
        let scheduled = c.execute(
            "UPDATE market_notification_outbox SET next_attempt_at=?2
             WHERE dedupe_key=?1 AND status='queued' AND attempts=0",
            params![key, due.to_rfc3339()],
        )?;
        if scheduled != 1 {
            return Err(AppError::Internal("chat reply was not scheduled".into()));
        }
    }
    Ok(())
}

// Keep the bell and delivery on the same read boundary. A visit alone isn't a
// read, and a partial page cannot dismiss a reply that arrived afterwards.
pub(crate) fn on_read_tx(c: &Connection, user: &str, room: &str, through: i64, now: DateTime<Utc>) {
    best_effort(c, || {
        c.execute(
            "UPDATE market_notification_outbox SET read_at=?4
             WHERE recipient_user_id=?1 AND object_kind='chat_room' AND object_id=?2
               AND event_kind='chat_reply' AND read_at IS NULL
               AND json_extract(payload_json,'$.lastSeq')<=?3",
            params![user, room, through, now.to_rfc3339()],
        )?;
        refresh_bells_tx(c, room, Some(user), now)
    });
}

// Each contributing outbox row is proof that this recipient qualified for that
// particular reply. Never scan old owner posts to reconstruct a missing event.
fn remaining_tx(
    c: &Connection,
    user: &str,
    room: &str,
    p: &Value,
    after: i64,
) -> Result<(i64, i64, Option<i64>), AppError> {
    Ok(c.query_row(
        "WITH replies AS (
            SELECT m.seq, m.seq>coalesce(v.last_read_seq,0) AND n.read_at IS NULL AS unread
            FROM market_notification_outbox n
            JOIN chat_messages m ON m.seq=json_extract(n.payload_json,'$.lastSeq') AND m.room_id=n.object_id
            LEFT JOIN chat_visits v ON v.user_id=n.recipient_user_id AND v.room_id=n.object_id
            WHERE n.object_kind='chat_room' AND n.object_id=?1 AND n.event_kind='chat_reply'
              AND n.recipient_user_id=?2 AND m.author_kind='user' AND m.status='visible'
              AND m.seq BETWEEN ?3 AND ?4 AND m.seq>?5
              AND json_extract(n.payload_json,'$.generation')=?6
              AND json_extract(n.payload_json,'$.archived')=?7)
         SELECT count(*),coalesce(sum(unread),0),max(CASE WHEN unread THEN seq END) FROM replies",
        params![room,user,p["firstSeq"].as_i64(),p["lastSeq"].as_i64(),after,p["generation"].as_i64(),p["archived"].as_bool()],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?)
}

fn refresh_bells_tx(
    c: &Connection,
    room: &str,
    user: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let mut stmt = c.prepare(
        "SELECT id,recipient_user_id,payload_json FROM market_notification_outbox
        WHERE object_kind='chat_room' AND object_id=?1 AND event_kind='chat_reply'
          AND (?2 IS NULL OR recipient_user_id=?2) AND read_at IS NULL
          AND json_extract(payload_json,'$.merged') IS NULL",
    )?;
    let rows = stmt
        .query_map(params![room, user], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (id, user, raw) in rows {
        let p: Value = serde_json::from_str(&raw).unwrap_or_default();
        let (visible, unread, _) = remaining_tx(c, &user, room, &p, 0)?;
        let count = if unread > 0 { unread } else { visible };
        if p["count"] != count || unread == 0 {
            c.execute("UPDATE market_notification_outbox SET payload_json=json_set(payload_json,'$.count',?2),
                read_at=CASE WHEN ?3=0 AND ?2>0 THEN ?4 ELSE read_at END WHERE id=?1",
                params![id,count,unread,now.to_rfc3339()])?;
        }
    }
    Ok(())
}

pub(crate) fn on_delete_tx(c: &Connection, seq: i64, now: DateTime<Utc>) {
    best_effort(c, || {
        let room = c.query_row(
            "SELECT room_id FROM chat_messages WHERE seq=?1",
            params![seq],
            |r| r.get::<_, String>(0),
        )?;
        refresh_bells_tx(c, &room, None, now)
    });
}

fn preview(body: &str) -> String {
    use std::sync::LazyLock;
    static URL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r#"(?i)(?:[a-z][a-z0-9+.-]*://|www\.|(?:[a-z0-9-]+\.)+[a-z]{2,}\b)[^\s<>"'，。！？、；：）】]*"#
    ).expect("chat preview URL pattern")
    });
    let masked = crate::notifications::mask_email_like_tokens(body);
    let text = URL.replace_all(&masked, "[链接]");
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(120)
        .collect()
}

pub(super) struct Current {
    pub count: i64,
    latest: i64,
    pub preview: String,
    pub defer: Option<DateTime<Utc>>,
}

impl Current {
    pub fn identify(&self, envelope: &mut Value) {
        // A changed count or latest visible message requires a new frozen
        // envelope and provider key. No part of the text is used as a key.
        envelope["chatReplies"] = json!([self.latest, self.count]);
    }
}

pub(super) fn current_tx(
    c: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<Option<Current>, AppError> {
    let p = &item.payload;
    let (Some(first), Some(last), Some(room)) = (
        p["firstSeq"].as_i64(),
        p["lastSeq"].as_i64(),
        p["notificationObjectId"].as_str(),
    ) else {
        return Ok(None);
    };
    let user = &item.recipient_user_id;
    let current: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox
        WHERE id=?1 AND recipient_user_id=?2 AND object_kind='chat_room' AND object_id=?3
          AND event_kind='chat_reply' AND read_at IS NULL AND status='claimed' AND attempts=?4
          AND json_extract(payload_json,'$.merged') IS NULL)",
        params![item.id, user, room, item.attempts],
        |r| r.get(0),
    )?;
    if !current {
        return Ok(None);
    }
    let Some(reply) = reply_tx(c, last)? else {
        return Ok(None);
    };
    let now = parse(time)?;
    if reply.room != room
        || p["installationId"] != reply.installation
        || p["generation"] != reply.generation
        || p["archived"] != reply.archived
        || !recipients_tx(c, &reply, now)?.contains(user)
    {
        return Ok(None);
    }
    let (after, sent) = previous_send_tx(c, user, room, first, last)?;
    let (_, count, Some(latest)) = remaining_tx(c, user, room, p, after)? else {
        return Ok(None);
    };
    let body = c.query_row(
        "SELECT body FROM chat_messages WHERE seq=?1 AND status='visible'",
        params![latest],
        |r| r.get::<_, String>(0),
    )?;
    Ok(Some(Current {
        count,
        latest,
        preview: preview(&body),
        defer: sent
            .map(|t| t + chrono::Duration::hours(1))
            .filter(|t| *t > now),
    }))
}
