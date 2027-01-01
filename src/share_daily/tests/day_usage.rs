use super::*;
use crate::model_pricing::{ContextTier, ServiceTier};
use crate::store::share_value_quotas::owner_prices::{OwnerRates, owner_model_price};
use axum::response::IntoResponse;

pub(super) fn log(c: &Connection, id: &str, at: i64, model: &str, input: i64) {
    c.execute(
        "INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,actual_model,status_code,latency_ms,input_tokens,output_tokens,
            cache_read_tokens,cache_creation_tokens,is_streaming,user_email,client_family,created_at,started_at_ms,error_message)
         VALUES(?1,'client-a',?2,?2,'p','p','codex','alias','asked',?3,200,1,?4,0,0,0,0,?5,'claude-code',?6,?7,'private')",
        params![id, SHARE, model, input, buyer("ann").email, at/1000, at],
    ).unwrap();
}

fn view(c: &Connection, id: &str, ts: i64) -> Value {
    let day = breakdown::Day::read(c, Some("ann"), id, day_of(T), ts, 30).unwrap();
    let mut price = owner_model_price(
        "a",
        "",
        &OwnerRates {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 125_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: None,
        },
    );
    price
        .rates
        .get_mut(&(ServiceTier::Priority, ContextTier::Base))
        .unwrap()
        .input_micros_per_1m = 2_000_000;
    day.view(c, |model, _| (model != "unknown").then_some(&price))
        .unwrap()
}

#[test]
fn two_keys_account_for_the_six_requests_in_one_subscription() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    for key in ["Alice", "Bob"] {
        c.execute("INSERT INTO user_api_tokens(id,user_id,name,token_hash,token_prefix,scopes_json,created_at)
            VALUES(?1,'ann',?1,?1,?1,'[]',?2)",params![key,time(T).unwrap()]).unwrap();
        for n in 0..3 {
            let request = format!("{key}-{n}");
            log(&c, &request, T + n, "a", 1_000_000);
            c.execute("INSERT INTO share_key_requests(request_id,key_id,share_id,installation_id,accepted_at)
                VALUES(?1,?2,?3,'client-a',?4)",params![request,key,SHARE,T/1000]).unwrap();
        }
    }
    snapshot(&c, &id, 6_000_000_000_000, T + 3, 1);
    let v = view(&c, &id, T + 3);
    assert_eq!(v["usedPicos"], "6000000000000");
    assert_eq!(
        v["keys"],
        json!([
            {"id":"Alice","name":"Alice","amount":"3000000000000","requests":3},
            {"id":"Bob","name":"Bob","amount":"3000000000000","requests":3}
        ])
    );
    assert_eq!(v["otherPicos"], "0");
}

#[test]
fn prices_once_per_call_and_merges_tiers_without_losing_fractional_micros() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    log(&c, "standard", T, "A", 1_000_000);
    log(&c, "fast", T + 1, "a", 1_000_000);
    log(&c, "cheap", T + 2, "b", 1_000_000);
    c.execute_batch("UPDATE share_request_logs SET effective_service_tier='priority' WHERE request_id='fast';
        UPDATE share_request_logs SET output_tokens=5,cache_read_tokens=1 WHERE request_id='standard';").unwrap();
    let total = 4_000_010_125_000;
    snapshot(&c, &id, total, T + 3, 1);
    let v = view(&c, &id, T + 3);
    let sum = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|r| r["amount"].as_str().unwrap().parse::<i128>().unwrap())
            .sum::<i128>()
    };
    assert_eq!(v["usedPicos"], total.to_string());
    assert_eq!(v["otherPicos"], "0");
    assert_eq!(sum(&v["models"]), total);
    assert_eq!(
        v["keys"],
        json!([{"id":null,"name":null,"amount":total.to_string(),"requests":3}])
    );
    assert_eq!(sum(&v["requests"]["latest"]), total);
    assert_eq!(
        v["models"][0],
        json!({"model":"a","requests":2,"amount":"3000010125000","input":2_000_000,"cached":1,"output":5,
        "switched":{"requests":0,"extra":null,"names":[]}})
    );
    assert_eq!(v["requests"]["expensive"][0]["atMs"], T + 1);
    assert_eq!(v["requests"]["latest"][0]["tool"], "claude");
    assert!(!v.to_string().contains("private"));
}

