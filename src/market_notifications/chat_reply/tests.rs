use super::*;
use crate::market_finance_auth::test_session;
use chrono::Duration;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
}

fn room(c: &Connection, id: &str, owner: &str) {
    let email = test_session(c, owner).email;
    let installation = format!("desk-{id}");
    crate::test_support::online_listing(c, &installation, owner, &email);
    c.execute(
        "INSERT INTO chat_rooms(id,installation_id,client_label_snapshot,owner_user_id_snapshot,
        owner_email_snapshot,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
        params![
            id,
            installation,
            format!("Client {id}"),
            owner,
            email,
            at(0).to_rfc3339()
        ],
    )
    .unwrap();
}

fn post(c: &Connection, room: &str, author: &str, body: &str, time: DateTime<Utc>) -> i64 {
    let email = test_session(c, author).email;
    c.execute(
        "INSERT INTO chat_messages(id,room_id,author_user_id,author_email,author_label,
        client_message_id,body,created_at,updated_at) VALUES(?1,?2,?3,?4,?3,?1,?5,?6,?6)",
        params![
            Uuid::new_v4().to_string(),
            room,
            author,
            email,
            body,
            time.to_rfc3339()
        ],
    )
    .unwrap();
    c.last_insert_rowid()
}

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    room(&c, "a", "owner");
    c
}

fn audience(c: &Connection, seq: i64) -> Vec<String> {
    let Some(reply) = reply_tx(c, seq).unwrap() else {
        return vec![];
    };
    recipients_tx(c, &reply, at(0)).unwrap()
}

#[test]
fn only_recent_visible_human_authors_in_this_room_are_candidates() {
    let c = fixture();
    room(&c, "b", "owner");
    test_session(&c, "visitor");
    c.execute_batch(
        "INSERT INTO chat_visits(user_id,room_id,first_opened_at,last_opened_at,updated_at)
        VALUES('visitor','a','a','a','a'),('removed','a','a','a','a');
        DELETE FROM chat_visits WHERE user_id='removed'",
    )
    .unwrap();
    post(&c, "b", "other", "other room", at(-1));
    post(
        &c,
        "a",
        "old",
        "old",
        at(0) - Duration::days(30) - Duration::seconds(1),
    );
    post(&c, "a", "edge", "edge", at(0) - Duration::days(30));
    for user in [
        "disabled",
        "unverified",
        "deleted",
        "system",
        "removed",
        "removed",
    ] {
        let seq = post(&c, "a", user, "question", at(-1));
        assert!(audience(&c, seq).is_empty());
    }
    c.execute_batch(
        "UPDATE users SET status='disabled' WHERE id='disabled';
        UPDATE users SET email_verified_at=NULL WHERE id='unverified';
        UPDATE chat_messages SET status='deleted' WHERE author_user_id='deleted';
        UPDATE chat_messages SET author_kind='system' WHERE author_user_id='system'",
    )
    .unwrap();
    let seq = post(&c, "a", "owner", "reply", at(0));
    assert_eq!(audience(&c, seq), ["removed", "edge"]);
    c.execute(
        "UPDATE chat_messages SET author_kind='system' WHERE seq=?1",
        params![seq],
    )
    .unwrap();
    assert!(audience(&c, seq).is_empty());
}

#[test]
fn the_fifty_most_recent_distinct_speakers_win() {
    let c = fixture();
    for i in 0..52 {
        post(&c, "a", &format!("u{i}"), "question", at(i - 60));
    }
    post(&c, "a", "u0", "again", at(-1));
    let seq = post(&c, "a", "owner", "reply", at(0));
    let users = audience(&c, seq);
    assert_eq!(users.len(), 50);
    assert_eq!(users[0], "u0");
    assert_eq!(users[49], "u3");
}

