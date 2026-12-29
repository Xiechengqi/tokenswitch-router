use super::*;

// One call per minute, with the minute in input_tokens to select fixtures.
fn logs(c: &Connection, share: &str, n: i64) {
    c.execute(
        "WITH RECURSIVE minutes(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM minutes WHERE i<?1)
         INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
             app_type,model,request_model,actual_model,status_code,latency_ms,first_token_ms,input_tokens,
             output_tokens,cache_read_tokens,cache_creation_tokens,is_streaming,stream_status,user_email,created_at)
         SELECT 'private-call-'||?2||i,'client-a',?2,'private-name','p','p','codex','alias','asked','actual',
             200,2000,1000,i,50,0,0,1,'completed','ann@example.org',?3+i*60 FROM minutes",
        params![n,share,T/1000],
    ).unwrap();
}

#[test]
fn guest_seller_and_buyer_see_only_their_own_scope() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    subscribed(&c, &buyer("bob"), &offer, 30, T);
    logs(&c, SHARE, 37);
    c.execute_batch(
        "UPDATE share_request_logs SET status_code=429 WHERE input_tokens IN (1,2);
         UPDATE share_request_logs SET user_email='bob@example.org',first_token_ms=500 WHERE input_tokens BETWEEN 21 AND 27;
         UPDATE share_request_logs SET status_code=503 WHERE input_tokens=21;
         UPDATE share_request_logs SET user_email='token@market.example' WHERE input_tokens BETWEEN 28 AND 30;
         UPDATE share_request_logs SET user_email='SELLER@example.org' WHERE input_tokens=31;
         UPDATE share_request_logs SET is_health_check=1 WHERE input_tokens=32;
         UPDATE share_request_logs SET request_kind='image' WHERE input_tokens=33;
         UPDATE share_request_logs SET request_kind='video' WHERE input_tokens=34;
         UPDATE share_request_logs SET status_code=403 WHERE input_tokens=35;
         UPDATE share_request_logs SET output_tokens=0,is_streaming=0 WHERE input_tokens=36;
         UPDATE share_request_logs SET created_at=1 WHERE input_tokens=37;"
    ).unwrap();
    let ts = T + HOUR_MS;
    let public = views::catalog(&c, None, 30, None, ts).unwrap();
    let item = &public["items"][0];
    assert_eq!(
        item["speed"],
        json!({"model":"actual","firstMsP50":1000.0,
        "tokensPerSecP50":25.0,"successMilli":900,"samples":30,"slow":false})
    );
    assert!(item.get("failures").is_none());
    for secret in [
        "@",
        "private-call-",
        "private-name",
        "userEmail",
        "requestId",
    ] {
        assert!(!public.to_string().contains(secret));
    }
    let selling = views::selling(&c, "seller", ts).unwrap();
    assert_eq!(selling["items"][0]["speed"], item["speed"]);
    assert_eq!(
        selling["items"][0]["failures"],
        json!([{"code":"429","count":2}])
    );
    let listed = views::selling_detail(&c, &super::offer(&c, &offer).unwrap(), ts).unwrap();
    assert_eq!(listed["speed"], item["speed"]);
    assert!(listed["subscriptions"][0].get("speed").is_none());
    let me = views::mine(&c, &ann, ts).unwrap();
    let own = &me["items"][0]["speed"];
    assert_eq!(own["samples"], 20);
    assert_eq!(own["successMilli"], 900);
    assert_eq!(
        views::detail(&c, &sub(&c, &id).unwrap(), false, ts).unwrap()["speed"],
        *own
    );
    let bob = views::mine(&c, &buyer("bob"), ts).unwrap();
    let other = &bob["items"][0]["speed"];
    assert_eq!(other["samples"], 7);
    assert_eq!(other["firstMsP50"], 500.0);
    assert!(other["successMilli"].is_null());
}