#[test]
fn only_the_buyer_sees_calls_between_activation_and_stop_even_within_one_second() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let first = buy(&c, &ann, &offer, 30, T).unwrap();
    client(&c, true, T + 2);
    for user in [Some("bob"), Some("seller"), Some("admin"), None] {
        let error = breakdown::Day::read(&c, user, &first, day_of(T), T + 3, 30)
            .err()
            .unwrap();
        assert_eq!(error.into_response().status(), StatusCode::NOT_FOUND);
    }
    atomic(&c, |c| settle::stop(c, &sub(c, &first)?, "exit", T + 4)).unwrap();
    client(&c, true, T + 5);
    let second = subscribed(&c, &ann, &offer, 30, T + 6);
    for i in [1, 2, 4, 5, 6, 8] {
        log(&c, &i.to_string(), T + i, "a", 1);
    }
    for (id, offset) in [(&first, 2), (&second, 6)] {
        let v = view(&c, id, T + 7);
        assert_eq!(v["models"][0]["requests"], 1);
        assert_eq!(v["requests"]["latest"][0]["atMs"], T + offset);
    }
}

pub(super) fn token_order(c: &Connection) {
    let hold = wallet::reserve_wallet_tx(
        c,
        "ann",
        "token_order",
        "order",
        "generation",
        USD,
        None,
        &time(T).unwrap(),
    )
    .unwrap();
    c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,
        deadline_ms,status,input_estimate,input_cap,output_cap,reserve_units)
        VALUES('order','ann','key','order','req','a','{}',?1,1,10,'active',0,1,1,?2)",params![hold,USD]).unwrap();
    c.execute("INSERT INTO token_market_attempts(id,order_id,position,seller,share_id,model,pool,binding,generation,account_generation,started_ms)
        VALUES('attempt','order',1,'seller',?1,'a','pool','{}',1,1,1)",params![SHARE]).unwrap();
}

#[test]
fn excludes_probes_other_accounts_and_market_orders_and_keeps_unpriced_failures() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    token_order(&c);
    for key in ["order", "attempt", "probe", "bob", "elsewhere"] {
        log(&c, key, T, "a", 1_000_000);
    }
    log(&c, "mine", T + 1, "unknown", 100);
    log(&c, "refused", T + 1, "", 0);
    c.execute_batch(
        "UPDATE share_request_logs SET is_health_check=1 WHERE request_id='probe';
        UPDATE share_request_logs SET share_id='another' WHERE request_id='elsewhere';
        UPDATE share_request_logs SET user_email='bob@example.org' WHERE request_id='bob';
        UPDATE share_request_logs SET status_code=503 WHERE request_id='mine';
        UPDATE share_request_logs SET model='',status_code=403 WHERE request_id='refused';",
    )
    .unwrap();
    snapshot(&c, &id, 10_000_000_000, T + 2, 1);
    let v = view(&c, &id, T + 2);
    assert_eq!(v["models"].as_array().unwrap().len(), 1);
    assert!(v["models"][0]["amount"].is_null());
    let latest = v["requests"]["latest"].as_array().unwrap();
    assert_eq!(
        latest.len(),
        2,
        "a refused request is listed, but no model used it"
    );
    assert!(latest.iter().any(|r| r["status"] == 503));
    assert_eq!(v["otherPicos"], "0");
    snapshot(&c, &id, 120_000_000_000, T + 3, 2);
    assert_eq!(view(&c, &id, T + 3)["otherPicos"], "120000000000");
}

