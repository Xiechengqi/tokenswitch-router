//! User-initiated email checks use the tracked outbox without creating a bell entry.
use super::*;
use axum::{body::Bytes, extract::RawQuery, http::StatusCode};

pub(super) async fn send(
    State(state): State<ServerState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let session = require_session(&state, &headers).await?;
    if query.is_some_and(|q| !q.is_empty()) || !body.is_empty() {
        return Err(AppError::BadRequest(
            "email test takes no parameters".into(),
        ));
    }
    queue(
        &state.store,
        &state.config,
        &session.user_id,
        &Utc::now().to_rfc3339(),
    )
    .await?;
    Ok((no_store(), Json(json!({"ok": true}))))
}

async fn queue(
    store: &crate::store::AppStore,
    config: &crate::config::Config,
    user_id: &str,
    now: &str,
) -> Result<(), AppError> {
    if delivery::configured_sender(config).is_none() {
        return Err(AppError::Coded {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "USER_NOTIFICATION_EMAIL_TEST_UNAVAILABLE",
            message: "Email is not configured.".into(),
            details: json!({}),
        });
    }
    let conn = store.conn.lock().await;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error("begin test email"))?;
    let limited: bool = tx.query_row(
        "SELECT COUNT(*) >= 3 OR COUNT(CASE WHEN julianday(created_at)>julianday(?2,'-10 minutes') THEN 1 END)>0
         FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind='email_check'
           AND julianday(created_at)>julianday(?2,'-24 hours')",
        params![user_id, now], |row| row.get(0),
    ).map_err(db_error("check test email limits"))?;
    if limited {
        return Err(AppError::Coded {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "USER_NOTIFICATION_EMAIL_TEST_RATE_LIMITED",
            message: "You can send one test email every 10 minutes and up to three in 24 hours."
                .into(),
            details: json!({}),
        });
    }
    let id = Uuid::new_v4().to_string();
    enqueue_user_notification_tx(
        &tx,
        "buyer",
        user_id,
        "email_check",
        "notification_channel",
        "email",
        &format!("email_check:{id}"),
        json!({}),
        now,
    )?;
    tx.commit().map_err(db_error("commit test email"))
}

pub(super) fn render() -> (String, String, String) {
    let entry = kind("email_check").expect("registered test email");
    let title = format!("{} / {}", entry.subject_zh, entry.subject_en);
    let zh = "这是你在通知设置里发送的测试邮件。收到这封邮件，说明你的邮箱可以接收通知了。";
    let en = "You sent this test from notification settings. If you received it, your inbox can receive notifications.";
    let html = crate::store::render_email_layout_with_footer(
        &title,
        zh,
        &format!("<p>{zh}</p><p>{en}</p>"),
        "TokenSwitch",
    );
    (
        format!("TokenSwitch: {title}"),
        html,
        format!("{zh}\n\n{en}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AppStore, tests::test_config};

    fn config() -> crate::config::Config {
        let mut c = test_config("email-check");
        c.resend_from = Some("test@example.test".into());
        c.resend_api_key = Some("fake".into());
        c
    }

    fn limited(result: &Result<(), AppError>) -> bool {
        matches!(
            result,
            Err(AppError::Coded {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "USER_NOTIFICATION_EMAIL_TEST_RATE_LIMITED",
                ..
            })
        )
    }

    #[tokio::test]
    async fn limits_are_rolling_per_account_and_atomic() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let c = config();
        let start = Utc::now();
        let time = |seconds| (start + chrono::Duration::seconds(seconds)).to_rfc3339();
        let now = time(0);
        let guard = store.conn.lock().await;
        let (one, two, ()) = tokio::join!(
            queue(&store, &c, "buyer", &now),
            queue(&store, &c, "buyer", &now),
            async { drop(guard) }
        );
        assert!((one.is_ok() && limited(&two)) || (two.is_ok() && limited(&one)));
        queue(&store, &c, "other", &now).await.unwrap();
        assert!(limited(&queue(&store, &c, "buyer", &time(599)).await));
        queue(&store, &c, "buyer", &time(600)).await.unwrap();
        queue(&store, &c, "buyer", &time(1200)).await.unwrap();
        assert!(limited(&queue(&store, &c, "buyer", &time(86399)).await));
        queue(&store, &c, "buyer", &time(86400)).await.unwrap();
    }

    #[tokio::test]
    async fn unconfigured_mail_is_not_queued() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let mut c = config();
        c.resend_api_key = None;
        assert!(matches!(
            queue(&store, &c, "buyer", &Utc::now().to_rfc3339()).await,
            Err(AppError::Coded {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            })
        ));
        let conn = store.conn.lock().await;
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM market_notification_outbox", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn test_mail_only_reaches_the_account_email_and_appears_in_history() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let now = Utc::now().to_rfc3339();
        queue(&store, &config(), "buyer", &now).await.unwrap();
        {
            let conn = store.conn.lock().await;
            conn.execute_batch("INSERT INTO users(id,email_normalized,status,email_verified_at,created_at,last_login_at)
                VALUES('buyer','me@example.test','active','t','t','t'),('other','other@example.test','active','t','t','t');
                INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
                VALUES('buyer','telegram',1,'ready','123','t','t');").unwrap();
            let mut item = claim_tx(&conn, "test", &now).unwrap().remove(0);
            assert_eq!(delivery::purpose(&item), Some("email_check"));
            assert!(kind(&item.event_kind).unwrap().mandatory);
            assert!(
                !preferences_tx(&conn, "buyer")
                    .unwrap()
                    .iter()
                    .any(|p| p.event_kind == "email_check")
            );
            let feed = feed_tx(&conn, "buyer", None).unwrap();
            assert!(feed.items.is_empty() && feed.unread == 0);
            item.payload["email"] = json!("other@example.test");
            let recipient = recipient_tx(&conn, &item).unwrap();
            assert_eq!(recipient.email.as_deref(), Some("me@example.test"));
            assert!(recipient.telegram_chat.is_none() && !recipient.opted_out);
            let (subject, html, text) = render_email(&item, "https://example.test");
            assert!(subject.contains("测试邮件") && subject.contains("Test email"));
            assert!(!html.contains("other@example.test"));
            let delivery::Prepared::Send(a) = delivery::prepare_tx(
                &conn,
                &item,
                "email",
                "email_check",
                json!({"target":recipient.email,"subject":subject,"text":text,"html":html}),
                true,
                &now,
            )
            .unwrap() else {
                panic!("missing test delivery")
            };
            delivery::finish_attempt_tx(&conn, &a, &Ok("test-message".into()), &now).unwrap();
        }
        let (history, _) = store
            .list_user_notification_history("me@example.test", None, None, None, 5)
            .await
            .unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].event_kind, "email_check");
        assert_eq!(history[0].status, "sent");
    }
}
