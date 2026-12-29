//! Recovery for Client and chat mail. Both queues initially have not_before <=
//! created_at (for chat it is the end of a closed aggregation window). Only a
//! platform refusal moves that lower bound forward, independently of subsequent
//! backoff, claim expiry, configuration changes and human-readable errors.
use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use super::NotificationTemplateContext;
use crate::db::{Connection, params};
use crate::error::AppError;

// Same rolling limits as market_notifications::delivery, per queue.
const BACKLOG_PER_HOUR: i64 = 20;
const BACKLOG_PER_DAY: i64 = 50;
const RETRY_SUFFIX: &str = ":resend:";

#[derive(Clone, Copy)]
pub(crate) enum EmailQueue {
    Client,
    Chat,
}

impl EmailQueue {
    fn table(self) -> &'static str {
        match self {
            Self::Client => "notification_deliveries",
            Self::Chat => "chat_email_deliveries",
        }
    }

    // The enclosing finish transaction checks claim ownership and records the
    // original error. Refund only this request, never a previous uncertain one.
    pub(crate) fn reject_tx(
        self,
        conn: &Connection,
        id: &str,
        worker: &str,
        now: DateTime<Utc>,
    ) -> Result<(&'static str, Option<DateTime<Utc>>), AppError> {
        let next = now + Duration::minutes(10);
        let created = conn.query_row(
            &format!(
                "UPDATE {} SET attempts = attempts - 1,
                     not_before = CASE WHEN not_before > created_at THEN not_before ELSE ?3 END
                 WHERE id = ?1 AND status = 'claimed' AND claim_owner = ?2 AND attempts > 0
                 RETURNING created_at",
                self.table()
            ),
            params![id, worker, next.to_rfc3339()],
            |r| r.get::<_, String>(0),
        )?;
        let deadline = created
            .parse::<DateTime<Utc>>()
            .map_err(|_| AppError::Internal("invalid email creation time".into()))?
            + Duration::hours(24);
        Ok(if now >= deadline {
            ("dead_letter", None)
        } else {
            ("retry", Some(next.min(deadline)))
        })
    }

    // Expire even when the next retry, a missing configuration or the backlog
    // budget would otherwise keep the row out of the claim query.
    pub(crate) fn expire_tx(self, conn: &Connection, now: DateTime<Utc>) -> Result<(), AppError> {
        let scope = match self {
            Self::Client => "channel = 'email' AND",
            Self::Chat => "",
        };
        let timestamp = now.to_rfc3339();
        let expired = conn.execute(
            &format!(
                "UPDATE {} SET status = 'dead_letter', next_attempt_at = NULL,
                     claim_owner = NULL, claim_expires_at = NULL, updated_at = ?1
                 WHERE {scope} not_before > created_at AND created_at <= ?2
                   AND (status IN ('retry','blocked_config')
                        OR (status = 'claimed' AND claim_expires_at <= ?1))",
                self.table()
            ),
            params![timestamp, (now - Duration::hours(24)).to_rfc3339()],
        )?;
        if expired > 0 {
            match self {
                Self::Chat => conn.execute(
                    "UPDATE chat_email_events SET status = 'dead_letter', updated_at = ?1
                     WHERE status = 'batched' AND id IN (
                        SELECT i.event_id FROM chat_email_delivery_items i
                        JOIN chat_email_deliveries d ON d.id = i.delivery_id
                        WHERE d.status = 'dead_letter' AND d.updated_at = ?1)",
                    params![timestamp],
                )?,
                Self::Client => conn.execute(
                    "UPDATE notification_delivery_attempts
                     SET status = CASE WHEN status = 'started' THEN 'failed' ELSE 'cancelled' END,
                         finished_at = ?1
                     WHERE status IN ('reserved','started') AND delivery_id IN (
                        SELECT id FROM notification_deliveries
                        WHERE status = 'dead_letter' AND channel = 'email' AND updated_at = ?1)",
                    params![timestamp],
                )?,
            };
        }
        Ok(())
    }

    pub(crate) fn backlog_is_full_tx(
        self,
        conn: &Connection,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AppError> {
        // Count a delivery once, including concurrent claims and potentially
        // accepted requests. A definitive refusal releases its reservation.
        let scope = match self {
            Self::Client => "channel = 'email' AND",
            Self::Chat => "",
        };
        let (hour, day): (i64, i64) = conn.query_row(
            &format!(
                "SELECT COUNT(CASE WHEN COALESCE(sent_at, updated_at) > ?1 THEN 1 END), COUNT(*)
                 FROM {} WHERE {scope} not_before > created_at AND id != ?3
                   AND updated_at > ?2 AND COALESCE(sent_at, updated_at) > ?2
                   AND (status = 'sent' OR (status = 'claimed' AND claim_expires_at > ?4)
                        OR (status IN ('retry','dead_letter') AND attempts > 0))",
                self.table()
            ),
            params![
                (now - Duration::hours(1)).to_rfc3339(),
                (now - Duration::days(1)).to_rfc3339(),
                id,
                now.to_rfc3339()
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(hour >= BACKLOG_PER_HOUR || day >= BACKLOG_PER_DAY)
    }

    // Called in the claim transaction, before charging this attempt. A crash
    // after charging leaves attempts > 0 and permanently freezes the request.
    pub(crate) fn refresh_tx(
        self,
        conn: &Connection,
        id: &str,
        template: &NotificationTemplateContext,
    ) -> Result<(), AppError> {
        let key = conn.query_row(
            &format!("SELECT idempotency_key FROM {} WHERE id = ?1", self.table()),
            params![id],
            |r| r.get::<_, String>(0),
        )?;
        let base = key
            .split_once(RETRY_SUFFIX)
            .map_or(key.as_str(), |(base, _)| base);
        let key = format!("{base}{RETRY_SUFFIX}{}", Uuid::new_v4());
        let payload = match self {
            Self::Client => {
                ", template_fingerprint = ?5,
                payload_json = json_object('from', ?2, 'replyTo', ?3, 'subject', subject,
                                           'html', html_body, 'text', text_body)"
            }
            Self::Chat => "",
        };
        let sql = format!(
            "UPDATE {} SET from_address = ?2, reply_to = ?3, idempotency_key = ?4 {payload}
             WHERE id = ?1 AND attempts = 0 AND not_before > created_at
               AND sent_at IS NULL AND provider_message_id IS NULL",
            self.table()
        );
        let params = match self {
            Self::Client => params![
                id,
                template.sender,
                template.reply_to,
                key,
                template.delivery_config_fingerprint
            ],
            Self::Chat => params![id, template.sender, template.reply_to, key],
        };
        conn.execute(&sql, params)?;
        Ok(())
    }
}