#[test]
fn lists_are_bounded_independently_and_expiry_keeps_only_the_meter() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    used(&c, &id, day_of(T), 1, true);
    for n in 0..45 {
        log(&c, &n.to_string(), T + n, "a", 45 - n);
    }
    log(&c, "tomorrow", (day_of(T) + 1) * DAY_MS, "a", 100);
    let v = view(&c, &id, T + DAY_MS);
    assert_eq!(v["models"][0]["requests"], 45);
    for (key, offset) in [("latest", 25), ("expensive", 19)] {
        let list = v["requests"][key].as_array().unwrap();
        assert_eq!(list.len(), 20);
        assert_eq!(list[19]["atMs"], T + offset);
    }
    let day = breakdown::Day::read(&c, Some("ann"), &id, day_of(T), T + 31 * DAY_MS, 30).unwrap();
    assert!(day.expired);
    assert_eq!(
        day.expired_view(),
        json!({"usedPicos":"1000000000000","expired":true})
    );
}

#[test]
fn switched_requests_keep_the_asked_model_alias_rules_and_price_difference() {
    use crate::model_price_catalog::PricingCatalog;
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    log(&c, "switched", T, "opus", 1_000_000);
    log(&c, "same-date", T + 1, "opus", 1_000_000);
    log(&c, "same-case", T + 2, "opus", 1_000_000);
    log(&c, "unpriced", T + 3, "opus", 1_000_000);
    c.execute_batch(
        "UPDATE share_request_logs SET request_model='haiku-20251001' WHERE request_id='switched';
        UPDATE share_request_logs SET request_model='opus-20260101' WHERE request_id='same-date';
        UPDATE share_request_logs SET request_model='OPUS' WHERE request_id='same-case';
        UPDATE share_request_logs SET request_model='made-up-small' WHERE request_id='unpriced';",
    )
    .unwrap();
    let rates = |input| OwnerRates {
        input,
        output: 0,
        cache_read: 0,
        cache_write_5m: 0,
        cache_write_1h: None,
    };
    let catalog = PricingCatalog::for_tests(vec![
        owner_model_price("opus", "", &rates(4_000_000)),
        owner_model_price("haiku", "", &rates(1_000_000)),
    ]);
    let day = breakdown::Day::read(&c, Some("ann"), &id, day_of(T), T + 4, 30).unwrap();
    let v = day
        .view(&c, |model, at| {
            catalog.lookup(model, at).map(|(_, price)| price)
        })
        .unwrap();
    assert_eq!(
        v["models"][0]["switched"],
        json!({"requests":2,"extra":"3000000000000","names":["haiku-20251001","made-up-small"]})
    );
    let rows = v["requests"]["latest"].as_array().unwrap();
    let asked = |at| rows.iter().find(|row| row["atMs"] == at).unwrap()["requested"].clone();
    assert_eq!(asked(T), json!("haiku-20251001"));
    assert_eq!(asked(T + 1), Value::Null);
    assert_eq!(asked(T + 2), Value::Null);
    assert_eq!(asked(T + 3), json!("made-up-small"));
}

