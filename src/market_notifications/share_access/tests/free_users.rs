use super::*;
use crate::share_daily::tests::{SHARE, T, alive, market};
use free::{ENDED, LISTED};

const HOUR: i64 = 3_600_000;
const ANN: &str = "ann@example.org";
type Watch = Monitor<Option<String>>;

fn requests(c: &Connection, id: &str, email: &str, ms: i64, n: i64) {
    for _ in 0..n {
        c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
             app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
             cache_creation_tokens,is_streaming,user_email,created_at)
             SELECT ?1,installation_id,share_id,'private@example.org','p','192.0.2.1','codex','m','m',
                200,1,1,1,0,0,0,?2,?3 FROM shares WHERE share_id=?4",
            params![Uuid::new_v4().to_string(),email,ms / 1000,id]).unwrap();
    }
}

fn former(c: &Connection, id: &str, ms: i64) {
    put(c, id, &grant(ms), ms);
    c.execute(
        "UPDATE shares SET user_grants_json='{}' WHERE share_id=?1",
        params![id],
    )
    .unwrap();
    requests(c, id, GUEST, ms, 3);
}

fn former_guest() -> Connection {
    let c = fixture();
    former(&c, "alpha", NOW);
    c
}

fn check(m: &mut Watch, c: &Connection, ms: i64) {
    m.tick_free(c, at(ms)).unwrap();
}

fn listed() -> (Connection, String) {
    let (c, id) = market();
    c.execute("UPDATE market_notification_outbox SET status='sent'", [])
        .unwrap();
    requests(&c, SHARE, ANN, T, 3);
    (c, id)
}

fn shop(m: &mut Watch, c: &Connection, ms: i64) {
    alive(c, ms);
    check(m, c, ms);
}

