use super::*;
use axum::{body::Body, http::Request};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

fn viewer(owner: bool) -> Viewer<'static> {
    Viewer {
        user_id: "reader",
        email: "reader@example.test",
        owner,
    }
}

fn mixed(c: &Connection, count: usize) {
    c.execute_batch("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
        VALUES('plan','client','seller','req',10,20,'move','finished',1,1);").unwrap();
    for i in 0..count {
        let id = format!("mixed-{i:03}");
        let (kind, object, oid, payload) = match i % 10 {
            0 => {
                c.execute("INSERT INTO user_notification_events(id,scope,category,event_kind,object_kind,object_id,created_at_ms)
                    VALUES(?1,'owner','system','operator_alert_resolved','incident',?1,100)",params![id]).unwrap();
                continue;
            }
            1 | 2 => {
                c.execute("INSERT INTO user_notification_events(id,scope,category,recipient_email,event_kind,object_kind,object_id,created_at_ms)
                    VALUES(?1,'user','client','reader@example.test',?2,'client',?3,100)",
                    params![id,if i%10==1 {"client_offline"} else {"client_recovered"},format!("host-{}",i/10)]).unwrap();
                continue;
            }
            3 => (
                "market_maintenance",
                "market_maintenance",
                "plan",
                json!({"action":"scheduled","revision":1}),
            ),
            4 => ("topup_credited", "topup", &id[..], json!({})),
            5 => (
                "client_lease_down",
                "client_lease",
                &id[..],
                json!({"leaseId":id}),
            ),
            6 => (
                "share_daily_renewal",
                "share_daily",
                &id[..],
                json!({"fit":{"dailyUsd":5},"dailyUsd":5,"subscriptionId":id,"atMs":100,"periodSeq":1}),
            ),
            7 => (
                "token_key_limit_low",
                "token_key",
                &id[..],
                json!({"keyId":id,"periodStart":"1","limitUnits":"100"}),
            ),
            8 => (
                "market_access_requested",
                "market_access_request",
                &id[..],
                json!({"requestId":id}),
            ),
            _ => (
                "voucher_order_updated",
                "voucher_order",
                &id[..],
                json!({"role":"buyer","status":"paid"}),
            ),
        };
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "buyer",
            "reader",
            kind,
            object,
            oid,
            &id,
            payload,
            "2026-12-01T12:00:00Z",
        )
        .unwrap();
    }
    // Keep the same mix of kinds on the first page in both query-count cases.
    c.execute_batch(
        "UPDATE market_notification_outbox SET id=dedupe_key WHERE dedupe_key LIKE 'mixed-%'",
    )
    .unwrap();
}

fn snapshot(c: &Connection) -> Vec<String> {
    [
        "market_notification_outbox",
        "user_notification_events",
        "user_notification_reads",
    ]
    .into_iter()
    .map(|table| {
        let cols = c
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        let query = format!(
            "SELECT json_group_array(json_array({})) FROM (SELECT * FROM {table} ORDER BY rowid)",
            cols.join(",")
        );
        c.query_row(&query, [], |r| r.get(0)).unwrap()
    })
    .collect()
}

fn pages(c: &Connection, v: &Viewer<'_>, expected: i64) -> Vec<NotificationView> {
    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let p = feed_tx(&c.page(), v, cursor.as_deref()).unwrap();
        assert_eq!(p.unread, expected);
        assert!(p.items.iter().all(|n| json!(n)["ended"] == n.ended));
        all.extend(p.items);
        cursor = p.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        all.iter()
            .filter(|n| !n.ended && n.read_at.is_none())
            .count() as i64,
        expected
    );
    assert_eq!(unread_tx(c, v).unwrap(), expected);
    all
}

#[test]
fn all_pages_and_receipts_use_one_definition_of_unread_without_writing_on_get() {
    let c = crate::test_support::database().unwrap();
    mixed(&c, 120);
    let v = viewer(true);
    let before = snapshot(&c);
    let all = pages(&c, &v, 84);
    assert_eq!(all.len(), 120);
    assert!(all.iter().all(|n| n.read_at.is_none()));
    assert_eq!(pages(&c, &viewer(false), 84).len(), 108);
    assert_eq!(before, snapshot(&c));
    let one = all.iter().find(|n| !n.ended).unwrap();
    let receipt = read_for_test(&c, &v, &one.id, &ReadRequest::default()).unwrap();
    assert_eq!(receipt.unread, 83);
    assert_eq!(pages(&c, &v, 83).len(), 120);
    let through = feed_tx(&c, &v, None).unwrap().read_through;
    assert_eq!(
        read_for_test(&c, &v, "all", &ReadRequest { through })
            .unwrap()
            .unread,
        0
    );
    let after = pages(&c, &v, 0);
    assert_eq!(after.iter().filter(|n| n.ended).count(), 36);
    assert!(after.iter().all(|n| n.read_at.is_some()));
}