fn dispute(c: &Connection, buyer: &str, provider: &str) {
    c.execute("INSERT INTO client_market_terminations(id,installation_id,host_id,buyer_user_id,
        provider_user_id,policy_version,rate_bps,period_amount_units,remaining_units,compensation_cap_units,
        reason,responsibility,status,cutoff_at,dispute_opened_at,dispute_used,updated_at)
        VALUES('t','desk-a','host',?1,?2,1,1,1,1,1,'test','undetermined','disputed','a','a',1,'a')",
        params![buyer,provider]).unwrap();
}

#[test]
fn archived_disputes_only_reach_the_other_party_without_requiring_a_question() {
    for (buyer, provider) in [("owner", "party"), ("party", "owner")] {
        let c = fixture();
        test_session(&c, "party");
        post(&c, "a", "visitor", "question", at(-1));
        c.execute_batch("UPDATE chat_rooms SET status='archived'")
            .unwrap();
        let seq = post(&c, "a", "owner", "reply", at(0));
        assert!(audience(&c, seq).is_empty());
        dispute(&c, buyer, provider);
        assert_eq!(audience(&c, seq), ["party"]);
        let other = post(&c, "a", "party", "response", at(0));
        assert!(audience(&c, other).is_empty());
        c.execute_batch("UPDATE client_market_terminations SET responsibility='provider'")
            .unwrap();
        assert!(audience(&c, seq).is_empty());
    }
}

fn reply(c: &Connection, room: &str, owner: &str, body: &str, time: DateTime<Utc>) -> i64 {
    let seq = post(c, room, owner, body, time);
    enqueue_tx(c, seq, time).unwrap();
    seq
}

fn claim(c: &Connection, time: DateTime<Utc>) -> Claimed {
    claim_tx(c, "worker", &time.to_rfc3339()).unwrap().remove(0)
}

#[test]
fn five_replies_have_one_immediate_private_bell_and_one_delayed_delivery() {
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    post(&c, "a", "owner", "before upgrade", at(-5));
    c.execute_batch("UPDATE chat_rooms SET client_label_snapshot='private@example.test'")
        .unwrap();
    for n in 0..5 {
        reply(&c, "a", "owner", "PRIVATE_REPLY", at(n));
        let bell = feed_tx(&c, "asker", None).unwrap();
        assert_eq!(bell.unread, 1);
        assert_eq!(bell.items.len(), 1);
        assert_eq!(bell.items[0].object_id, "a");
        assert_eq!(bell.items[0].object_kind, "chat_room");
        assert_eq!(bell.items[0].created_at, at(n).to_rfc3339());
        assert_eq!(bell.items[0].payload["count"], n + 1);
    }
    assert!(
        claim_tx(&c, "early", &at(119).to_rfc3339())
            .unwrap()
            .is_empty()
    );
    let item = claim(&c, at(120));
    assert_eq!(item.recipient_user_id, "asker");
    assert_eq!(item.payload["name"], "owner");
    assert_eq!(item.payload["count"], 5);
    assert!(!item.payload.to_string().contains('@'));
    assert!(!item.payload.to_string().contains("PRIVATE_REPLY"));
    assert_eq!(feed_tx(&c, "visitor", None).unwrap().unread, 0);
    assert_eq!(feed_tx(&c, "owner", None).unwrap().unread, 0);
}

#[test]
fn next_batch_waits_for_the_actual_send_not_the_previous_queue_time() {
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    reply(&c, "a", "owner", "one", at(0));
    let first = claim(&c, at(300));
    finish_tx(&c, &first, &Ok("email:sent".into()), &at(330).to_rfc3339()).unwrap();
    reply(&c, "a", "owner", "two", at(600));
    reply(&c, "a", "owner", "three", at(700));
    assert!(
        claim_tx(&c, "early", &at(3929).to_rfc3339())
            .unwrap()
            .is_empty()
    );
    let batch = claim(&c, at(3930));
    assert_ne!(first.id, batch.id);
    let bell = feed_tx(&c, "asker", None).unwrap();
    assert_eq!(bell.unread, 1);
    assert_eq!(bell.items.len(), 1);
    assert_eq!(bell.items[0].payload["count"], 3);
    assert_eq!(batch.payload["count"], 3);
    let live = current_tx(&c, &batch, &at(3930).to_rfc3339())
        .unwrap()
        .unwrap();
    assert!(live.defer.is_none());
    assert_eq!(live.count, 2);
    assert_eq!(live.preview, "three");
}