#[test]
fn most_used_actual_model_and_independent_thresholds() {
    let (c, id) = market();
    logs(&c, SHARE, 21);
    c.execute_batch(
        "UPDATE share_request_logs SET usage_state='missing' WHERE input_tokens=1;
         UPDATE share_request_logs SET actual_model='other',first_token_ms=100,output_tokens=900 WHERE input_tokens BETWEEN 11 AND 19;
         UPDATE share_request_logs SET status_code=502 WHERE input_tokens>=20;"
    ).unwrap();
    let offers = [offer(&c, &id).unwrap()];
    let at = |n| {
        let book = speed::market(&c, &offers, T + n * MINUTE_MS).unwrap();
        json!({"speed":book[&id].speed,"failures":book[&id].failures})
    };
    assert!(at(4)["speed"].is_null());
    let five = at(5);
    assert_eq!(five["speed"]["firstMsP50"], 1000.0);
    assert!(five["speed"]["tokensPerSecP50"].is_null());
    assert_eq!(at(6)["speed"]["tokensPerSecP50"], 25.0);
    let nineteen = at(19);
    assert_eq!(nineteen["speed"]["model"], "actual");
    assert_eq!(nineteen["speed"]["firstMsP50"], 1000.0);
    assert_eq!(nineteen["speed"]["tokensPerSecP50"], 25.0);
    assert!(nineteen["speed"]["successMilli"].is_null());
    let twenty = at(20);
    assert_eq!(twenty["speed"]["successMilli"], 950);
    assert_eq!(twenty["failures"], json!([]));
    assert_eq!(at(21)["failures"], json!([{"code":"5xx","count":2}]));
    c.execute("UPDATE share_request_logs SET is_streaming=0", [])
        .unwrap();
    let success_only = at(22);
    assert!(success_only["speed"]["firstMsP50"].is_null());
    assert!(success_only["speed"]["tokensPerSecP50"].is_null());
    assert_eq!(success_only["speed"]["samples"], 21);
    assert!(success_only["speed"]["successMilli"].is_number());
}

#[test]
fn slow_requires_three_other_active_sellers_of_the_same_model_and_twice_the_median() {
    let (c, own) = market();
    let base = offer(&c, &own).unwrap();
    let mut offers = vec![base.clone()];
    for (share, seller) in [
        ("own", "seller"),
        ("a", "alice"),
        ("aa", "alice"),
        ("b", "bob"),
        ("other", "cat"),
        ("c", "cat"),
    ] {
        offers.push(Offer {
            id: id("sdo"),
            share: share.into(),
            seller: seller.into(),
            ..base.clone()
        });
    }
    for o in &offers {
        logs(&c, &o.share, 5);
    }
    c.execute_batch(
        "UPDATE share_request_logs SET first_token_ms=500;
         UPDATE share_request_logs SET actual_model='different' WHERE share_id='other';
         UPDATE share_request_logs SET first_token_ms=1000 WHERE share_id='share-a';
         UPDATE share_request_logs SET first_token_ms=999 WHERE share_id='own';",
    )
    .unwrap();
    let ts = T + HOUR_MS;
    let slow = |items: &[Offer], i: usize| {
        json!(speed::market(&c, items, ts).unwrap()[&items[i].id].speed)["slow"].clone()
    };
    offers.last_mut().unwrap().status = "paused".into();
    assert_eq!(slow(&offers, 0), false);
    offers.last_mut().unwrap().status = "active".into();
    assert_eq!(slow(&offers, 0), true);
    assert_eq!(slow(&offers, 1), false);
}

#[test]
fn one_indexed_query_for_one_or_two_hundred_shares_with_two_per_share_limits() {
    let (mut c, own) = market();
    let base = offer(&c, &own).unwrap();
    logs(&c, SHARE, 410);
    let ts = T + 410 * MINUTE_MS;
    let plan = rows(
        &c,
        &format!("EXPLAIN QUERY PLAN {}", speed::RECENT),
        params![
            json!({(SHARE):"seller@example.org"}).to_string(),
            (ts - WEEK_MS) / 1000,
            ts / 1000,
            false
        ],
        |r| r.get::<_, String>(3),
    )
    .unwrap()
    .join("\n");
    assert!(
        plan.contains("SEARCH share_request_logs USING INDEX idx_share_request_logs_share_id"),
        "{plan}"
    );
    c.query_log = Some(Default::default());
    let count = |offers: &[Offer], ts| {
        let log = c.query_log.as_ref().unwrap();
        log.lock().unwrap().clear();
        let book = speed::market(&c, offers, ts).unwrap();
        assert_eq!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|s| s.contains("share_request_logs"))
                .count(),
            1
        );
        json!(book[&own].speed)
    };
    assert_eq!(count(std::slice::from_ref(&base), ts)["samples"], 200);
    c.execute(
        "UPDATE share_request_logs SET is_health_check=1 WHERE input_tokens>14",
        [],
    )
    .unwrap();
    let mut offers = vec![base.clone()];
    offers.extend((1..200).map(|i| Offer {
        id: id("sdo"),
        share: format!("quiet-{i}"),
        ..base.clone()
    }));
    // Of the latest 400 only calls 11..14 remain. Earlier calls cannot fill the sample.
    assert!(count(&offers, ts + MINUTE_MS).is_null());
}