#[test]
fn a_later_rowid_only_breaks_ties_in_the_original_outbox_timestamp() {
    let c = crate::test_support::database().unwrap();
    for (id, at, kind) in [
        (
            "newer",
            "2026-12-01T12:00:00.000200Z",
            "token_listing_resumed",
        ),
        (
            "older",
            "2026-12-01T12:00:00.000100Z",
            "token_listing_stopped",
        ),
    ] {
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "provider",
            "reader",
            kind,
            "token_listing",
            "listing",
            id,
            json!({}),
            at,
        )
        .unwrap();
    }
    let rows = pages(&c, &viewer(false), 1);
    assert!(
        rows.iter()
            .any(|n| n.event_kind == "token_listing_stopped" && n.ended)
    );
    assert!(
        rows.iter()
            .any(|n| n.event_kind == "token_listing_resumed" && !n.ended)
    );
}

#[test]
fn past_only_is_zero_before_marking_and_a_new_outage_stays_unread() {
    let c = crate::test_support::database().unwrap();
    mixed(&c, 4);
    let v = viewer(true);
    let one = read_for_test(&c, &v, "mixed-002", &ReadRequest::default()).unwrap();
    assert_eq!(one.unread, 0);
    assert_eq!(
        pages(&c, &v, 0)
            .iter()
            .filter(|n| n.read_at.is_none())
            .count(),
        3
    );
    c.execute_batch("INSERT INTO user_notification_events(id,scope,category,recipient_email,event_kind,object_kind,object_id,created_at_ms)
        VALUES('again','user','client','reader@example.test','client_offline','client','host-0',100),
              ('other','user','client','another@example.test','client_removed','client','host-0',101)").unwrap();
    for owner in [false, true] {
        let rows = pages(&c, &viewer(owner), 1);
        assert!(rows.iter().any(|n| n.id == "again" && !n.ended));
        assert!(rows.iter().all(|n| n.id != "other"));
    }
}

#[test]
fn feed_query_count_depends_on_kinds_not_number_of_notifications() {
    let mut counts = Vec::new();
    for count in [10, 200] {
        let mut c = crate::test_support::database().unwrap();
        mixed(&c, count);
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        c.query_log = Some(log.clone());
        let p = feed_tx(&c.page(), &viewer(true), None).unwrap();
        assert_eq!(p.unread, count as i64 * 7 / 10);
        let sql = log.lock().unwrap();
        assert!(!sql.is_empty());
        counts.push(sql.len());
    }
    assert_eq!(counts[0], counts[1]);
}

#[tokio::test]
async fn list_authenticates_and_finishes_while_the_writer_is_locked() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("notification-read"), Default::default());
    let db = &state.store.conn;
    let actor = {
        let c = db.lock().await;
        let actor = crate::market_finance_auth::test_session(&c, "reader");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![crate::store::hash_token("reader"), actor.session_id],
        )
        .unwrap();
        c.execute("INSERT INTO router_browser_sessions VALUES(?1,?2,'2100-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            params![crate::store::hash_token("browser_reader"),actor.session_id]).unwrap();
        mixed(&c, 10);
        actor
    };
    let app = router().with_state(state.clone());
    let writer = db.try_lock().unwrap();
    let before = snapshot(&writer);
    for (header, value, expected) in [
        ("authorization", "Bearer reader", 200),
        ("authorization", "Bearer invalid", 401),
        (
            "cookie",
            "tokenswitch_router_session=browser_reader; __Host-tokenswitch_router_session=browser_reader",
            200,
        ),
        (
            "cookie",
            "tokenswitch_router_session=browser_invalid; __Host-tokenswitch_router_session=browser_invalid",
            401,
        ),
    ] {
        let request = Request::builder()
            .uri("/v1/notifications")
            .header(header, value)
            .body(Body::empty())
            .unwrap();
        // Queue the request with the writer and every read permit held.
        // The very first poll must reach read(), including for invalid credentials.
        let gate = db.readers.clone().acquire_many_owned(4).await.unwrap();
        let mut response = Box::pin(app.clone().oneshot(request));
        assert!(futures_util::poll!(&mut response).is_pending());
        assert!(futures_util::poll!(Box::pin(db.reader_wait.notified())).is_ready());
        drop(gate);
        let response = response.await.unwrap();
        assert_eq!(response.status(), expected);
        if expected == 200 {
            let body = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["unread"], 7);
        }
    }
    assert_eq!(before, snapshot(&writer));
    let used: String = writer
        .query_row(
            "SELECT last_used_at FROM user_sessions WHERE id=?1",
            params![actor.session_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(used, actor.last_used_at.to_rfc3339());
}

#[test]
#[ignore = "manual timing on the .88 test machine"]
fn time_two_hundred_mixed_unread() {
    let mut c = crate::test_support::database().unwrap();
    mixed(&c, 200);
    let v = viewer(true);
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    c.query_log = Some(log.clone());
    for old in [true, false] {
        let mut samples = Vec::new();
        let mut queries = Vec::new();
        for _ in 0..30 {
            log.lock().unwrap().clear();
            let start = std::time::Instant::now();
            let tx = c
                .transaction_with_behavior(TransactionBehavior::ReadOnly)
                .unwrap();
            let db = tx.page();
            let page = if old {
                visible_page_tx(&db, &v, None)
            } else {
                feed_tx(&db, &v, None)
            }
            .unwrap();
            tx.commit().unwrap();
            samples.push(start.elapsed());
            queries.push(log.lock().unwrap().len());
            assert_eq!(page.unread, if old { 200 } else { 140 });
        }
        samples.sort();
        println!(
            "{} 30 samples median={:?} p95={:?} query counts={queries:?}",
            if old {
                "read_at only"
            } else {
                "read_at and ended"
            },
            (samples[14] + samples[15]) / 2,
            samples[28]
        );
    }
}

#[test]
fn invalid_payloads_stay_visible_and_do_not_poison_unread_counts() {
    let c = crate::test_support::database().unwrap();
    mixed(&c, 10);
    c.execute_batch("UPDATE market_notification_outbox SET payload_json='not json' WHERE event_kind IN ('market_maintenance','voucher_order_updated');
        UPDATE market_notification_outbox SET payload_json='[]',event_kind='topup_review_required' WHERE event_kind='topup_credited';").unwrap();
    let items = pages(&c, &viewer(true), 8);
    assert_eq!(items.len(), 10);
    assert!(items.iter().all(|n| n.payload.is_object()));
    assert!(
        items
            .iter()
            .filter(|n| n.id.starts_with("market:"))
            .all(|n| !n.ended)
    );
}

#[test]
fn a_deleted_advice_offer_cannot_break_a_page_or_trigger_per_item_queries() {
    let mut c = crate::test_support::database().unwrap();
    mixed(&c, 30);
    c.execute_batch(
        "UPDATE market_notification_outbox SET payload_json=json_object(
        'planAdvice',json_object('offerId',id,'dailyUsd',5))
        WHERE event_kind='topup_credited'",
    )
    .unwrap();
    let before = snapshot(&c);
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    c.query_log = Some(log.clone());
    let page = feed_tx(&c, &viewer(true), None).unwrap();
    assert_eq!(page.unread, 21);
    let receipts: Vec<_> = page
        .items
        .iter()
        .filter(|n| n.event_kind == "topup_credited")
        .collect();
    assert_eq!(receipts.len(), 3);
    assert!(
        receipts
            .iter()
            .all(|n| n.payload["planAdvice"].is_null() && !n.ended)
    );
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|s| s.contains("FROM share_daily_offers WHERE id IN"))
            .count(),
        1
    );
    assert_eq!(before, snapshot(&c));
}

