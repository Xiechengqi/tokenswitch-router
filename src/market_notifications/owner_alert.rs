//! Operator email is a fallback for an existing incident, never a second bell event.
use super::*;
use crate::alerting::{AlertingService, store::owner_alerts::OwnerAlert};
use crate::config::Config;
use crate::store::AppStore;
use std::collections::HashSet;

#[derive(Debug)]
pub(crate) struct OwnerMail {
    pub configured: bool,
    derived_address: Option<String>,
}

impl OwnerMail {
    pub(crate) fn new(config: &Config) -> Self {
        Self {
            configured: delivery::configured_sender(config).is_some(),
            derived_address: config.default_admin_email(),
        }
    }

    fn recipients_tx(
        &self,
        conn: &Connection,
        admins: &HashSet<String>,
    ) -> Result<Vec<(String, String)>, AppError> {
        let mut query = conn.prepare(
            "SELECT id, email_normalized FROM users
             WHERE email_normalized IN (SELECT value FROM json_each(?1))
               AND email_normalized IS NOT ?2 AND email_normalized!=''
               AND status='active' AND email_verified_at IS NOT NULL AND trim(last_login_at)!=''
             ORDER BY email_normalized",
        )?;
        Ok(query
            .query_map(
                params![json!(admins).to_string(), self.derived_address],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<crate::db::Result<_>>()?)
    }

    pub(crate) async fn queue(
        &self,
        store: &AppStore,
        service: &AlertingService,
        admins: HashSet<String>,
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        if !self.configured || admins.is_empty() {
            return Ok(());
        }
        let policy = service.current_delivery_policy().await;
        let alerts = service
            .store()
            .owner_alerts(now.timestamp(), policy, None)
            .await?;
        if alerts.is_empty() {
            return Ok(());
        }
        // The metrics snapshot owns no connection. Serialize both the rolling
        // budgets and the inserts, including when two processes share the file.
        let conn = store.conn.lock().await;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids = json!(alerts.iter().map(|a| &a.id).collect::<Vec<_>>());
        for (user, _) in self.recipients_tx(&tx, &admins)? {
            queue_tx(&tx, &user, &alerts, &ids, now)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn unread_tx(conn: &Connection, user: &str, ids: &Value) -> Result<HashSet<String>, AppError> {
    let handler = crate::market_vouchers::dispute_handler_tx(conn, user)?;
    let mut q = conn.prepare(
        "SELECT i.value FROM json_each(?1) i
         JOIN user_notification_events e ON e.id='alert-incident:'||i.value
         LEFT JOIN user_notification_reads r ON r.notification_id=e.id AND r.user_id=?2
         WHERE e.scope='owner' AND e.event_kind='operator_alert_firing' AND r.user_id IS NULL
           -- An enabled handler already got mail about this order. One added after
           -- the dispute opened did not, and still needs the digest.
           AND (NOT ?3 OR json_extract(e.payload_json,'$.kind') IS NOT 'market_voucher_dispute'
             OR NOT EXISTS(SELECT 1 FROM market_notification_outbox h
               WHERE h.recipient_user_id=?2 AND h.event_kind='voucher_order_updated'
                 AND json_extract(h.payload_json,'$.role')='handler'
                 AND instr(json_extract(e.payload_json,'$.actionPath'),'voucherOrder='||h.object_id)>0))",
    )?;
    Ok(
        q.query_map(params![ids.to_string(), user, handler], |r| r.get(0))?
            .collect::<crate::db::Result<_>>()?,
    )
}

fn queue_tx(
    conn: &Connection,
    user: &str,
    alerts: &[OwnerAlert],
    ids: &Value,
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    let limited: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox
         WHERE recipient_user_id=?1 AND event_kind='owner_alert' AND created_at>?2)",
        params![user, (now - chrono::Duration::hours(1)).to_rfc3339()],
        |r| r.get(0),
    )?;
    if limited {
        return Ok(());
    }
    let mut due = unread_tx(conn, user, ids)?;
    if due.is_empty() {
        return Ok(());
    }
    // Count every queued digest, including its overflow. Attempts, delivery
    // outcomes and process restarts must never start a new reminder budget.
    let mut history = conn.prepare(
        "SELECT i.value FROM market_notification_outbox o, json_each(o.payload_json,'$.incidentIds') i
         WHERE o.recipient_user_id=?1 AND o.event_kind='owner_alert'
         GROUP BY i.value HAVING COUNT(*)>=3 OR MAX(o.created_at)>?2"
    )?;
    for row in history.query_map(
        params![user, (now - chrono::Duration::hours(24)).to_rfc3339()],
        |r| r.get::<_, String>(0),
    )? {
        due.remove(&row?);
    }
    if due.is_empty() {
        return Ok(());
    }
    let payload = digest(alerts, &due);
    let first = payload["incidentIds"][0]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    // The existing schema has only buyer/provider audiences. As for email_check,
    // the account ID is the sole destination and the kind is hidden from feeds.
    enqueue_user_notification_tx(
        conn,
        "buyer",
        user,
        "owner_alert",
        "incident",
        &first,
        &format!("owner_alert:{user}:{}", now.timestamp()),
        payload,
        &now.to_rfc3339(),
    )
}

fn digest(alerts: &[OwnerAlert], due: &HashSet<String>) -> Value {
    let selected = alerts.iter().filter(|a| due.contains(&a.id));
    let ids = selected.clone().map(|a| &a.id).collect::<Vec<_>>();
    let items = selected.take(10).map(|a| &a.entry).collect::<Vec<_>>();
    json!({"incidentIds":ids,"items":items})
}

pub(super) fn current_tx(
    conn: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<HashSet<String>, AppError> {
    let fresh: bool = conn.query_row(
        "SELECT julianday(created_at)>julianday(?2,'-1 day') FROM market_notification_outbox WHERE id=?1",
        params![item.id, time], |r| r.get(0))?;
    if !fresh {
        return Ok(HashSet::new());
    }
    unread_tx(conn, &item.recipient_user_id, &item.payload["incidentIds"])
}

// Called before taking the main connection, once per channel including retries.
pub(super) async fn live(
    state: &ServerState,
    item: &Claimed,
    recipient: &Recipient,
    now: i64,
) -> Result<Vec<OwnerAlert>, AppError> {
    let Some(email) = recipient.email.as_deref() else {
        return Ok(Vec::new());
    };
    if state.config.default_admin_email().as_deref() == Some(email) {
        return Ok(Vec::new());
    }
    let policy = state.alerting.current_delivery_policy().await;
    let alerts = state
        .alerting
        .store()
        .owner_alerts(now, policy, Some(item.payload["incidentIds"].to_string()))
        .await?;
    let settings = state.dynamic.read().await;
    if !settings.alerting.enabled || !settings.is_admin(email) {
        return Ok(Vec::new());
    }
    Ok(alerts)
}

pub(super) fn refresh_tx(
    conn: &Connection,
    item: &Claimed,
    recipient: &Recipient,
    alerts: &[OwnerAlert],
    content: &mut Claimed,
    time: &str,
) -> Result<bool, AppError> {
    if alerts.is_empty() {
        return Ok(false);
    }
    // Superseding would lose the alert. Retry with the new address or binding.
    if &recipient_tx(conn, item)? != recipient {
        return Err(AppError::ServiceUnavailable(
            "alert recipient changed".into(),
        ));
    }
    let unread = current_tx(conn, item, time)?;
    let fresh = digest(alerts, &unread);
    if fresh["incidentIds"][0].is_null() {
        return Ok(false);
    }
    // Mail can wait hours for its first attempt, so use the current members and
    // durations. prepare_in_tx keeps the saved envelope on later attempts.
    content.payload = fresh;
    Ok(true)
}

// A delayed worker or a provider outage can make two distinct digests due at
// once. Reserve the channel's rolling hour inside its existing claim transaction.
pub(super) fn retry_at_tx(
    conn: &Connection,
    item: &Claimed,
    channel: &str,
    time: &str,
) -> Result<Option<DateTime<Utc>>, AppError> {
    let last: Option<String> = conn.query_row(
        "SELECT MAX(COALESCE(sent_at,first_attempt_at)) FROM market_notification_deliveries
         WHERE recipient_user_id=?1 AND channel=?2 AND purpose='owner_alert' AND event_id!=?3
           AND first_attempt_at IS NOT NULL",
        params![item.recipient_user_id, channel, item.id],
        |r| r.get(0),
    )?;
    let Some(last) = last else { return Ok(None) };
    let at = DateTime::parse_from_rfc3339(&last)
        .map_err(|_| AppError::Internal("invalid owner alert attempt time".into()))?
        .with_timezone(&Utc)
        + chrono::Duration::hours(1);
    Ok((at.to_rfc3339().as_str() > time).then_some(at))
}

pub(super) async fn status(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, AppError> {
    crate::api::require_admin_session(&state, &headers).await?;
    let (enabled, admins) = {
        let settings = state.dynamic.read().await;
        (settings.alerting.enabled, settings.admin_emails.clone())
    };
    let conn = state.store.conn.lock().await;
    let result = status_tx(
        &conn,
        &OwnerMail::new(&state.config),
        enabled,
        state.store.platform_email.down(),
        &admins,
        &Utc::now().to_rfc3339(),
    )?;
    Ok((no_store(), Json(result)))
}

fn status_tx(
    conn: &Connection,
    mail: &OwnerMail,
    enabled: bool,
    down: bool,
    admins: &HashSet<String>,
    now: &str,
) -> Result<Value, AppError> {
    use crate::notifications::mask_email_address;
    let recipients = mail.recipients_tx(conn, admins)?;
    let mut issues = Vec::new();
    for (user, email) in &recipients {
        if email_issue_tx(conn, user, email, now)?.is_some() {
            issues.push(mask_email_address(email));
        }
    }
    Ok(
        json!({"enabled":enabled, "configured":mail.configured, "down":down, "count":recipients.len(),
        "first":recipients.first().map(|(_, email)| mask_email_address(email)), "issues":issues}),
    )
}

const FASTER: &str = "想更快收到，请在设置里开启 Telegram 或 Bark。\nFor faster alerts, turn on Telegram or Bark in Settings.";

fn compose(item: &Claimed, dashboard: &str, telegram: bool) -> (String, String, String) {
    let count = item.payload["incidentIds"].as_array().map_or(0, Vec::len);
    let items = item.payload["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let subject = if count == 1 {
        item.payload["items"][0]["title"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    } else {
        format!("有 {count} 件事等你处理 / {count} alerts need your attention")
    };
    let settings = format!("{dashboard}/settings/?section=telegram");
    let mut sections = Vec::new();
    for entry in items {
        let field = |key: &str| entry[key].as_str().unwrap_or_default();
        let title = if count == 1 {
            String::new()
        } else {
            format!("{}\n", field("title"))
        };
        sections.push((
            format!("{title}{}\n{}", field("zh"), field("en")),
            format!("{dashboard}{}", field("path")),
        ));
    }
    // Plain Telegram has a UTF-16 limit. Drop whole entries, never half a
    // link, and account for them in the same overflow line as the email.
    loop {
        let mut text = subject.clone();
        let mut html = String::new();
        let more = count.saturating_sub(sections.len());
        let overflow = (more > 0).then(|| {
            (
                format!("还有 {more} 条 / {more} more"),
                format!("{dashboard}/metrics/?tab=alerts"),
            )
        });
        let footer = (FASTER.to_owned(), settings.clone());
        for (body, url) in sections.iter().chain(overflow.iter()).chain([&footer]) {
            text.push_str(&format!("\n\n{body}\n{url}"));
            if !telegram {
                let link = escape_html(url);
                html.push_str(&format!(
                    r#"<p style="overflow-wrap:anywhere;line-height:1.6">{}<br><a href="{link}">{link}</a></p>"#,
                    escape_html(body).replace('\n', "<br>")));
            }
        }
        if telegram
            && text.encode_utf16().count() > crate::telegram::MAX_MESSAGE_CHARS
            && sections.pop().is_some()
        {
            continue;
        }
        return (subject, html, text);
    }
}

pub(super) fn render(item: &Claimed, dashboard: &str) -> (String, String, String) {
    let (title, body, text) = compose(item, dashboard, false);
    let escaped = escape_html(&title);
    let html =
        crate::store::render_email_layout_with_footer(&escaped, &escaped, &body, "TokenSwitch");
    (title, html, text)
}

pub(super) fn telegram(item: &Claimed, dashboard: &str) -> (String, String) {
    let (title, _, text) = compose(item, dashboard, true);
    (title, text)
}

#[cfg(test)]
mod tests;