#[tokio::test]
async fn enqueue_failure_rolls_back_only_the_notice_and_keeps_the_owner_mail_path() {
    let (store, config) = crate::store::tests::setup_store("chat-reply-failure").await;
    let (asker, owner) = {
        let c = store.conn.lock().await;
        room(&c, "a", "owner");
        (test_session(&c, "asker"), test_session(&c, "owner"))
    };
    store
        .create_client_chat_message("a", &asker, "question".into(), Uuid::new_v4().to_string())
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM chat_email_events WHERE recipient='owner@example.test'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(feed_tx(&c, "asker", None).unwrap().unread, 0);
        c.execute_batch(
            "CREATE TRIGGER reject_reply BEFORE INSERT ON market_notification_outbox
            WHEN NEW.event_kind='chat_reply' BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
        )
        .unwrap();
    }
    let id = Uuid::new_v4().to_string();
    let sent = store
        .create_client_chat_message("a", &owner, "hello".into(), id.clone())
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        assert_eq!(
            c.query_row(
                "SELECT body FROM chat_messages WHERE id=?1",
                params![sent.id],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "hello"
        );
        c.execute_batch("DROP TRIGGER reject_reply").unwrap();
    }
    store
        .create_client_chat_message("a", &owner, "duplicate".into(), id)
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        assert_eq!(feed_tx(&c, "asker", None).unwrap().unread, 0);
        assert_eq!(
            c.query_row("SELECT count(*) FROM chat_email_events", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    let _ = std::fs::remove_file(config.database.path);
}

#[tokio::test]
async fn reads_are_scoped_to_the_recipient_and_room_and_reset_the_delay() {
    let (store, config) = crate::store::tests::setup_store("chat-reply-reads").await;
    let (first, last) = {
        let c = store.conn.lock().await;
        for (id, owner) in [("a", "owner"), ("b", "owner"), ("c", "other")] {
            room(&c, id, owner);
            post(&c, id, "asker", "question", at(-10));
        }
        let first = reply(&c, "a", "owner", "first", at(0));
        let sent = claim(&c, at(120));
        finish_tx(
            &c,
            &sent,
            &Ok("telegram:sent".into()),
            &at(121).to_rfc3339(),
        )
        .unwrap();
        reply(&c, "b", "owner", "other machine", at(500));
        reply(&c, "c", "other", "other seller", at(500));
        let last = reply(&c, "a", "owner", "second", at(520));
        assert_eq!(feed_tx(&c, "asker", None).unwrap().unread, 3);
        (first, last)
    };
    store
        .mark_client_chat_read("a", "visitor", last)
        .await
        .unwrap();
    store
        .mark_client_chat_read("a", "asker", first)
        .await
        .unwrap();
    assert_eq!(
        feed_tx(&*store.conn.lock().await, "asker", None)
            .unwrap()
            .unread,
        3
    );
    store
        .mark_client_chat_read("a", "asker", last)
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        let bell = feed_tx(&c, "asker", None).unwrap();
        assert_eq!(bell.unread, 2);
        assert_eq!(bell.items.len(), 3);
        for row in bell.items {
            assert_eq!(row.read_at.is_some(), row.object_id == "a");
        }
        reply(&c, "a", "owner", "new cycle", at(550));
        let times = (0..3).map(|_| claim(&c, at(670))).collect::<Vec<_>>();
        assert_eq!(times[2].payload["notificationObjectId"], "a");
        assert_eq!(times[2].payload["count"], 1);
        assert_eq!(feed_tx(&c, "asker", None).unwrap().unread, 3);
    }
    let _ = std::fs::remove_file(config.database.path);
}