#[test]
fn failed_batched_lookup_does_not_hide_the_feed_or_cancel_independent_facts() {
    let c = crate::test_support::database().unwrap();
    mixed(&c, 10);
    c.execute_batch("ALTER TABLE market_maintenance RENAME TO missing_maintenance")
        .unwrap();
    let items = pages(&c, &viewer(true), 8);
    assert_eq!(items.len(), 10);
    assert!(
        items
            .iter()
            .any(|n| n.event_kind == "market_maintenance" && !n.ended)
    );
    assert!(
        items
            .iter()
            .any(|n| n.event_kind == "client_offline" && n.ended)
    );
}

#[test]
fn quota_bell_rechecks_live_advice_once_per_page_and_does_not_write_snapshots() {
    use crate::share_daily::tests::{SHARE, alive, market};
    let (mut c, offer) = market();
    let viewer = Viewer {
        user_id: "ann",
        email: "ann@example.org",
        owner: false,
    };
    let now = c.page_time();
    let today = now.timestamp_millis().div_euclid(86_400_000);
    alive(&c, now.timestamp_millis());
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
        buyer_email,provider_user_id,entitlement_id,status,current_daily_usd,period_first_day,period_seq,created_ms,updated_ms)
        VALUES('sub','paid',?1,?2,'client-a','ann','ann@example.org','seller','grant','active',30,?3,1,1,1)",
        params![offer,SHARE,today]).unwrap();
    for (kind, day) in [
        ("share_daily_quota_low", today),
        ("share_daily_quota_used", today),
        ("share_daily_quota_used", today - 1),
    ] {
        crate::market_notifications::enqueue_user_notification_tx(
            &c, "buyer","ann",kind,"share_daily","sub",&format!("{kind}:{day}"),
            json!({"role":"buyer","subscriptionId":"sub","day":day,"overflowLimitUsd":9,"canAdd":true,"dailyUsd":30}),
            &now.to_rfc3339()).unwrap();
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    let original = snapshot(&c);
    let quota = || {
        feed_tx(&c, &viewer, None)
            .unwrap()
            .items
            .into_iter()
            .filter(|n| n.event_kind.starts_with("share_daily_quota_"))
            .collect::<Vec<_>>()
    };
    c.execute_batch("UPDATE market_finance_control SET new_orders_paused=1; UPDATE token_market_settings SET enabled=0").unwrap();
    log.lock().unwrap().clear();
    let rows = quota();
    assert_eq!(rows.len(), 3);
    for query in [
        "SELECT new_orders_paused",
        "FROM token_market_settings s WHERE s.id=1",
    ] {
        assert_eq!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|line| line.contains(query))
                .count(),
            1
        );
    }
    for n in rows {
        assert_eq!(n.ended, n.payload["day"] == today - 1);
        assert!(n.payload.get("overflowLimitUsd").is_none());
        assert_eq!(n.payload["canAdd"].as_bool(), (!n.ended).then_some(false));
        assert_eq!(
            n.payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("不能加额度"),
            !n.ended
        );
        assert!(
            !n.payload["summaryEn"]
                .as_str()
                .unwrap()
                .contains("Token Market")
        );
    }
    c.execute_batch("UPDATE market_finance_control SET new_orders_paused=0; UPDATE token_market_settings SET enabled=1").unwrap();
    for n in quota().into_iter().filter(|n| !n.ended) {
        assert_eq!(n.payload["canAdd"], true);
        assert_eq!(n.payload["overflowLimitUsd"], 0);
        assert!(
            n.payload["summaryZh"]
                .as_str()
                .unwrap()
                .contains("打开订阅可加额度")
        );
    }
    c.execute_batch(
        "ALTER TABLE market_finance_control RENAME TO missing_finance;
        ALTER TABLE token_market_settings RENAME TO missing_token_settings",
    )
    .unwrap();
    let rows = quota();
    assert_eq!(rows.len(), 3);
    for n in rows {
        assert!(n.payload.get("canAdd").is_none() && n.payload.get("overflowLimitUsd").is_none());
        assert!(!n.payload["summaryZh"].as_str().unwrap().contains("加额度"));
    }
    assert_eq!(snapshot(&c), original);
}

