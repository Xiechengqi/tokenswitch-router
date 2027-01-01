use super::*;

#[test]
fn verification_matches_the_frozen_view_for_each_outcome() {
    let c = trials::fresh();
    // Use the actual checksummed definition, independent of the new view.
    let (_, old) = include_str!("../../../schema/0235_token_market_trials.sql")
        .split_once("CREATE VIEW token_market_verified_orders AS")
        .unwrap();
    c.execute_batch(&format!(
        "CREATE TEMP VIEW old_verified AS {}",
        old.split_once(';').unwrap().0
    ))
    .unwrap();
    let compare = |id: &str, expected| {
        let pair = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM old_verified WHERE id=?1),
                    EXISTS(SELECT 1 FROM token_market_verified_orders WHERE id=?1)",
                params![id],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
            )
            .unwrap();
        assert_eq!(pair, (expected, expected), "{id}");
    };
    let free = trials::buy(&c, Api::Responses, "web", &[trials::willing("trial")], T).unwrap();
    evidence::create(&c, &free.order).unwrap();
    seal(&c, &free);
    receipt(&c, &free, 1, 1000, T + 500);
    evidence::settle(&c, &free.order, T + 5000).unwrap();
    compare(&free.order, true);

    wallet::credit_verified_topup_tx(&c, "b", "topup", 500, "proof", &time(T).unwrap()).unwrap();
    let t = terms(&c);
    let purchase = |pool, outcome| {
        let a = start(&c, &t, &[offer(pool, pool)], T + 6000).unwrap();
        atomic(&c, |c| settle_tx(c, &a.order, outcome, T + 6100)).unwrap();
        compare(&a.order, true);
        a.order
    };
    purchase("failure", Outcome::Failed("failed"));
    let paid = purchase("paid", complete(45000));
    assert!(billed(&c, &paid).1 > MINIMUM);
    let refund = purchase("refund", complete(5000));
    for (id, actor, state) in [
        (&paid, "router", "credited"),
        (&refund, "owner", "disputed"),
        (&refund, "owner", "refunded"),
    ] {
        atomic(&c, |c| {
            payout_tx(c, id, actor, state, "test", T + 7000 + MATURITY_MS)
        })
        .unwrap();
        compare(id, true);
    }
    c.execute_batch("DROP TRIGGER trg_market_journal_postings_no_update")
        .unwrap();
    assert_eq!(
        c.execute(
            "UPDATE market_journal_postings SET signed_units=signed_units+1
        WHERE journal_id=(SELECT id FROM market_journal_transactions WHERE source_kind='token_order'
        AND source_id=?1 AND action='supplement') AND account_kind='wallet_available'",
            params![paid]
        )
        .unwrap(),
        1
    );
    compare(&paid, false);
    compare(&refund, true);
}

#[test]
fn mixed_attempts_match_the_previous_load_queries() {
    let c = memory(100);
    // Only the attempts matter. A newer seq can have an older timestamp.
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<80)
        INSERT INTO token_market_attempts(id,order_id,position,seller,share_id,model,pool,binding,
            generation,account_generation,started_ms,finished_ms,effect,decision_json)
        SELECT i,i,1,'s',iif(i=79,'b','a'),iif(i=80,'other',?1),'pool',
            iif(i<=35,'{}',json_object('api','chat')),0,0,
            iif(i BETWEEN 15 AND 35,?2-900000,?2-100),iif(i>=78,NULL,?2),
            iif(i<=35 OR i%2=0,'model','success'),json_object('class','short') FROM n",
        params![MODEL, T],
    )
    .unwrap();
    // The last 32 responses include just 11 in-window faults. Filtering by
    // time first would see all 14 and change the quality decision.
    let mut a = offer("pool", "a");
    a.concurrency = 2;
    let mut b = offer("pool", "b");
    b.binding.api = Api::Chat;
    for model in [MODEL, "other"] {
        let offers = [a.clone(), b.clone()];
        let actual = loads(&c, &offers, model, None, Some("short"), T).unwrap();
        for (o, load) in offers.iter().zip(actual) {
            let old = c.query_row("SELECT
                (SELECT count(*) FROM token_market_attempts WHERE pool=?1 AND model=?2 AND finished_ms IS NULL),
                (SELECT count(*) FROM token_market_attempts WHERE pool=?1 AND finished_ms IS NULL),
                (SELECT count(*) FROM token_market_attempts WHERE share_id=?3 AND finished_ms IS NULL),
                coalesce((SELECT max(seq) FROM token_market_attempts WHERE share_id=?3 AND model=?2),0),
                (SELECT count(*)>=12 AND (sum(effect='model')*4>=count(*) OR
                    (count(output_ms)>=12 AND sum(output_ms-started_ms>15000)*2>count(output_ms)))
                 FROM (SELECT effect,output_ms,started_ms,decision_json FROM token_market_attempts
                    WHERE pool=?1 AND model=?2 AND coalesce(json_extract(binding,'$.api'),'responses')=?4 ORDER BY seq DESC LIMIT 32)
                 WHERE started_ms>?5-900000 AND effect IN ('success','model') AND decision_json->>'class'='short')",
                params![o.pool,model,o.share,o.binding.api.id(),T],|r|Ok((r.get(0)?,r.get(1)?,r.get::<_,i64>(2)?>=o.concurrency,r.get(3)?,r.get(4)?))).unwrap();
            assert_eq!(
                (
                    load.in_flight,
                    load.total,
                    load.busy,
                    load.share_turn,
                    load.quality
                ),
                old
            );
        }
    }
}