#[test]
fn preview_is_plain_bounded_and_replaces_links_before_truncating() {
    assert_eq!(
        preview("甲https://example.test/p?q=2。乙 WWW.Example.org/ok <b>&"),
        "甲[链接]。乙 [链接] <b>&"
    );
    assert_eq!(
        preview(&format!("{}https://private.example/path", "字".repeat(116))),
        format!("{}[链接]", "字".repeat(116))
    );
    assert_eq!(preview(&"好".repeat(130)), "好".repeat(120));
    assert!(!preview("ask me@example.test").contains("me@example.test"));
}

#[test]
fn claimed_replies_recheck_read_state_participation_owner_and_preferences() {
    for change in [
        "INSERT INTO chat_visits(user_id,room_id,first_opened_at,last_opened_at,last_read_seq,updated_at)
            VALUES('asker','a','a','a',100,'a')",
        "UPDATE market_notification_outbox SET read_at='a'",
        "UPDATE users SET status='disabled' WHERE id='asker'",
        "UPDATE chat_messages SET status='deleted' WHERE author_user_id='asker'",
        "UPDATE chat_rooms SET status='archived'",
        "UPDATE online_client_listings SET state='unlisted',unlist_pending=0 WHERE installation_id='desk-a';
         UPDATE installations SET owner_email='other@example.test' WHERE id='desk-a'",
        "UPDATE chat_rooms SET owner_generation=owner_generation+1",
    ] {
        let c = fixture();
        post(&c,"a","asker","question",at(-10));
        reply(&c,"a","owner","response",at(0));
        let item = claim(&c,at(120));
        assert!(notice_current_tx(&c,&item,&at(120).to_rfc3339()).unwrap());
        c.execute_batch(change).unwrap();
        assert!(!notice_current_tx(&c,&item,&at(120).to_rfc3339()).unwrap());
    }
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    c.execute_batch(
        "INSERT INTO market_notification_preferences VALUES('asker','chat_reply',0,'a')",
    )
    .unwrap();
    reply(&c, "a", "owner", "response", at(0));
    let item = claim(&c, at(120));
    assert_eq!(feed_tx(&c, "asker", None).unwrap().unread, 1);
    assert!(recipient_tx(&c, &item).unwrap().opted_out);
}

#[test]
fn a_late_channel_receipt_delays_the_next_batch_and_excludes_already_sent_replies() {
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    reply(&c, "a", "owner", "one", at(0));
    let old = claim(&c, at(120));
    reply(&c, "a", "owner", "two", at(121));
    let delivery::Prepared::Send(a) = delivery::prepare_tx(
        &c,
        &old,
        "email",
        "chat_reply",
        json!({"target":"asker"}),
        true,
        &at(120).to_rfc3339(),
    )
    .unwrap() else {
        panic!()
    };
    delivery::finish_attempt_tx(&c, &a, &Ok("ok".into()), &at(125).to_rfc3339()).unwrap();
    finish_tx(&c, &old, &Ok("email:sent".into()), &at(126).to_rfc3339()).unwrap();
    let item = claim(&c, at(241));
    let current = current_tx(&c, &item, &at(241).to_rfc3339())
        .unwrap()
        .unwrap();
    assert_eq!(current.defer, Some(at(3725)));
    assert_eq!(current.count, 1);
    assert_eq!(current.preview, "two");
}