#[test]
fn distinct_callers_and_both_window_checks_seek_client_first_call() {
    let c = former_guest();
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {}", free::CALLERS))
        .unwrap()
        .query_map(
            params![r#"["alpha"]"#, NOW / 1000, Option::<&str>::None],
            |r| r.get::<_, String>(3),
        )
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap();
    let logs: Vec<_> = plan
        .iter()
        .filter(|s| s.contains("share_request_logs"))
        .collect();
    assert_eq!(logs.len(), 3, "{plan:?}");
    assert!(
        logs.iter().all(|s| s.contains("SEARCH")
            && s.contains("client_first_call")
            && s.contains("share_id=? AND user_email")),
        "{plan:?}"
    );
    assert_eq!(
        logs.iter()
            .filter(|s| s.contains("user_email=? AND created_at"))
            .count(),
        2,
        "{plan:?}"
    );
}

#[test]
fn only_three_successes_in_thirty_days_and_a_recent_last_call_for_endings() {
    let c = fixture();
    c.execute("UPDATE shares SET user_grants_json='{}'", [])
        .unwrap();
    let users = |ms| count_tx(&c, "alpha", ms).unwrap();
    requests(&c, "alpha", GUEST, NOW - 30 * DAY, 2);
    requests(&c, "alpha", GUEST, NOW - 14 * DAY, 2);
    c.execute_batch(
        "UPDATE share_request_logs SET is_health_check=1 WHERE rowid=1;
        UPDATE share_request_logs SET status_code=300 WHERE rowid=2",
    )
    .unwrap();
    assert_eq!(users(NOW), 0);
    requests(&c, "alpha", "Guest@Example.test", NOW - 30 * DAY, 1);
    c.execute(
        "UPDATE share_request_logs SET status_code=299 WHERE rowid=5",
        [],
    )
    .unwrap();
    assert_eq!(users(NOW), 1);
    assert_eq!(users(NOW + 1000), 0);
    former(&c, "too-old", NOW - 14 * DAY - 1000);
    let mut m = Watch::default();
    check(&mut m, &c, NOW - HOUR);
    check(&mut m, &c, NOW);
    let item = claim(&c, NOW);
    assert_eq!(item.event_kind, ENDED);
    assert_eq!(
        item.payload["shares"],
        json!([{"id":"alpha","name":"alpha","marketAvailable":false}])
    );
    assert_eq!(count_tx(&c, "too-old", NOW).unwrap(), 1);
}

#[test]
fn preview_ignores_mode_and_history_but_never_counts_owners_grants_or_ineligible_users() {
    let c = former_guest();
    requests(&c, "alpha", "owner@example.test", NOW, 3);
    requests(&c, "alpha", "unknown@example.test", NOW, 3);
    history_row(&c, NOW, LISTED);
    c.execute("UPDATE shares SET free_access=1", []).unwrap();
    let users = || count_tx(&c, "alpha", NOW).unwrap();
    assert_eq!(users(), 1);
    for sql in [
        "UPDATE users SET email_verified_at=NULL WHERE id='guest'",
        "UPDATE users SET status='disabled' WHERE id='guest'",
        "UPDATE shares SET user_grants_json='{\"guest@example.test\":{\"email\":\"guest@example.test\",\"active\":false}}'",
        "UPDATE shares SET user_grants_json='{\"alias\":{\"email\":\"GUEST@example.test\",\"role\":\"shareto\"}}'",
        "UPDATE shares SET user_grants_json='{\"Guest@example.test\":{\"email\":\"alias\",\"role\":\"token_market_paused\"}}'",
        "INSERT INTO market_share_trial_scopes(id,buyer_user_id,provider_user_id,share_id,ended_reason,ended_at) VALUES('t','guest','owner','alpha','ended','a')",
        "INSERT INTO share_market_rental_identities(id,share_id,buyer_email,provenance,created_at)
            VALUES('old','alpha','Guest@example.test','historical_record','a')",
    ] {
        c.execute_batch("SAVEPOINT one").unwrap();
        c.execute_batch(sql).unwrap();
        assert_eq!(users(), 0, "{sql}");
        c.execute_batch("ROLLBACK TO one; RELEASE one").unwrap();
    }
    assert_eq!(users(), 1);
}

#[test]
fn even_ended_daily_access_released_pool_members_and_token_key_attempts_are_not_free() {
    let (c, offer) = listed();
    let users = || count_tx(&c, SHARE, T).unwrap();
    assert_eq!(users(), 1);
    c.execute_batch("SAVEPOINT rented").unwrap();
    c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
        buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
        VALUES('past','paid',?1,?2,'client-a','ann',?3,'seller','e','ended',1,1)",params![offer,SHARE,ANN]).unwrap();
    assert_eq!(users(), 0);
    c.execute_batch("ROLLBACK TO rented; RELEASE rented; SAVEPOINT pooled")
        .unwrap();
    c.execute("INSERT INTO share_daily_pools(id,provider_user_id,provider_email,plan,total_daily_usd,min_daily_usd,
        rate_milli,trial_enabled,target_daily_usd,status,closes_ms,reached_ms,bind_by_ms,offer_id,ended_ms,created_ms)
        VALUES('p','seller','seller@example.org','chatgpt_pro_20x',300,30,50,0,60,'bound',1,1,1,?1,1,1)",params![offer]).unwrap();
    c.execute("INSERT INTO share_daily_pool_members(id,pool_id,buyer_user_id,buyer_email,daily_usd,amount_units,
        commission_bps,commission_version,hold_id,request_key,status,created_ms,updated_ms)
        VALUES('m','p','ann',?1,30,1,0,1,'h','r','released',1,1)",params![ANN]).unwrap();
    assert_eq!(users(), 0);
    c.execute_batch("ROLLBACK TO pooled; RELEASE pooled")
        .unwrap();
    let hold = crate::market_wallet::reserve_wallet_tx(
        &c,
        "ann",
        "token_order",
        "order",
        "generation",
        8_640_000,
        None,
        &at(T).to_rfc3339(),
    )
    .unwrap();
    c.execute(
        "INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms)
        VALUES('key','ann','private','private','1234',1,1)",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,
        deadline_ms,status,input_estimate,input_cap,output_cap,reserve_units)
        VALUES('order','ann','key','order','req','a','{}',?1,1,10,'active',0,1,1,8640000)",params![hold]).unwrap();
    c.execute("INSERT INTO token_market_attempts(id,order_id,position,seller,share_id,model,pool,binding,generation,account_generation,started_ms)
        VALUES('attempt','order',1,'seller',?1,'a','pool','{}',1,1,1)",params![SHARE]).unwrap();
    assert_eq!(users(), 0);
}

#[test]
fn reopening_restarts_the_hour_and_bad_grants_do_not_block_a_merged_notice() {
    let c = former_guest();
    for id in ["beta", "broken", "expired", "deleted"] {
        former(&c, id, NOW);
    }
    c.execute_batch(
        "UPDATE shares SET share_status='offline' WHERE share_id='alpha';
        UPDATE shares SET share_status='paused',subdomain='192.0.2.1' WHERE share_id='beta';
        UPDATE shares SET user_grants_json='{' WHERE share_id='broken';
        UPDATE shares SET expires_at='2020-01-01T00:00:00Z' WHERE share_id='expired';
        UPDATE shares SET share_status='deleted' WHERE share_id='deleted'",
    )
    .unwrap();
    let mut m = Watch::default();
    check(&mut m, &c, NOW);
    c.execute("UPDATE shares SET free_access=1", []).unwrap();
    check(&mut m, &c, NOW + HOUR / 2);
    c.execute("UPDATE shares SET free_access=0", []).unwrap();
    check(&mut m, &c, NOW + HOUR);
    check(&mut m, &c, NOW + 2 * HOUR - 1);
    assert_eq!(count(&c, ENDED), 0);
    check(&mut m, &c, NOW + 2 * HOUR);
    let page = feed_tx(&c, "guest", None).unwrap();
    assert_eq!(page.unread, 1);
    let shares = &page.items[0].payload["shares"];
    assert_eq!(shares.as_array().unwrap().len(), 2);
    assert_eq!(shares[1]["name"], "Share");
    assert!(!shares.to_string().contains('@'));
    c.execute("UPDATE market_notification_outbox SET status='sent'", [])
        .unwrap();
    let mut restarted = Watch::default();
    check(&mut restarted, &c, NOW + 3 * HOUR);
    check(&mut restarted, &c, NOW + 4 * HOUR);
    assert_eq!(count(&c, ENDED), 1);
}

#[test]
fn listing_within_the_hour_replaces_ending_and_later_withdrawal_never_sends_one() {
    let (c, offer) = listed();
    let mut m = Watch::default();
    c.execute("UPDATE share_daily_offers SET status='paused'", [])
        .unwrap();
    shop(&mut m, &c, T);
    c.execute("UPDATE share_daily_offers SET status='active'", [])
        .unwrap();
    shop(&mut m, &c, T + HOUR / 2);
    shop(&mut m, &c, T + HOUR);
    assert_eq!((count(&c, ENDED), count(&c, LISTED)), (0, 0));
    let now = T + HOUR + HOUR / 2;
    shop(&mut m, &c, now);
    let item = claim(&c, now);
    assert_eq!(item.event_kind, LISTED);
    let share = &item.payload["shares"][0];
    assert_eq!(share["offerId"], offer);
    assert_eq!(share["dailyUnits"], "12960000");
    assert_eq!(share["trial"], true);
    finish_tx(&c, &item, &Ok("email:sent".into()), &at(now).to_rfc3339()).unwrap();
    for (i, status) in ["paused", "active"].into_iter().enumerate() {
        c.execute("UPDATE share_daily_offers SET status=?1", params![status])
            .unwrap();
        let mut restart = Watch::default();
        let ms = now + (i as i64 * 2 + 1) * HOUR;
        shop(&mut restart, &c, ms);
        shop(&mut restart, &c, ms + HOUR);
    }
    assert_eq!((count(&c, ENDED), count(&c, LISTED)), (0, 1));
}

#[test]
fn ending_then_listing_get_separate_notices_and_the_bell_keeps_its_snapshot() {
    let (c, offer) = listed();
    let mut m = Watch::default();
    c.execute("UPDATE share_daily_offers SET status='paused'", [])
        .unwrap();
    shop(&mut m, &c, T);
    shop(&mut m, &c, T + HOUR);
    let ending = claim(&c, T + HOUR);
    assert_eq!(ending.event_kind, ENDED);
    finish_tx(
        &c,
        &ending,
        &Ok("email:sent".into()),
        &at(T + HOUR).to_rfc3339(),
    )
    .unwrap();
    c.execute("UPDATE share_daily_offers SET status='active'", [])
        .unwrap();
    shop(&mut m, &c, T + 2 * HOUR);
    shop(&mut m, &c, T + 3 * HOUR);
    let item = claim(&c, T + 3 * HOUR);
    assert_eq!(item.event_kind, LISTED);
    let now = &at(T + 3 * HOUR).to_rfc3339();
    assert!(!notice_current_tx(&c, &ending, now).unwrap());
    assert_eq!(
        email::destination(&item, HOST).unwrap(),
        format!("{HOST}/share-market/?offer={offer}")
    );
    c.execute(
        "UPDATE share_daily_offers SET total_daily_usd=45,trial_enabled=0",
        [],
    )
    .unwrap();
    let live = current_tx(&c, &item, now).unwrap().unwrap();
    // 30 would leave 15 unsellable. The only valid choice is all 45.
    assert_eq!(live["shares"][0]["dailyUnits"], "19440000");
    assert_eq!(live["shares"][0]["trial"], false);
    let page = feed_tx(&c, "ann", None).unwrap();
    assert_eq!(page.items[0].payload["shares"][0]["dailyUnits"], "12960000");
    c.execute("UPDATE share_daily_offers SET status='paused'", [])
        .unwrap();
    supersede(&c, &item, T + 3 * HOUR);
    c.execute("UPDATE share_daily_offers SET status='active'", [])
        .unwrap();
    shop(&mut m, &c, T + 4 * HOUR);
    assert_eq!((count(&c, ENDED), count(&c, LISTED)), (1, 1));
}

#[test]
fn blocked_buyers_receive_neither_notice_and_approval_still_allows_listing() {
    let (c, _) = listed();
    requests(&c, SHARE, "bob@example.org", T - 20 * DAY, 3);
    c.execute_batch("INSERT INTO market_counterparties(id,supplier_user_id,supplier_email,buyer_user_id,buyer_email,status,created_at,updated_at)
        VALUES('ann','seller','seller@example.org','ann','ann@example.org','active','a','a');
        INSERT INTO market_counterparty_access_rules VALUES('ann','share','paid','deny','a','a');
        INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,
            revision,created_at,updated_at) VALUES('seller','seller@example.org','share','paid','whitelist',1,'a','a')").unwrap();
    let mut m = Watch::default();
    shop(&mut m, &c, T);
    shop(&mut m, &c, T + HOUR);
    assert_eq!((count(&c, ENDED), count(&c, LISTED)), (0, 1));
    let item = claim(&c, T + HOUR);
    assert_eq!(item.recipient_user_id, "bob");
    assert_eq!(item.payload["shares"][0]["trial"], false);
    c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
        buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
        SELECT 'new','paid',id,share_id,installation_id,'bob','bob@example.org',provider_user_id,'e','pending',1,1
        FROM share_daily_offers",[]).unwrap();
    supersede(&c, &item, T + HOUR);
    assert_eq!(count(&c, LISTED), 0);
}

#[test]
fn each_channel_drops_new_grants_free_and_deleted_shares_and_refreshes_the_market_line() {
    let (c, _) = market();
    c.execute("UPDATE market_notification_outbox SET status='sent'", [])
        .unwrap();
    for id in ["alpha", "beta", "gamma"] {
        put(&c, id, &grant(T), T);
        c.execute(
            "UPDATE shares SET user_grants_json='{}' WHERE share_id=?1",
            params![id],
        )
        .unwrap();
        requests(&c, id, ANN, T, 3);
    }
    let mut m = Watch::default();
    shop(&mut m, &c, T);
    shop(&mut m, &c, T + HOUR);
    let item = claim(&c, T + HOUR);
    let stamp = &at(T + HOUR).to_rfc3339();
    assert_eq!(item.payload["shares"].as_array().unwrap().len(), 3);
    assert_eq!(item.payload["shares"][0]["marketAvailable"], true);
    c.execute_batch("UPDATE share_daily_offers SET status='paused';
        UPDATE shares SET user_grants_json='{\"ann@example.org\":{\"email\":\"ann@example.org\"}}' WHERE share_id='alpha'").unwrap();
    let live = || current_tx(&c, &item, stamp).unwrap().unwrap()["shares"].clone();
    assert_eq!(live().as_array().unwrap().len(), 2);
    assert_eq!(live()[0]["marketAvailable"], false);
    let bell = feed_tx(&c, "ann", None).unwrap();
    assert_eq!(bell.items[0].payload["shares"][0]["marketAvailable"], true);
    c.execute_batch(
        "UPDATE shares SET free_access=1 WHERE share_id='beta';
        UPDATE shares SET user_grants_json='{}' WHERE share_id='alpha'",
    )
    .unwrap();
    assert_eq!(
        live(),
        json!([{"id":"gamma","name":"gamma","marketAvailable":false}])
    );
    c.execute("DELETE FROM shares WHERE share_id='gamma'", [])
        .unwrap();
    supersede(&c, &item, T + HOUR);
    assert_eq!(count(&c, ENDED), 0);
    shop(&mut m, &c, T + 2 * HOUR);
    assert_eq!(count(&c, ENDED), 1);
}

#[test]
fn rolling_thirty_days_are_per_recipient_share_and_kind_and_idle_scans_need_no_write() {
    let c = former_guest();
    history_row(&c, NOW - 30 * DAY + HOUR, ENDED);
    let mut m = Watch::default();
    c.execute_batch("PRAGMA query_only=ON").unwrap();
    check(&mut m, &c, NOW - HOUR);
    check(&mut m, &c, NOW);
    assert_eq!(count(&c, ENDED), 1);
    c.execute_batch("PRAGMA query_only=OFF").unwrap();
    check(&mut m, &c, NOW + HOUR);
    assert_eq!(count(&c, ENDED), 2);
}

#[test]
fn both_channels_and_bell_data_are_private_and_links_follow_the_surviving_group() {
    let c = former_guest();
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('guest','share_access_ended',0,'a')",
        [],
    )
    .unwrap();
    for kind in [ENDED, LISTED] {
        assert!(opted_out_tx(&c, "guest", kind).unwrap());
        for multiple in [false, true] {
            let mut shares = vec![
                json!({"id":"a","name":"alpha","offerId":"sdo_1","dailyUnits":"12960000","trial":true,"marketAvailable":true}),
            ];
            if multiple {
                shares.push(json!({"id":"b","name":"192.0.2.1","offerId":"sdo_2","dailyUnits":"43200","trial":false}));
            }
            let item = example(kind, json!(shares));
            let n = market_copy::notice(&item, HOST).unwrap();
            let (subject, html, text) = render_email(&item, HOST);
            let telegram = n.text(false);
            let link = if kind == LISTED && !multiple {
                "/share-market/?offer=sdo_1"
            } else {
                "/share-market/"
            };
            assert_eq!(n.url.unwrap(), format!("{HOST}{link}"));
            assert!(html.contains(link) && text.contains(link));
            for output in [
                &item.payload["shares"].to_string(),
                &subject,
                &html,
                &text,
                &telegram,
            ] {
                assert!(!output.contains('@'));
            }
            for output in [&html, &text, &telegram] {
                assert!(output.contains("alpha") && !output.contains("192.0.2.1"));
                if kind == ENDED {
                    assert!(output.contains("新的请求会被拒绝。Share 市场里有别的可以租。"));
                    assert!(output.contains("Other Shares are available to rent."));
                } else {
                    assert!(output.contains("每天 $1.50 起。可以先试用。"));
                    assert!(output.contains("From $1.50 a day. A trial is available."));
                    assert_eq!(output.contains("$0.005"), multiple);
                }
            }
        }
    }
}

#[tokio::test]
async fn free_users_endpoint_is_owner_only_and_returns_only_the_count() {
    use crate::proxy::{
        ProxyRegistry,
        tests::{proxy_test_config, proxy_test_state},
    };
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt;
    let config = proxy_test_config("free-users");
    let state = proxy_test_state(&config, std::sync::Arc::new(ProxyRegistry::default()));
    {
        let c = state.store.conn.lock().await;
        seed(&c);
        former(&c, "alpha", Utc::now().timestamp_millis());
        c.execute("UPDATE shares SET free_access=1", []).unwrap();
        for user in ["owner", "guest"] {
            let session = crate::market_finance_auth::test_session(&c, user);
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![
                    crate::store::hash_token(&format!("test-{user}")),
                    session.session_id
                ],
            )
            .unwrap();
        }
    }
    let app = crate::api::router(state);
    for (user, id, expected) in [
        ("guest", "alpha", StatusCode::FORBIDDEN),
        ("owner", "absent", StatusCode::NOT_FOUND),
        ("owner", "alpha", StatusCode::OK),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/shares/{id}/free-users"))
                    .header("host", "router.test")
                    .header("authorization", format!("Bearer test-{user}"))
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [127, 0, 0, 1],
                        12999,
                    ))))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"count":1})
            );
        }
    }
}