#[test]
fn grouped_updates_have_one_read_boundary_and_no_first_buyer_projection() {
    let c = crate::test_support::database().unwrap();
    let who = viewer(false);
    let ts = "2026-12-28T00:00:00+00:00";
    c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
        app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
        VALUES('o','s','i','reader','reader@example.test','codex','codex_oauth',100,30,50,'closed',1,1);
        INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
        provider_user_id,entitlement_id,status,created_ms,updated_ms)
        VALUES('a','paid','o','s','i','other','private@example.test','reader','a','ended',1,1)").unwrap();
    let send = |key: &str| {
        crate::market_notifications::enqueue_user_notification_tx(
        &c,"provider","reader","share_daily_ended","share_daily",key,key,
        json!({"subscriptionId":key,"share":"source","shareId":"s","role":"provider","reason":"cancelled"}),ts
    ).unwrap()
    };
    send("a");
    let first = feed_tx(&c, &who, None).unwrap();
    assert_eq!(first.items[0].payload["buyerEmail"], "private@example.test");
    send("b");
    let second = feed_tx(&c, &who, None).unwrap();
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].id, first.items[0].id);
    let p = &second.items[0].payload;
    assert_eq!(p["titleZh"], "2 份订阅已结束");
    assert_eq!(p["title"], "2 subscriptions have ended");
    assert!(p.get("shareId").is_none() && p.get("whole").is_none());
    assert!(!p.to_string().contains("buyerEmail") && !p.to_string().contains("dedupeKey"));
    assert_eq!(
        read_for_test(
            &c,
            &who,
            "all",
            &ReadRequest {
                through: first.read_through
            }
        )
        .unwrap()
        .unread,
        1
    );
    assert_eq!(
        read_for_test(&c, &who, &second.items[0].id, &ReadRequest::default())
            .unwrap()
            .unread,
        0
    );
    send("c");
    let last = feed_tx(&c, &who, None).unwrap();
    assert_eq!((last.items.len(), last.unread), (2, 1));
    crate::market_notifications::enqueue_user_notification_tx(
        &c,
        "provider",
        "reader",
        "token_restricted",
        "token_order",
        "order",
        "order",
        json!({"orderId":"order","role":"provider","amountUnits":"8640000","model":"alpha"}),
        ts,
    )
    .unwrap();
    crate::market_notifications::enqueue_user_notification_tx(
        &c,
        "provider",
        "reader",
        "token_restricted",
        "token_order",
        "next",
        "next",
        json!({"orderId":"next","role":"provider","amountUnits":"8640000","model":"alpha"}),
        ts,
    )
    .unwrap();
    let page = feed_tx(&c, &who, None).unwrap();
    let token = page
        .items
        .iter()
        .find(|i| i.event_kind == "token_restricted")
        .unwrap();
    assert_eq!(token.payload["titleZh"], "2 笔 Token 订单收益已冻结");
    assert!(
        token.payload["summaryEn"]
            .as_str()
            .unwrap()
            .contains("alpha ×2")
    );
}