#[tokio::test]
async fn comparisons_follow_the_request_once_without_changing_daily_debits() {
    use crate::token_market::usage_check::{Burns, public, refresh};
    let (c, offer) = market();
    let sub = subscribed(&c, &buyer("ann"), &offer, 30, T);
    c.execute(
        "UPDATE shares SET share_name='private@example.org' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    let add = |c: &Connection, n: i64| {
        let id = format!("usage-{n}");
        let user = if n % 2 == 0 { "ann" } else { "bob" };
        log(c, &id, T + n, "Actual", 10_000);
        c.execute("UPDATE share_request_logs SET user_email=?2,cache_read_tokens=12000,cache_creation_tokens=8000,
            output_tokens=800 WHERE request_id=?1",params![id,buyer(user).email]).unwrap();
        c.execute("INSERT INTO usage_observations VALUES('share',?1,?2,'client-a',?3,'seller',NULL,10000,750,0,?4)",params![id,SHARE,user,T+n]).unwrap();
    };
    for n in 0..29 {
        add(&c, n);
    }
    // A log without a Router observation does not supply a zero denominator.
    log(&c, "old", T + 31, "Actual", 1_000_000);
    snapshot(&c, &sub, 123_000_000, T + 32, 1);
    let before = wallet_of(&c, "ann");
    let conn = crate::database_lock::DatabaseLock::new(c);
    let read = |c: &Connection| {
        public(c, "share", SHARE, None, Some("seller"))
            .unwrap()
            .unwrap()
    };
    // Fresh input at 1, cache reads at 0.1, cache writes at 1 and output at 2.
    let prices = crate::model_price_catalog::PricingCatalog::for_tests(vec![owner_model_price(
        "actual",
        "",
        &OwnerRates {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 100_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: None,
        },
    )]);
    let burn = |c: &Connection| Burns::read(c, "share").unwrap().get("seller", SHARE, "");
    refresh(&conn, &prices, T + 32).await.unwrap();
    {
        let c = conn.lock().await;
        assert_eq!(read(&c)["inputHigh"], false);
        assert_eq!(burn(&c), None);
        add(&c, 29);
    }
    for ts in [T + 33, T + 34] {
        refresh(&conn, &prices, ts).await.unwrap();
    }
    {
        let c = conn.lock().await;
        let notice = read(&c);
        assert_eq!(notice["model"], "actual");
        assert_eq!(notice["inputHigh"], true);
        assert_eq!(notice["ratio"], 3.);
        // 10,000 + 1,200 + 8,000 for the input. The 19,000 Tokens allowed hold
        // the 18,000 dear ones and 1,000 cache reads, so 18,100. The output is
        // 1,600 in both: three times the Tokens, 6% of the money.
        let (charged, fair) = c
            .query_row("SELECT charged,fair FROM usage_comparisons", [], |r| {
                Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?))
            })
            .unwrap();
        assert!((charged - 30. * 20_800.).abs() < 1e-3, "{charged}");
        assert!((fair - 30. * 19_700.).abs() < 1e-3, "{fair}");
        assert_eq!(burn(&c), Some(1056));
        assert_eq!(notice["outputHigh"], false);
        let v = view(&c, &sub, T + 34);
        assert_eq!(v["usedPicos"], "123000000");
        let requests = &v["requests"]["latest"];
        assert!(requests[0]["routerEstimate"].is_null());
        assert_eq!(
            requests[1]["routerEstimate"],
            json!({"input":10000,"output":750,"thinkingOff":false})
        );
        assert_eq!(requests[1]["cached"], 20000);
        assert_eq!(wallet_of(&c, "ann"), before);
        for user in ["ann", "seller"] {
            let (n, raw): (i64, String) = c
                .query_row(
                    "SELECT count(*),max(payload_json) FROM market_notification_outbox
                WHERE event_kind='usage_high' AND recipient_user_id=?1",
                    params![user],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(n, 1);
            assert!(!raw.contains('@') && raw.contains(SHARE));
        }
        assert_eq!(c.query_row("SELECT count(*) FROM operator_alert_signal_outbox WHERE kind='market_share_usage_high' AND transition='firing'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        c.execute("UPDATE share_request_logs SET input_tokens=30000,cache_read_tokens=0,cache_creation_tokens=0 WHERE request_id LIKE 'usage-%'",[]).unwrap();
    }
    refresh(&conn, &prices, T + 34).await.unwrap();
    {
        let c = conn.lock().await;
        // The same count, all of it at the full price.
        assert_eq!(burn(&c), Some(1534));
        c.execute(
            "UPDATE share_request_logs SET input_tokens=10000 WHERE request_id LIKE 'usage-%'",
            [],
        )
        .unwrap();
    }
    refresh(&conn, &prices, T + 35).await.unwrap();
    refresh(&conn, &prices, T + 35 + DAY_MS).await.unwrap();
    assert_eq!(read(&*conn.lock().await)["inputHigh"], true);
    refresh(&conn, &prices, T + 35 + 2 * DAY_MS).await.unwrap();
    let c = conn.into_inner();
    assert_eq!(read(&c)["inputHigh"], false);
    assert_eq!(burn(&c), None);
    assert_eq!(view(&c, &sub, T + 35)["usedPicos"], "123000000");
    assert_eq!(wallet_of(&c, "ann"), before);
}