#[test]
fn a_delayed_ending_is_obsolete_after_a_delivered_listing_even_if_it_is_gone() {
    let c = former_guest();
    let mut m = Watch::default();
    check(&mut m, &c, NOW);
    check(&mut m, &c, NOW + HOUR);
    let pending = claim(&c, NOW + HOUR);
    history_row(&c, NOW + 2 * HOUR, LISTED);
    supersede(&c, &pending, NOW + 3 * HOUR);
    assert_eq!((count(&c, ENDED), count(&c, LISTED)), (0, 1));
}

#[test]
fn a_released_seat_is_history_even_without_the_client_grant() {
    let c = former_guest();
    c.execute_batch("INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
        VALUES('old','alpha','desk','owner','owner@example.test','closed','a','a');
        INSERT INTO share_market_seats(id,listing_id,position,status,token_period_json,created_at,updated_at)
        VALUES('seat','old',1,'disabled','{}','a','a');
        INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,entitlement_id,
        owner_user_id,owner_email,renter_user_id,renter_email,status,token_period_json,offer_revision,created_at,updated_at)
        VALUES('old-sub','seat','old','alpha','desk','old-access','owner','owner@example.test',
        'guest','guest@example.test','released','{}',1,'a','a')").unwrap();
    assert_eq!(count_tx(&c, "alpha", NOW).unwrap(), 0);
}

