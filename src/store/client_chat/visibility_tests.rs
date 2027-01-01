use super::*;

// Keep real messages between several kinds of old or damaged payloads,
// including a trailing run that advances the room sequence but not its preview.
fn seed(conn: &Connection, room: &str, total: i64, start: &str, with_users: bool) {
    conn.execute(
        "INSERT INTO chat_rooms(id, installation_id, client_label_snapshot,
            owner_email_snapshot, created_at, updated_at, last_message_at)
         VALUES (?1, ?1, ?1, 'owner@example.com', ?2, ?2,
                 strftime('%Y-%m-%dT%H:%M:%SZ', ?2, ?3 || ' seconds'))",
        params![room, start, total],
    )
    .unwrap();
    conn.execute(
        r#"WITH RECURSIVE numbers(i) AS (
             VALUES(1) UNION ALL SELECT i+1 FROM numbers WHERE i < ?2
           ), entries AS (
             SELECT i, ?4 AND i IN (2, ?2 / 2, ?2 - 10) AS human,
                    strftime('%Y-%m-%dT%H:%M:%SZ', ?3, i || ' seconds') AS at
             FROM numbers
           )
           INSERT INTO chat_messages(id, room_id, author_user_id, author_email, author_label,
              client_message_id, author_kind, message_kind, event_type, event_payload_json,
              body, created_at, updated_at)
           SELECT ?1 || '-' || i, ?1, 'author', 'author@example.com', 'author', i,
                  CASE WHEN human THEN 'user' ELSE 'system' END,
                  CASE WHEN human THEN 'text' ELSE 'market_event' END,
                  CASE WHEN NOT human THEN 'share_provider_changed' END,
                  CASE WHEN NOT human THEN CASE i % 7
                    WHEN 0 THEN NULL WHEN 1 THEN '' WHEN 2 THEN '{'
                    WHEN 3 THEN '{"changes":[]}' WHEN 4 THEN '{"changes":"x"}'
                    WHEN 5 THEN '{"changes":{"app":"codex"}}' ELSE '{}' END END,
                  'row ' || i, at, at FROM entries"#,
        params![room, total, start, with_users],
    )
    .unwrap();
    upsert_visit_tx(conn, "reader", room, None, Utc::now()).unwrap();
}

#[tokio::test]
async fn history_preview_and_room_time_skip_legacy_notices_but_reads_use_all_sequences() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let room = "mixed";
    {
        let conn = store.conn.lock().await;
        seed(&conn, room, 63, "2026-01-01T00:00:00Z", true);
        seed(&conn, "only-hidden", 60, "2026-01-03T00:00:00Z", false);
    }
    let page = |before, after, limit| store.list_chat_messages(room, None, before, after, limit);
    let latest = page(None, None, 50).await.unwrap();
    let rows = &latest.messages;
    assert_eq!(
        rows.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(),
        ["row 2", "row 31", "row 53"]
    );
    assert!(!latest.has_more);
    assert_eq!(latest.latest_seq, rows[2].seq + 10);
    assert_eq!(
        store.get_chat_room_latest_seq(room, None).await.unwrap(),
        latest.latest_seq
    );
    let short = page(None, None, 2).await.unwrap();
    assert!(short.has_more);
    assert_eq!(short.messages[0].seq, rows[1].seq);
    let older = page(Some(rows[1].seq), None, 1).await.unwrap();
    assert_eq!(older.messages[0].seq, rows[0].seq);
    assert!(!older.has_more);
    let newer = page(None, Some(rows[0].seq), 1).await.unwrap();
    assert!(newer.has_more);
    assert_eq!(newer.messages[0].seq, rows[1].seq);
    let last = page(None, Some(rows[1].seq), 1).await.unwrap();
    assert_eq!(last.messages[0].seq, rows[2].seq);
    assert!(!last.has_more);
    let tail = page(None, Some(rows[2].seq), 1).await.unwrap();
    assert!(tail.messages.is_empty() && !tail.has_more);
    assert_eq!(tail.latest_seq, latest.latest_seq);

    let visits = store.list_visited_chat_rooms("reader").await.unwrap();
    assert_eq!(visits.total_unread, 3);
    let mixed = &visits.rooms[0];
    assert_eq!(mixed.id, room);
    assert_eq!(mixed.last_message.as_ref().unwrap().seq, rows[2].seq);
    assert_eq!(mixed.last_message_at, Some(rows[2].created_at));
    assert_eq!(mixed.latest_seq, latest.latest_seq);
    let hidden = &visits.rooms[1];
    assert!(hidden.last_message.is_none() && hidden.last_message_at.is_none());
    assert_eq!(hidden.unread_count, 0);
    let empty = store
        .list_chat_messages(&hidden.id, None, None, None, 1)
        .await
        .unwrap();
    assert!(empty.messages.is_empty() && !empty.has_more);
    assert_eq!(empty.latest_seq, hidden.latest_seq);
    let guest = store
        .lookup_chat_rooms(
            vec![room.into()],
            BTreeMap::from([(room.into(), rows[0].seq)]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(guest.total_unread, 2);
    let read = store
        .mark_client_chat_read(room, "reader", tail.latest_seq)
        .await
        .unwrap();
    assert_eq!(read.last_read_seq, latest.latest_seq);
    assert_eq!(
        store
            .list_visited_chat_rooms("reader")
            .await
            .unwrap()
            .total_unread,
        0
    );
}

#[tokio::test]
async fn all_display_queries_seek_by_room_and_sequence_without_sorting_messages() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let conn = store.conn.lock().await;
    let room = "history";
    seed(&conn, room, 1503, "2026-01-01T00:00:00Z", true);
    seed(&conn, "other", 3003, "2026-01-02T00:00:00Z", true);
    for (sql, args) in [
        (message_list_sql(MessagePage::Latest), params![room, 51]),
        (
            message_list_sql(MessagePage::Before),
            params![room, 1200, 51],
        ),
        (message_list_sql(MessagePage::After), params![room, 100, 51]),
        (preview_sql(), params![room]),
        (visited_room_times_sql(), params!["reader"]),
    ] {
        let plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join("\n");
        assert!(plan.contains("idx_chat_messages_room_seq"), "{sql}\n{plan}");
        assert!(!plan.contains("SCAN chat_messages"), "{sql}\n{plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{sql}\n{plan}");
    }
}