#[test]
fn exit_bells_show_the_remaining_choices_then_age_out_together() {
    let c = crate::test_support::database().unwrap();
    let who = viewer(false);
    let event = "share_daily_exit_available";
    c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
        app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
        VALUES('o','a','i','seller','s@example.test','codex','codex_oauth',100,30,50,'active',1,1)").unwrap();
    for (id, reason) in [("a", "outage"), ("b", "outage"), ("c", "downgraded")] {
        c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
            provider_user_id,entitlement_id,status,exit_notice_ms,created_ms,updated_ms)
            VALUES(?1,'paid','o',?1,'i','reader','reader@example.test','seller',?1,'active',1,1,1)",params![id]).unwrap();
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "buyer",
            "reader",
            event,
            "share_daily",
            id,
            id,
            json!({"role":"buyer","reason":reason,"shareId":id,"share":id,"subscriptionId":id}),
            "2026-12-28T00:00:00+00:00",
        )
        .unwrap();
    }
    let all = feed_tx(&c, &who, None).unwrap();
    assert_eq!((all.items.len(), all.unread), (2, 2));
    let group = all.items.iter().find(|n| n.object_id == "a").unwrap();
    assert_eq!(group.payload["titleZh"], "2 份订阅可以提前退出并退款");
    c.execute(
        "UPDATE share_daily_subscriptions SET exit_notice_ms=NULL WHERE id!='b'",
        [],
    )
    .unwrap();
    let left = feed_tx(&c, &who, None).unwrap();
    let live = left.items.iter().find(|n| !n.ended).unwrap();
    assert_eq!(left.unread, 1);
    assert_eq!(live.id, group.id);
    assert_eq!(live.object_id, "b");
    assert_eq!(live.payload["titleZh"], "当前订阅可提前退出并退款");
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE id='b'",
        [],
    )
    .unwrap();
    let past = feed_tx(&c, &who, None).unwrap();
    assert_eq!(past.unread, 0);
    assert!(past.items.iter().all(|n| n.ended && n.read_at.is_none()));
    assert_eq!(
        past.items
            .iter()
            .find(|n| n.id == group.id)
            .unwrap()
            .payload["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn offline_listing_history_keeps_each_group_unread_until_its_last_client_is_done() {
    use crate::share_daily::tests::{SHARE, market, share};
    let (mut c, _) = market();
    let seller = Viewer {
        user_id: "seller",
        email: "seller@example.org",
        owner: false,
    };
    let now = c.page_time();
    let seen = now - chrono::Duration::days(5);
    let seen_ms = seen.timestamp_millis();
    let deadline = (seen + chrono::Duration::days(7)).timestamp_millis();
    share(&c, "second");
    c.execute("INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64)
        VALUES('b','b','linux','1',?1,?1,'local')",params![seen.to_rfc3339()]).unwrap();
    c.execute(
        "UPDATE installations SET last_seen_at=?1",
        params![seen.to_rfc3339()],
    )
    .unwrap();
    c.execute_batch("UPDATE shares SET installation_id='b' WHERE share_id='second';
        INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms)
        VALUES('s','second','b','owner@example.org','seller','market@example.org','p','[]',1,1)").unwrap();
    let part = |id: &str, share: &str| {
        json!({"installationId":id,"shareId":share,"client":id,
        "lastSeenMs":seen_ms,"deadlineMs":deadline,"listings":1,"subscriptions":0,"resumes":true})
    };
    let a = part("client-a", SHARE);
    let b = part("b", "second");
    let mut past = a.clone();
    past["deadlineMs"] = json!(now.timestamp_millis() - 1);
    for (key, parts) in [
        ("both", json!([a, b])),
        ("expired", json!([past])),
        ("missing", json!([part("missing", SHARE)])),
        ("invalid", json!([{"shareId":SHARE}])),
    ] {
        crate::market_notifications::enqueue_user_notification_tx(
            &c,
            "provider",
            "seller",
            "share_listing_expiring",
            "share_daily",
            SHARE,
            key,
            json!({"role":"provider","stage":72,"items":parts}),
            &now.to_rfc3339(),
        )
        .unwrap();
    }
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    c.query_log = Some(log.clone());
    let page = feed_tx(&c, &seller, None).unwrap();
    c.query_log = None;
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|sql| sql.contains("m.paid_seller"))
            .count(),
        1
    );
    assert_eq!(page.unread, 3);
    assert_eq!(page.items.iter().filter(|n| n.ended).count(), 1);
    assert!(page.items.iter().all(|n| n.category == "service"));
    assert!(feed_tx(&c, &viewer(false), None).unwrap().items.is_empty());
    let id = &page
        .items
        .iter()
        .find(|n| n.payload["items"].as_array().unwrap().len() == 2)
        .unwrap()
        .id;
    let group = || {
        feed_tx(&c, &seller, None)
            .unwrap()
            .items
            .into_iter()
            .find(|n| &n.id == id)
            .unwrap()
    };
    assert!(
        group().payload["titleZh"]
            .as_str()
            .unwrap()
            .contains("2 份挂售")
    );
    c.execute(
        "UPDATE installations SET last_seen_at=?1 WHERE id='client-a'",
        params![now.to_rfc3339()],
    )
    .unwrap();
    let remaining = group();
    assert!(!remaining.ended);
    assert_eq!(remaining.payload["items"], json!([b]));
    assert_eq!(
        remaining.payload["title"],
        "Bring Client b back to keep 1 listing"
    );
    assert_eq!(unread_tx(&c, &seller).unwrap(), 3);
    c.execute(
        "UPDATE token_market_listings SET retired_ms=?1",
        params![now.timestamp_millis()],
    )
    .unwrap();
    assert!(group().ended);
    assert_eq!(group().payload["items"], json!([a, b]));
    assert_eq!(unread_tx(&c, &seller).unwrap(), 2);
    assert_eq!(feed_tx(&c, &seller, None).unwrap().unread, 2);
}