#[test]
fn a_rental_pause_neither_consumes_the_listing_nor_creates_a_false_ending() {
    let (c, _) = listed();
    let mut m = Watch::default();
    let pause = |on: bool| {
        c.execute(
            "UPDATE market_finance_control SET new_orders_paused=?1",
            params![on],
        )
        .unwrap()
    };
    pause(true);
    shop(&mut m, &c, T);
    shop(&mut m, &c, T + HOUR);
    assert_eq!((count(&c, LISTED), count(&c, ENDED)), (0, 0));
    pause(false);
    shop(&mut m, &c, T + 2 * HOUR);
    shop(&mut m, &c, T + 3 * HOUR);
    let n = claim(&c, T + 3 * HOUR);
    assert_eq!(n.event_kind, LISTED);
    pause(true);
    supersede(&c, &n, T + 3 * HOUR);
    assert_eq!(count(&c, LISTED), 0);
    shop(&mut m, &c, T + 4 * HOUR);
    pause(false);
    for h in 5..=7 {
        shop(&mut m, &c, T + h * HOUR);
    }
    assert_eq!((count(&c, LISTED), count(&c, ENDED)), (1, 0));
}

#[test]
fn a_rental_pause_hides_the_market_for_every_share_in_an_ending() {
    let (c, _) = market();
    c.execute("UPDATE market_notification_outbox SET status='sent'", [])
        .unwrap();
    for id in ["alpha", "beta"] {
        put(&c, id, &grant(T), T);
        c.execute(
            "UPDATE shares SET user_grants_json='{}' WHERE share_id=?1",
            params![id],
        )
        .unwrap();
        requests(&c, id, ANN, T, 3);
    }
    let mut m = Watch::default();
    shop(&mut m, &c, T);
    shop(&mut m, &c, T + HOUR);
    let n = claim(&c, T + HOUR);
    assert_eq!(n.event_kind, ENDED);
    let time = at(T + HOUR).to_rfc3339();
    for paused in [true, false] {
        c.execute(
            "UPDATE market_finance_control SET new_orders_paused=?1",
            params![paused],
        )
        .unwrap();
        let mut bell = n.payload.clone();
        crate::market_notifications::recheck_advice(&c.page(), "ann", ENDED, &mut bell, T + HOUR);
        let outgoing = current_tx(&c, &n, &time).unwrap().unwrap();
        for p in [bell, outgoing] {
            let shares = p["shares"].as_array().unwrap();
            assert_eq!(shares.len(), 2);
            assert!(shares.iter().all(|s| s["marketAvailable"] == !paused));
        }
    }
    assert_eq!(n.payload["shares"][0]["marketAvailable"], true);
}