#[tokio::test]
async fn moderation_changes_a_frozen_retry_and_removing_every_reply_cancels_it() {
    let (store, config) = crate::store::tests::setup_store("chat-reply-delete").await;
    let time = at(120).to_rfc3339();
    let (item, one, two) = {
        let c = store.conn.lock().await;
        room(&c, "a", "owner");
        post(&c, "a", "asker", "question", at(-10));
        let one = reply(&c, "a", "owner", "kept", at(0));
        let two = reply(&c, "a", "owner", "deleted", at(1));
        let item = claim(&c, at(120));
        let id = |seq: i64| {
            c.query_row(
                "SELECT id FROM chat_messages WHERE seq=?1",
                params![seq],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        };
        (item, id(one), id(two))
    };
    let freeze = |c: &Connection, time: &str| {
        let current = current_tx(c, &item, time).unwrap().unwrap();
        let mut envelope = json!({"target":"asker","text":current.preview});
        current.identify(&mut envelope);
        let delivery::Prepared::Send(a) =
            delivery::prepare_tx(c, &item, "email", "chat_reply", envelope, true, time).unwrap()
        else {
            panic!()
        };
        a
    };
    let old = {
        let c = store.conn.lock().await;
        let a = freeze(&c, &time);
        delivery::finish_attempt_tx(
            &c,
            &a,
            &Err(delivery::failure(
                "provider echoed deleted owner@example.test",
                true,
                None,
            )),
            &time,
        )
        .unwrap();
        let diagnostic = c
            .query_row(
                "SELECT last_error FROM market_notification_deliveries WHERE id=?1",
                params![a.id],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert!(!diagnostic.contains("deleted") && !diagnostic.contains('@'));
        a
    };
    store
        .delete_client_chat_message(&two, "admin")
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        assert_eq!(
            feed_tx(&c, "asker", None).unwrap().items[0].payload["count"],
            1
        );
        let fresh = freeze(&c, &at(300).to_rfc3339());
        assert!(old.key != fresh.key);
        assert_eq!(fresh.envelope["text"], "kept");
    }
    store
        .delete_client_chat_message(&one, "admin")
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        assert!(!notice_current_tx(&c, &item, &time).unwrap());
        assert_eq!(feed_tx(&c, "asker", None).unwrap().unread, 0);
    }
    let _ = std::fs::remove_file(config.database.path);
}

#[test]
fn bilingual_copy_only_uses_public_fields_and_a_local_chat_link() {
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    reply(&c, "a", "owner", "not in the bell", at(0));
    let mut item = claim(&c, at(120));
    let dashboard = "https://router.example.test/ignored?evil=1#old";
    item.payload["installationId"] = json!("a&other=bad");
    item.payload["clientLabel"] = Value::Null;
    let notice = market_copy::notice(&item, dashboard).unwrap();
    assert_eq!(
        notice.title,
        "owner 在这个 Client 聊天室回复了你 / owner replied to you in this Client chat"
    );
    assert_eq!(
        notice.url.as_deref(),
        Some("https://router.example.test/?chat=a%26other%3Dbad")
    );
    assert_eq!(
        notice.intro,
        "打开聊天室查看回复。\n\nOpen the chat to read the replies."
    );
    assert!(!notice.intro.contains("not in the bell"));
    item.payload["installationId"] = json!("bad@example.test");
    assert!(email::destination(&item, dashboard).is_none());
    item.payload["installationId"] = json!("desk-a");
    item.payload["count"] = json!(5);
    item.payload["clientLabel"] = json!("工作室");
    let (subject, html, text) = render_email(&item, dashboard);
    assert!(subject.contains("owner 在 工作室 聊天室回复了 5 条"));
    assert!(subject.contains("owner sent 5 replies in the 工作室 chat"));
    for body in [html, text] {
        assert!(body.contains("聊天室是公开的，不要发密码、Key 或付款信息。"));
        assert!(
            body.contains("This chat is public. Do not send passwords, keys or payment details.")
        );
        assert!(body.contains("查看回复 / View reply"));
    }
}

