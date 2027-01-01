use super::*;
use crate::models::ClientChatMessageView;
use crate::test_support::TestDirectory;
use serde_json::json;

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0).unwrap() + Duration::seconds(seconds)
}

fn host(index: usize) -> String {
    format!("share-{index:02}--sample")
}

struct Chat {
    store: AppStore,
    config: Config,
    rooms: Vec<String>,
    epoch: &'static str,
    _dir: TestDirectory,
}

impl Chat {
    async fn new(sizes: &[usize]) -> Self {
        let dir = TestDirectory::new().unwrap();
        let mut config = test_config("share-presence-chat");
        config.data_dir = dir.path().to_owned();
        config.database.path = dir.path().join("chat.db");
        crate::test_support::database_at(&config.database.path).unwrap();
        let store = AppStore::new(&config).unwrap();
        let mut rooms = Vec::new();
        let mut next = 0;
        for (idx, size) in sizes.iter().enumerate() {
            let id = format!("client-{idx}");
            insert_installation(&store, &id).await;
            rooms.push(ensure_test_chat_room(&store, &id).await);
            for _ in 0..*size {
                insert_share(&store, &id, &format!("s{next}"), &host(next), "active").await;
                next += 1;
            }
        }
        let f = Self {
            store,
            config,
            rooms,
            epoch: "start",
            _dir: dir,
        };
        f.sql("UPDATE shares SET expires_at='2999-01-01T00:00:00Z'")
            .await;
        f.observe(-300, &(0..next).collect::<Vec<_>>(), false).await;
        f
    }

    async fn sql(&self, sql: &str) {
        self.store.conn.lock().await.execute_batch(sql).unwrap();
    }

    async fn number(&self, sql: &str) -> i64 {
        self.store
            .conn
            .lock()
            .await
            .query_row(sql, [], |r| r.get(0))
            .unwrap()
    }