#[tokio::test]
async fn paid_order_query_plans_through_worker_verification() {
    let buyer = "plan-buyer";
    let (state, key) = trials::queued_trial(buyer).await;
    // Use the ordinary entry point and permit checks, with a loopback Client.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback(|| async {
        axum::Json(json!({"status":"completed","model":"astra",
            "output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}],
            "usage":{"input_tokens":1,"input_tokens_details":{"cached_tokens":0},"output_tokens":2}}))
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for id in ["paid", "free"] {
        state
            .proxy
            .set_route_with_kind(
                id.into(),
                address.to_string(),
                crate::proxy::RouteKind::Share,
                Some("i".into()),
                None,
                Some(id.into()),
                None,
                false,
                1,
                None,
            )
            .await;
    }
    {
        let mut c = state.store.conn.lock().await;
        c.pragma_update(None, "foreign_keys", true).unwrap();
        wallet::credit_verified_topup_tx(&c, buyer, "paid", 5000, "proof", &time(now()).unwrap())
            .unwrap();
        c.execute_batch("UPDATE installations SET control_secret_b64='test-control-secret-at-least-thirty-two-bytes';
            UPDATE token_market_keys SET limit_units=432000000;").unwrap();
        c.record_request_sql();
    }
    let response = inference::handle(state.clone(), trials::trial_request(&key)).await;
    assert_eq!(response.status(), 200);
    let id = response.headers()["x-tokenswitch-order-id"]
        .to_str()
        .unwrap()
        .to_owned();
    axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    server.abort();

    let mut c = state.store.conn.lock().await;
    settle_astra(&state, &c, &id);
    c.assert_request_plans(&[
        "k.key_hash",
        "INSERT INTO token_market_orders",
        "WITH candidates AS",
        "SET permit_ms",
        "SET delivered_ms",
        "INSERT INTO token_market_evidence",
        "INSERT INTO market_journal_postings",
        "token_market_verified_orders",
        "SET checked_ms",
    ]);
    assert!(billed(&c, &id).1 > 0);
    assert!(
        c.query_row(
            "SELECT valid FROM token_market_reviews WHERE order_id=?1",
            params![id],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}

pub(super) fn settle_astra(state: &crate::ServerState, c: &Connection, id: &str) {
    let (attempt, share, provider): (String, String, String) = c
        .query_row(
            "SELECT a.id,a.share_id,a.binding->>'provider' FROM token_market_attempts a
         JOIN token_market_orders o ON a.id=o.attempt_id WHERE o.id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let mut log = crate::store::tests::test_share_request_log_entry(&attempt, &share, now() / 1000);
    log.provider_id = provider;
    log.user_email = Some(state.store.market_email.as_ref().clone());
    log.model = "astra".into();
    log.request_model = log.model.clone();
    log.actual_model = log.model.clone();
    log.market_observed = Some(7);
    log.usage_revision = 1;
    evidence::record_receipt(c, "i", &log).unwrap();
    assert_eq!(
        worker::settle_and_verify(c, now() + 900_000).unwrap(),
        (1, 1)
    );
}