#[tokio::test]
async fn mock_channels_respect_reads_and_opt_out_and_survive_restart() {
    use crate::notifications::tests::start_mock_resend;
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::http::StatusCode;
    let (resend, emails, mail_server) =
        start_mock_resend(StatusCode::OK, r#"{"id":"accepted"}"#, None).await;
    let (telegram, chats, chat_server) = start_mock_resend(
        StatusCode::OK,
        r#"{"ok":true,"result":{"message_id":1}}"#,
        None,
    )
    .await;
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let mut config = proxy_test_config("chat-reply");
    config.database.path = dir.path().join("router.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.tunnel_domain = "dashboard.example.test".into();
    config.resend_from = Some("sender@example.test".into());
    config.resend_api_key = Some("test".into());
    config.telegram_bot.enabled = true;
    config.telegram_bot.bot_token = Some(telegram);
    let mut state = proxy_test_state(&config, Default::default());
    state.store.platform_email = crate::email_health::PlatformEmail::mock(&resend).into();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let (asker, owner) = {
        let c = state.store.conn.lock().await;
        room(&c, "a", "owner");
        test_session(&c, "visitor");
        let asker = test_session(&c, "asker");
        c.execute_batch("INSERT INTO user_notification_channels(user_id,channel,enabled,state,target,created_at,updated_at)
            VALUES('asker','telegram',1,'ready','42','a','a')").unwrap();
        (asker, test_session(&c, "owner"))
    };
    state
        .store
        .record_client_chat_visit("a", "visitor")
        .await
        .unwrap();
    state
        .store
        .create_client_chat_message("a", &asker, "question".into(), Uuid::new_v4().to_string())
        .await
        .unwrap();
    for mode in ["read", "off", "send"] {
        let first = state
            .store
            .create_client_chat_message("a", &owner, "first".into(), Uuid::new_v4().to_string())
            .await
            .unwrap();
        if mode == "read" {
            state
                .store
                .mark_client_chat_read("a", "asker", first.seq)
                .await
                .unwrap();
        } else if mode == "send" {
            for text in [
                "second",
                "third",
                "fourth",
                "<b>five</b> & https://private.example/path",
            ] {
                state
                    .store
                    .create_client_chat_message(
                        "a",
                        &owner,
                        text.into(),
                        Uuid::new_v4().to_string(),
                    )
                    .await
                    .unwrap();
            }
        }
        let item = {
            let c = state.store.conn.lock().await;
            assert_eq!(feed_tx(&c, "visitor", None).unwrap().unread, 0);
            if mode == "off" {
                c.execute_batch("INSERT INTO market_notification_preferences VALUES('asker','chat_reply',0,'a')").unwrap();
            }
            claim(&c, first.created_at + Duration::seconds(120))
        };
        let result = delivery::deliver(&state, &http, &item).await;
        if mode == "send" {
            assert!(
                result
                    .as_ref()
                    .is_ok_and(|s| s.contains("email:sent") && s.contains("telegram:sent"))
            );
            drop(state);
            state = proxy_test_state(&config, Default::default());
            state.store.platform_email = crate::email_health::PlatformEmail::mock(&resend).into();
            // Simulate losing the aggregate finish after both providers accepted.
            let again = {
                let c = state.store.conn.lock().await;
                claim(&c, first.created_at + Duration::seconds(300))
            };
            assert_eq!(again.id, item.id);
            let replay = delivery::deliver(&state, &http, &again).await;
            assert_eq!(replay.as_ref().unwrap(), result.as_ref().unwrap());
            let c = state.store.conn.lock().await;
            finish_tx(&c, &again, &replay, &Utc::now().to_rfc3339()).unwrap();
            assert!(
                claim_tx(
                    &c,
                    "restart",
                    &(first.created_at + Duration::days(1)).to_rfc3339()
                )
                .unwrap()
                .is_empty()
            );
        } else {
            assert!(result.is_ok());
            assert!(emails.lock().await.is_empty());
            assert!(chats.lock().await.is_empty());
            {
                let c = state.store.conn.lock().await;
                finish_tx(&c, &item, &result, &Utc::now().to_rfc3339()).unwrap();
                c.execute_batch(
                    "DELETE FROM market_notification_preferences WHERE event_kind='chat_reply'",
                )
                .unwrap();
            }
            state
                .store
                .mark_client_chat_read("a", "asker", first.seq)
                .await
                .unwrap();
        }
    }
    let mail: Value = {
        let rows = emails.lock().await;
        assert_eq!(rows.len(), 1);
        serde_json::from_slice(&rows[0].body).unwrap()
    };
    let message: Value = {
        let rows = chats.lock().await;
        assert_eq!(rows.len(), 1);
        serde_json::from_slice(&rows[0].body).unwrap()
    };
    mail_server.abort();
    chat_server.abort();
    let link = "/?chat=desk-a";
    assert!(
        message["reply_markup"]["inline_keyboard"][0][0]["url"]
            .as_str()
            .unwrap()
            .ends_with(link)
    );
    for body in [&mail["text"], &message["text"]] {
        let text = body.as_str().unwrap();
        assert!(text.contains("owner sent 5 replies in the Client a chat"));
        assert!(text.contains("<b>five</b> & [链接]"));
        assert!(text.contains(link));
        assert!(!text.contains("private.example") && !text.contains("owner@example.test"));
    }
    let html = mail["html"].as_str().unwrap();
    assert!(html.contains("&lt;b&gt;five&lt;/b&gt; &amp; [链接]"));
    assert!(!html.contains("<b>five</b>"));
}

#[test]
fn removing_the_whole_pending_batch_gives_a_new_reply_two_full_minutes() {
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    let deleted = reply(&c, "a", "owner", "withdrawn", at(0));
    c.execute(
        "UPDATE chat_messages SET status='deleted',body='' WHERE seq=?1",
        params![deleted],
    )
    .unwrap();
    on_delete_tx(&c, deleted, at(100));
    reply(&c, "a", "owner", "new reply", at(110));
    assert!(
        claim_tx(&c, "early", &at(229).to_rfc3339())
            .unwrap()
            .is_empty()
    );
    let item = claim(&c, at(230));
    assert_eq!(item.payload["count"], 1);
    assert_eq!(
        current_tx(&c, &item, &at(230).to_rfc3339())
            .unwrap()
            .unwrap()
            .preview,
        "new reply"
    );
}

#[test]
fn ownership_change_never_combines_different_speakers_or_sends_an_old_owners_preview() {
    let c = fixture();
    post(&c, "a", "asker", "question", at(-10));
    reply(&c, "a", "owner", "old owner", at(0));
    let stale = claim(&c, at(120));
    test_session(&c, "next");
    c.execute_batch(
        "UPDATE online_client_listings SET state='unlisted',unlist_pending=0 WHERE installation_id='desk-a';
        UPDATE installations SET owner_email='next@example.test' WHERE id='desk-a';
        UPDATE chat_rooms SET owner_email_snapshot='next@example.test',owner_user_id_snapshot='next',
            owner_generation=owner_generation+1 WHERE id='a'",
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &stale, &at(121).to_rfc3339()).unwrap());
    let former = post(&c, "a", "owner", "also a visitor", at(122));
    assert!(audience(&c, former).is_empty());
    reply(&c, "a", "next", "new owner", at(123));
    let bell = feed_tx(&c, "asker", None).unwrap();
    assert_eq!(bell.unread, 1);
    assert_eq!(bell.items[0].payload["count"], 1);
    assert_eq!(bell.items[0].payload["name"], "next");
    finish_tx(&c, &stale, &Ok("superseded".into()), &at(124).to_rfc3339()).unwrap();
    let item = (0..2)
        .map(|_| claim(&c, at(243)))
        .find(|i| i.recipient_user_id == "asker")
        .unwrap();
    let live = current_tx(&c, &item, &at(243).to_rfc3339())
        .unwrap()
        .unwrap();
    assert_eq!(live.count, 1);
    assert_eq!(live.preview, "new owner");
}