    async fn observe(&self, seconds: i64, ids: &[usize], offline: bool) {
        let conn = self.store.conn.lock().await;
        let tx = conn.transaction().unwrap();
        for id in ids {
            let status = if offline {
                RouteHealthStatus::Unhealthy
            } else {
                RouteHealthStatus::Healthy
            };
            client_chat::record_share_presence_observation_tx(
                &tx,
                &format!("s{id}"),
                status,
                "probe",
                self.epoch,
                at(seconds),
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    async fn confirm(&self, seconds: i64, ids: &[usize], offline: bool) {
        self.observe(seconds - if offline { 180 } else { 120 }, ids, offline)
            .await;
        self.observe(seconds, ids, offline).await;
    }

    async fn cycle(&self, seconds: i64) -> usize {
        self.store
            .reconcile_share_presence_chat(at(seconds))
            .await
            .unwrap();
        self.store
            .process_client_chat_system_outbox(100)
            .await
            .unwrap()
    }

    async fn edge(&self, seconds: i64, ids: &[usize], offline: bool, messages: usize) {
        self.confirm(seconds, ids, offline).await;
        assert_eq!(self.cycle(seconds).await, messages, "at {seconds}");
    }

    async fn messages(&self) -> Vec<ClientChatMessageView> {
        self.store
            .list_chat_messages(&self.rooms[0], None, None, None, 100)
            .await
            .unwrap()
            .messages
    }
}

#[tokio::test]
async fn a_batch_and_an_addition_wait_for_the_last_recovery() {
    let f = Chat::new(&[6]).await;
    f.confirm(180, &[0, 1, 2, 3, 4], true).await;
    assert_eq!(
        f.number("SELECT count(*) FROM share_market_events WHERE event_type='service_offline'")
            .await,
        5
    );
    assert_eq!(
        f.number("SELECT count(*) FROM client_chat_system_outbox")
            .await,
        0
    );
    assert_eq!(f.cycle(180).await, 1);
    f.edge(390, &[5], true, 1).await;
    f.edge(660, &[0, 1, 2, 3, 4], false, 0).await;
    f.edge(840, &[5], false, 1).await;
    assert_eq!(f.cycle(4440).await, 0);
    let m = f.messages().await;
    assert_eq!(m.len(), 3);
    assert_eq!(
        m[0].event_payload.as_ref().unwrap()["summaryZh"],
        "share-00--sample、share-01--sample、share-02--sample 等 5 份 Share 已离线。"
    );
    assert_eq!(
        m[1].event_payload.as_ref().unwrap()["summaryZh"],
        "又有 1 份 Share 离线：share-05--sample。现在共 6 份离线。"
    );
    assert_eq!(
        m[2].event_payload.as_ref().unwrap()["summaryZh"],
        "6 份 Share 已全部恢复，前后约 12 分钟。"
    );
    assert_eq!(
        m[2].body,
        "All 6 Shares are back online. The outage lasted about 12 minutes."
    );
    for msg in m {
        let payload = msg.event_payload.unwrap();
        assert_eq!(payload["summary"], msg.body);
        assert!(!payload.to_string().contains('@'));
        assert_eq!(payload.as_object().unwrap().len(), 2);
    }
    assert_eq!(
        f.number("SELECT count(*) FROM share_market_events WHERE event_type='service_recovered'")
            .await,
        6
    );
    assert_eq!(f.number("SELECT count(*) FROM client_chat_system_outbox WHERE source_kind='share_presence_state'
        AND source_event_id=installation_id AND status='completed' AND attempts=0").await,1);
}

#[tokio::test]
async fn reopening_uses_confirmation_time_and_a_new_name_joins_the_second_notice() {
    for (gap, again) in [(59, true), (60, false), (61, false)] {
        let f = Chat::new(&[2]).await;
        f.edge(180, &[0], true, 1).await;
        f.edge(420, &[0], false, 1).await;
        f.edge(420 + gap * 60, &[0, 1], true, 1).await;
        let m = f.messages().await;
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].body, "Share share-00--sample is offline.");
        assert_eq!(
            m[1].body,
            "Share share-00--sample is back online after about 5 minutes."
        );
        assert!(m[2].body.contains(&host(1)));
        assert_eq!(m[2].body.contains("offline again"), again);
        assert_eq!(
            m[2].event_payload.as_ref().unwrap()["summaryZh"]
                .as_str()
                .unwrap()
                .contains("第 2 次"),
            again
        );
    }
}

#[tokio::test]
async fn third_outage_is_quiet_and_the_long_reminder_uses_individual_streaks() {
    let f = Chat::new(&[3]).await;
    f.edge(180, &[0, 1], true, 1).await;
    f.edge(420, &[0, 1], false, 1).await;
    f.edge(780, &[0], true, 1).await;
    f.edge(1020, &[0], false, 0).await;
    f.edge(1380, &[0], true, 0).await;
    f.edge(2280, &[1], true, 0).await;
    f.edge(2550, &[0], false, 0).await;
    assert_eq!(f.cycle(3000).await, 0); // Room down for 30 minutes, neither Share for 30.
    f.edge(3360, &[2], true, 1).await;
    assert_eq!(f.cycle(3899).await, 0);
    assert_eq!(f.cycle(3900).await, 1);
    assert_eq!(f.cycle(3930).await, 0);
    f.edge(4200, &[1, 2], false, 0).await;
    assert_eq!(f.cycle(7799).await, 0);
    assert_eq!(f.cycle(7800).await, 1);
    assert_eq!(f.cycle(7830).await, 0);
    let m = f.messages().await;
    assert_eq!(m.len(), 6);
    assert_eq!(
        m[3].body,
        "1 more Share is offline: share-02--sample. 2 are offline now."
    );
    assert_eq!(
        m[4].body,
        "Share share-01--sample has been offline for 30 minutes."
    );
    assert_eq!(
        m[5].event_payload.as_ref().unwrap()["summaryZh"],
        "Share 已全部稳定在线 1 小时。这段时间离线 3 次，涉及 3 份 Share，共 58 分钟。"
    );
    assert_eq!(
        m[5].body,
        "All Shares have been online for 1 hour. There were 3 outages affecting 3 Shares, 58 minutes in total."
    );
}

#[tokio::test]
async fn a_brief_healthy_probe_interrupts_only_that_shares_long_timer() {
    let f = Chat::new(&[2]).await;
    f.edge(180, &[0, 1], true, 1).await;
    f.edge(420, &[0, 1], false, 1).await;
    f.edge(780, &[0, 1], true, 1).await;
    f.observe(2370, &[0], false).await;
    assert_eq!(f.cycle(2370).await, 0);
    f.observe(2400, &[0], true).await;
    assert_eq!(f.cycle(2400).await, 1);
    assert_eq!(
        f.messages().await[3].body,
        "Share share-01--sample has been offline for 30 minutes."
    );
    assert_eq!(f.cycle(4200).await, 0);
}

#[tokio::test]
async fn rollback_keeps_health_and_restart_keeps_the_window_and_long_notice() {
    let mut f = Chat::new(&[1]).await;
    f.sql(
        "CREATE TRIGGER reject_message BEFORE INSERT ON client_chat_system_outbox
        WHEN NEW.source_kind='share_presence' BEGIN SELECT RAISE(ABORT,'reject'); END;",
    )
    .await;
    f.confirm(180, &[0], true).await;
    assert!(
        f.store
            .reconcile_share_presence_chat(at(180))
            .await
            .is_err()
    );
    assert_eq!(
        f.number("SELECT count(*) FROM client_chat_system_outbox")
            .await,
        0
    );
    assert_eq!(
        f.number("SELECT count(*) FROM share_presence_state WHERE state='offline'")
            .await,
        1
    );
    assert_eq!(
        f.number("SELECT count(*) FROM share_market_events WHERE event_type='service_offline'")
            .await,
        1
    );
    f.sql("DROP TRIGGER reject_message").await;
    assert_eq!(f.cycle(210).await, 1);
    let original = f.messages().await;
    f.sql(
        "UPDATE client_chat_system_outbox SET status='pending' WHERE source_kind='share_presence'",
    )
    .await;
    assert_eq!(
        f.store.process_client_chat_system_outbox(10).await.unwrap(),
        1
    );
    assert_eq!(json!(f.messages().await), json!(original));
    f.edge(420, &[0], false, 1).await;
    f.edge(780, &[0], true, 1).await;
    drop(f.store);
    f.store = AppStore::new(&f.config).unwrap();
    f.epoch = "restart";
    f.observe(810, &[0], true).await;
    assert_eq!(f.cycle(810).await, 0);
    assert_eq!(f.cycle(2400).await, 1);
    f.epoch = "restart-again";
    f.observe(2430, &[0], true).await;
    assert_eq!(f.cycle(2430).await, 0);
    f.edge(2700, &[0], false, 0).await;
    assert_eq!(f.cycle(6300).await, 1);
    let m = f.messages().await;
    assert_eq!(m.len(), 5);
    assert!(
        m[4].body
            .contains("2 outages affecting 1 Share, 38 minutes in total")
    );
}

#[tokio::test]
async fn inactive_shares_are_removed_without_inventing_recoveries() {
    for change in [
        "UPDATE shares SET share_status='disabled'",
        "UPDATE shares SET expires_at='2026-12-11T00:04:00Z'",
        "UPDATE shares SET subdomain='-'",
        "UPDATE shares SET installation_id='client-1'",
        "DELETE FROM shares",
    ] {
        let f = Chat::new(&[1]).await;
        f.edge(180, &[0], true, 1).await;
        f.sql(change).await;
        assert_eq!(f.cycle(240).await, 0, "{change}");
        assert_eq!(f.cycle(3840).await, 0, "{change}");
        assert_eq!(f.number("SELECT count(*) FROM client_chat_system_outbox WHERE source_kind='share_presence_state'
            AND json_extract(payload_json,'$.since') IS NULL").await,1);
        assert_eq!(f.messages().await.len(), 1);
    }

    let f = Chat::new(&[2]).await;
    f.edge(180, &[0, 1], true, 1).await;
    f.edge(420, &[0], false, 0).await;
    f.sql("UPDATE shares SET share_status='disabled' WHERE share_id='s1'")
        .await;
    assert_eq!(f.cycle(450).await, 1);
    assert_eq!(
        f.messages().await[1].body,
        "Share share-00--sample is back online after about 5 minutes."
    );

    let f = Chat::new(&[2]).await;
    f.edge(180, &[0, 1], true, 1).await;
    f.edge(420, &[0], false, 0).await;
    f.sql("UPDATE shares SET share_status='disabled' WHERE share_id='s0'")
        .await;
    f.edge(660, &[1], false, 1).await;
    assert_eq!(
        f.messages().await[1].body,
        "Share share-01--sample is back online after about 9 minutes."
    );
}

#[tokio::test]
async fn a_queued_recovery_cannot_reopen_a_room_or_overtake_a_new_outage() {
    for change in [
        "UPDATE chat_rooms SET status='archived'",
        "DELETE FROM installations",
        "",
    ] {
        let f = Chat::new(&[1]).await;
        f.edge(180, &[0], true, 1).await;
        f.confirm(420, &[0], false).await;
        f.store
            .reconcile_share_presence_chat(at(420))
            .await
            .unwrap();
        if change.is_empty() {
            f.confirm(780, &[0], true).await;
        } else {
            f.sql(change).await;
        }
        assert_eq!(
            f.store.process_client_chat_system_outbox(10).await.unwrap(),
            1
        );
        assert_eq!(f.messages().await.len(), 1);
        assert_eq!(f.cycle(780).await, usize::from(change.is_empty()));
        assert_eq!(
            f.number("SELECT count(*) FROM chat_messages WHERE event_type='service_recovered'")
                .await,
            0
        );
    }
}

#[tokio::test]
async fn upgrade_preserves_legacy_text_sequences_unread_and_both_page_directions() {
    let f = Chat::new(&[1]).await;
    let room = &f.rooms[0];
    let session = chat_test_session("sender", "sender@example.com");
    let post = |body: &str| {
        f.store
            .create_client_chat_message(room, &session, body.into(), Uuid::new_v4().to_string())
    };
    let first = post("one").await.unwrap();
    f.store
        .mark_client_chat_read(room, "reader", first.seq)
        .await
        .unwrap();
    f.confirm(180, &[0], true).await;
    {
        let conn = f.store.conn.lock().await;
        let legacy: String = conn
            .query_row(
                "SELECT last_offline_event_id FROM share_presence_state",
                [],
                |r| r.get(0),
            )
            .unwrap();
        client_chat::enqueue_client_system_event_tx(
            &conn,
            "client-0",
            "share_market",
            &legacy,
            "service_offline",
            json!({"summary":"old market text","marketKind":"share"}),
            &[],
            &at(180).to_rfc3339(),
        )
        .unwrap();
    }
    assert_eq!(
        f.store.process_client_chat_system_outbox(10).await.unwrap(),
        1
    );
    let third = post("two").await.unwrap();
    let old = f.messages().await;
    assert_eq!(old.len(), 3);
    assert_eq!(old[1].body, "old market text");
    let lookup = || {
        f.store
            .lookup_chat_rooms(vec!["client-0".into()], BTreeMap::new(), Some("reader"))
    };
    assert_eq!(lookup().await.unwrap().total_unread, 1);
    assert_eq!(f.cycle(210).await, 0);
    assert_eq!(
        f.store.get_chat_room_latest_seq(room, None).await.unwrap(),
        third.seq
    );
    f.edge(420, &[0], false, 1).await;
    assert_eq!(f.cycle(450).await, 0);
    let all = f.messages().await;
    assert_eq!(all.len(), 4);
    assert_eq!(json!(&all[..3]), json!(old));
    assert_eq!(all[3].event_type.as_deref(), Some("service_recovered"));
    assert!(all[3].seq > third.seq);
    let rooms = lookup().await.unwrap();
    assert_eq!(rooms.total_unread, 1);
    assert_eq!(rooms.rooms[0].latest_seq, all[3].seq);
    let preview = rooms.rooms[0].last_message.as_ref().unwrap();
    assert_eq!(preview.event_payload, all[3].event_payload);
    assert_eq!(preview.body, all[3].body);
    let before = f
        .store
        .list_chat_messages(room, None, Some(all[3].seq), None, 2)
        .await
        .unwrap();
    assert!(before.has_more);
    assert_eq!(json!(before.messages), json!(&old[1..]));
    let after = f
        .store
        .list_chat_messages(room, None, None, Some(third.seq), 1)
        .await
        .unwrap();
    assert!(!after.has_more);
    assert_eq!(json!(after.messages), json!(&all[3..]));
}

#[tokio::test]
async fn idle_cycle_reads_once_by_unique_key_and_does_not_write() {
    let f = Chat::new(&[6]).await;
    f.edge(180, &[0, 1, 2, 3, 4, 5], true, 1).await;
    let log = {
        let mut conn = f.store.conn.lock().await;
        conn.record_request_sql();
        conn.query_log.clone().unwrap()
    };
    f.store
        .reconcile_share_presence_chat(at(210))
        .await
        .unwrap();
    let mut statements = log.lock().unwrap().clone();
    // A freshly opened read handle initializes its connection-local PRAGMAs.
    statements.retain(|sql| !sql.starts_with("PRAGMA "));
    assert_eq!(statements.len(), 1, "{statements:?}");
    let conn = f.store.conn.lock().await;
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {}", statements[0]))
        .unwrap();
    let plan = stmt
        .query_map(params![at(210).to_rfc3339()], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("SEARCH o USING INDEX sqlite_autoindex_client_chat_system_outbox_")
            && plan.contains("source_kind=? AND source_event_id=? AND installation_id=?"),
        "{plan}"
    );
    assert!(
        plan.contains("SEARCH e USING INDEX sqlite_autoindex_share_market_events_"),
        "{plan}"
    );
}

#[test]
fn invalid_share_labels_never_appear_in_public_summaries() {
    for name in ["owner@example.com", "example.com/path", "a b", "-"] {
        let payload = crate::notification_compose::share_presence_copy("offline", &[name], 1, 1, 0);
        assert_eq!(
            payload,
            json!({"summaryZh":"1 份 Share 已离线。","summary":"1 Share is offline."})
        );
    }
}

// The source records are confirmed edges, alternating down/back for each Share.
// Place both the initial observation and its confirmation on the 30 s probe grid.
#[tokio::test]
async fn replay_sg_chat_21d() {
    let timeline: Vec<(usize, usize, Vec<f64>)> =
        serde_json::from_str(include_str!("../../../tests/fixtures/sg-chat-21d.json")).unwrap();
    let f = Chat::new(&[13, 5, 2]).await;
    let mut probes = BTreeMap::<i64, Vec<_>>::new();
    for (room, share, minutes) in timeline {
        for (index, minute) in minutes.into_iter().enumerate() {
            let time = (minute * 2.0).floor() as i64 * 30;
            let offline = index % 2 == 0;
            let start = time - if offline { 180 } else { 120 };
            probes
                .entry(start)
                .or_default()
                .push((room, share, offline, false));
            probes
                .entry(time)
                .or_default()
                .push((room, share, offline, true));
        }
    }
    let mut down = vec![BTreeSet::new(); 3];
    let mut named = down.clone();
    let mut back = [None; 3];
    let mut latest = [false; 3];
    let mut counts = vec![BTreeMap::<String, usize>::new(); 3];
    let mut seq = 0_i64;
    let stable = crate::notification_kinds::CLIENT_STABLE_SECS;
    for time in (0..=21 * 24 * 3600).step_by(30) {
        let was: Vec<_> = down.iter().map(|s| !s.is_empty()).collect();
        for (room, share, offline, confirm) in probes.remove(&time).unwrap_or_default() {
            f.observe(time, &[share], offline).await;
            if confirm {
                if offline {
                    assert!(down[room].insert(share));
                } else {
                    assert!(down[room].remove(&share));
                }
            }
        }
        let mut posted: Vec<Vec<(String, String, String)>> = vec![vec![]; 3];
        let made = f.cycle(time).await;
        if made > 0 {
            let conn = f.store.conn.lock().await;
            let mut stmt = conn.prepare(
                "SELECT m.seq,m.room_id,m.source_event_id,m.event_type,m.body,
                        json_extract(m.event_payload_json,'$.summaryZh'),json_extract(o.payload_json,'$.named')
                 FROM chat_messages m JOIN chat_rooms r ON r.id=m.room_id
                 JOIN client_chat_system_outbox o ON o.source_kind='share_presence_state'
                   AND o.source_event_id=r.installation_id AND o.installation_id=r.installation_id
                 WHERE m.seq>?1 ORDER BY m.seq").unwrap();
            let rows = stmt
                .query_map(params![seq], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
                .unwrap();
            for row in rows {
                let (next, id, key, kind, en, zh, all) = row.unwrap();
                seq = next;
                let room = f.rooms.iter().position(|v| v == &id).unwrap();
                let phase = key.split(':').nth(3).unwrap();
                *counts[room].entry(phase.into()).or_default() += 1;
                latest[room] = kind == "service_offline";
                if !down[room].is_empty() {
                    assert!(
                        latest[room],
                        "recovery while offline in room {room} at {time}"
                    );
                    let recorded: BTreeSet<String> = serde_json::from_str(&all).unwrap();
                    assert!(
                        down[room]
                            .iter()
                            .all(|s| recorded.contains(&format!("s{s}")))
                    );
                }
                posted[room].push((phase.into(), zh, en));
            }
            assert_eq!(posted.iter().map(Vec::len).sum::<usize>(), made);
        }
        for room in 0..3 {
            if !was[room] && back[room].is_some_and(|t| time - t >= stable) {
                named[room].clear();
            }
            if down[room].is_empty() {
                if was[room] {
                    back[room] = Some(time);
                }
                continue;
            }
            assert!(
                latest[room],
                "last Share message in room {room} at {time} says recovered"
            );
            let new: Vec<_> = down[room].difference(&named[room]).copied().collect();
            if !new.is_empty() {
                let (phase, zh, en) = posted[room]
                    .iter()
                    .find(|(p, _, _)| matches!(p.as_str(), "offline" | "again" | "joined"))
                    .unwrap_or_else(|| panic!("missing names in room {room} at {time}: {new:?}"));
                let announced: Vec<_> = if phase == "joined" {
                    new
                } else {
                    down[room].iter().copied().collect()
                };
                for id in announced.iter().take(3) {
                    assert!(
                        zh.contains(&host(*id)) && en.contains(&host(*id)),
                        "{zh} / {en}"
                    );
                }
                if announced.len() > 3 {
                    assert!(zh.contains(&format!("等 {} 份", announced.len())));
                    assert!(en.contains(&format!("{} ", announced.len())));
                    assert!(!en.contains(&host(announced[3])) && !zh.contains(&host(announced[3])));
                }
                named[room].extend(announced);
            }
            assert!(down[room].is_subset(&named[room]));
        }
    }
    assert!(probes.is_empty());
    assert_eq!(
        f.number(
            "SELECT count(*) FROM share_market_events
                  WHERE event_type IN ('service_offline','service_recovered')"
        )
        .await,
        366
    );
    let mut total = 0;
    for (room, by_kind) in counts.iter().enumerate() {
        let n = by_kind.values().sum::<usize>();
        println!("room {room}: {n} messages, {by_kind:?}");
        total += n;
    }
    println!("Share chat: 366 -> {total}");
    assert_eq!(
        f.number("SELECT count(*) FROM chat_messages").await,
        total as i64
    );
    assert!(total <= 80);
}
