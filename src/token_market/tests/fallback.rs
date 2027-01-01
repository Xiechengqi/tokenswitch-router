use super::*;
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};

#[test]
fn key_fallback_is_scoped_audited_and_survives_rotation_and_old_editors() {
    let c = trials::fresh();
    let vault = KeyVault::for_test();
    let create = |scope: Value, model: &str| {
        let r = json!({"label":"test","limitPeriod":"total","scope":scope,"fallbackModel":model});
        keys::create_tx(&c, &vault, "b", serde_json::from_value(r).unwrap(), T)
    };
    assert!(create(Value::Null, "typo").is_err());
    assert!(create(json!({"codex":null}), MODEL).is_err());
    let (id, _) = create(json!({"codex_oauth":[MODEL]}), MODEL).unwrap();
    let edit = |revision, rules: Value| {
        keys::update_tx(
            &c,
            "b",
            &id,
            keys::Edit {
                rules: serde_json::from_value(rules).unwrap(),
                paused: false,
                revision,
            },
            T,
        )
    };
    let saved = || {
        keys::usable_tx(&c, &id, T)
            .unwrap()
            .fallback()
            .map(str::to_owned)
    };
    let legacy = json!({"label":"edited","limitPeriod":"day"});
    assert!(
        edit(
            1,
            json!({"label":"edited","limitPeriod":"day","scope":{"codex":null}})
        )
        .is_err()
    );
    edit(1, legacy.clone()).unwrap();
    assert_eq!(saved().as_deref(), Some(MODEL));
    assert_eq!(c.query_row("SELECT count(*) FROM token_market_audit WHERE subject=?1 AND details_json->>'fallbackModel'=?2",
        params![id,MODEL],|r|r.get::<_,i64>(0)).unwrap(),2);
    keys::rotate_tx(&c, &vault, "b", &id, T).unwrap();
    assert_eq!(saved().as_deref(), Some(MODEL));
    c.execute(
        "UPDATE token_market_products SET enabled=0 WHERE model=?1",
        params![MODEL],
    )
    .unwrap();
    assert!(create(Value::Null, MODEL).is_err());
    edit(3, legacy).unwrap();
    assert_eq!(saved().as_deref(), Some(MODEL));
    edit(
        4,
        json!({"label":"clear","limitPeriod":"day","fallbackModel":null}),
    )
    .unwrap();
    assert_eq!(saved(), None);
    c.execute("UPDATE token_market_products SET enabled=1", [])
        .unwrap();
    audit(
        &c,
        "b",
        "share_daily_overflow",
        &id,
        json!({"subscriptionId":"sub"}),
        T,
    )
    .unwrap();
    assert!(
        edit(
            5,
            json!({"label":"overflow","limitPeriod":"day","fallbackModel":MODEL})
        )
        .is_err()
    );
}

fn request(
    key: &str,
    api: Api,
    model: &str,
    stream: bool,
    nonce: &str,
    session: Option<&str>,
) -> Request {
    let doc = match api {
        Api::Responses => json!({"model":model,"input":"hello","stream":stream}),
        Api::Messages | Api::Chat => {
            json!({"model":model,"messages":[{"role":"user","content":"hello"}],"max_tokens":64,"stream":stream})
        }
        Api::Gemini => json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]}),
    };
    let mut req = Request::builder()
        .method("POST")
        .uri(api.path(model, stream))
        .header("x-api-key", key)
        .header("idempotency-key", nonce);
    if let Some(id) = session {
        req = req.header("session_id", id);
    }
    req.body(Body::from(doc.to_string())).unwrap()
}

async fn setup(api: Api, buyer: &str) -> (crate::ServerState, String) {
    let (state, key) = trials::listed_api(buyer, api).await;
    let c = state.store.conn.lock().await;
    wallet::credit_verified_topup_tx(&c, buyer, "paid", 5000, "proof", &time(now()).unwrap())
        .unwrap();
    c.execute_batch("UPDATE installations SET control_secret_b64='test-control-secret-at-least-thirty-two-bytes';
        UPDATE token_market_keys SET fallback_model='astra';
        UPDATE token_market_products SET sources_json=(SELECT json_object(key,200000) FROM token_market_products,
        json_each(sources_json) WHERE model='astra') WHERE model<>'astra';").unwrap();
    drop(c);
    (state, key)
}

// Check the wire request at the same loopback boundary as the paid-order plan test.
async fn client(
    state: &crate::ServerState,
    reply: axum::Router,
) -> tokio_util::task::AbortOnDropHandle<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, reply).await.unwrap() });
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
    tokio_util::task::AbortOnDropHandle::new(server)
}

fn answer(api: Api, model: &str, stream: bool) -> Response {
    let chat = json!({"prompt_tokens":1,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens":2});
    let messages = json!({"input_tokens":1,"output_tokens":2});
    let doc = match api {
        Api::Responses => {
            json!({"model":model,"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}],
            "usage":{"input_tokens":1,"input_tokens_details":{"cached_tokens":0},"output_tokens":2}})
        }
        Api::Chat => {
            json!({"model":model,"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":chat})
        }
        Api::Messages => {
            json!({"model":model,"type":"message","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":messages})
        }
        Api::Gemini => {
            json!({"modelVersion":model,"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":1,"candidatesTokenCount":2,"totalTokenCount":3}})
        }
    };
    if !stream {
        return axum::Json(doc).into_response();
    }
    let frames = match api {
        Api::Responses => vec![json!({"type":"response.completed","response":doc})],
        Api::Chat => vec![
            json!({"model":model,"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":chat}),
        ],
        Api::Messages => vec![
            json!({"type":"message_start","message":{"model":model,"usage":messages}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"ok"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
            json!({"type":"message_stop"}),
        ],
        Api::Gemini => vec![doc],
    };
    let mut body: String = frames.iter().map(|v| format!("data: {v}\n\n")).collect();
    if api == Api::Chat {
        body.push_str("data: [DONE]\n\n");
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

#[tokio::test]
async fn fallback_keeps_the_wire_protocol_and_replays_the_actual_order() {
    for api in Api::ALL {
        for stream in [false, true] {
            let (state, key) = setup(api, "fallback-wire").await;
            let app =
                axum::Router::new().fallback(move |uri: axum::http::Uri, body: Bytes| async move {
                    let doc: Value = serde_json::from_slice(&body).unwrap();
                    if api == Api::Gemini {
                        assert!(uri.path().contains("/models/astra:"));
                        assert!(doc.get("model").is_none());
                    } else {
                        assert_eq!(doc["model"], "astra");
                    }
                    answer(api, "astra", stream)
                });
            let _server = client(&state, app).await;
            let call = || {
                inference::handle(
                    state.clone(),
                    request(&key, api, MODEL, stream, "same", Some("s")),
                )
            };
            let response = call().await;
            assert_eq!(response.status(), 200, "{api:?} {stream}");
            assert_eq!(response.headers()["x-tokenswitch-fallback-model"], "astra");
            let id = response.headers()["x-tokenswitch-order-id"]
                .to_str()
                .unwrap()
                .to_owned();
            let data = to_bytes(response.into_body(), 8192).await.unwrap();
            let text = std::str::from_utf8(&data).unwrap();
            assert!(text.contains("astra") && !text.contains(MODEL));
            let c = state.store.conn.lock().await;
            let order:(String,String,String,i64)=c.query_row("SELECT model,requested_model,api,terms_json->>'coefficientPpm' FROM token_market_orders WHERE id=?1",
                params![id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
            assert_eq!(
                order,
                ("astra".into(), MODEL.into(), api.id().into(), 100000)
            );
            if api == Api::Responses && !stream {
                hot_queries::settle_astra(&state, &c, &id);
                let actual = terms(&c)
                    .units(
                        &ValueTokens {
                            fresh_input: 1,
                            output: 2,
                            ..Default::default()
                        },
                        0,
                    )
                    .unwrap()
                    .0;
                assert!(actual > 0);
                assert_eq!(billed(&c, &id).1, actual);
            }
            c.execute("UPDATE token_market_keys SET fallback_model=NULL", [])
                .unwrap();
            drop(c);
            let replay = call().await;
            assert_eq!(replay.status(), 202);
            assert_eq!(replay.headers()["x-tokenswitch-order-id"], id);
            assert_eq!(replay.headers()["x-tokenswitch-fallback-model"], "astra");
            let c = state.store.conn.lock().await;
            assert_eq!(
                c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }
}

fn restore_primary(c: &Connection) {
    c.execute("UPDATE token_market_listings SET scope=json_set(scope,'$[0].model',?1) WHERE share_id='paid'",params![MODEL]).unwrap();
    c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].modelPolicy.upstreamModel',?1) WHERE share_id='paid'",params![MODEL]).unwrap();
    let health = crate::store::request_health::evidence_scope_key(c, "paid")
        .unwrap()
        .unwrap();
    c.execute(
        "UPDATE share_request_health_evidence SET scope_key=?1 WHERE share_id='paid'",
        params![health],
    )
    .unwrap();
}

#[tokio::test]
async fn session_prefers_recent_fallback_until_idle_or_sold_out() {
    let api = Api::Responses;
    let (state, key) = setup(api, "fallback-session").await;
    let app = axum::Router::new().fallback(move |axum::Json(doc): axum::Json<Value>| async move {
        answer(api, doc["model"].as_str().unwrap(), false)
    });
    let _server = client(&state, app).await;
    let send = |nonce: &str, session: Option<&str>| {
        inference::handle(
            state.clone(),
            request(&key, api, MODEL, false, nonce, session),
        )
    };
    let first = send("first", Some("s")).await;
    assert_eq!(first.status(), 200);
    assert_eq!(first.headers()["x-tokenswitch-fallback-model"], "astra");
    restore_primary(&*state.store.conn.lock().await);
    let again = send("first", Some("s")).await;
    assert_eq!(again.status(), 202);
    assert_eq!(
        again.headers()["x-tokenswitch-order-id"],
        first.headers()["x-tokenswitch-order-id"]
    );
    for (nonce, session, expect) in [
        ("warm", Some("s"), "astra"),
        ("alone", None, MODEL),
        ("cold", Some("s"), MODEL),
    ] {
        if nonce == "cold" {
            state.store.conn.lock().await.execute_batch("DROP TRIGGER token_market_preserve_terms;
                UPDATE token_market_orders SET started_ms=started_ms-600001 WHERE requested_model IS NOT NULL").unwrap();
        }
        let r = send(nonce, session).await;
        assert_eq!(r.status(), 200, "{nonce}");
        assert_eq!(
            r.headers().contains_key("x-tokenswitch-fallback-model"),
            expect == "astra"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&to_bytes(r.into_body(), 8192).await.unwrap()).unwrap()
                ["model"],
            expect
        );
    }
}

#[tokio::test]
async fn no_chain_no_charges_and_only_the_original_error_is_visible() {
    let api = Api::Responses;
    let (state, key) = setup(api, "fallback-errors").await;
    let send = |model: &str| {
        inference::handle(
            state.clone(),
            request(&key, api, model, false, "fail", None),
        )
    };
    for (sql, model, code) in [
        (
            "UPDATE token_market_products SET enabled=0 WHERE model='astra'",
            MODEL,
            "model_temporarily_unavailable",
        ),
        (
            "UPDATE token_market_products SET enabled=1; UPDATE token_market_keys SET max_coefficient_ppm=150000",
            MODEL,
            "token_market_price_limit",
        ),
        (
            "UPDATE token_market_keys SET max_coefficient_ppm=NULL",
            "typo",
            "model_not_found",
        ),
        (
            "UPDATE token_market_keys SET paused=1",
            MODEL,
            "token_market_key_paused",
        ),
        (
            "UPDATE token_market_keys SET paused=0, expires_ms=1",
            MODEL,
            "token_market_key_expired",
        ),
        (
            "UPDATE token_market_keys SET expires_ms=NULL,scope_json=json_object('codex',json_array('astra'))",
            MODEL,
            "token_market_model_not_allowed",
        ),
        (
            "UPDATE token_market_keys SET scope_json=NULL; UPDATE token_market_products SET enabled=0",
            MODEL,
            "model_not_found",
        ),
    ] {
        state.store.conn.lock().await.execute_batch(sql).unwrap();
        let response = send(model).await;
        assert!(
            !response
                .headers()
                .contains_key("x-tokenswitch-fallback-model")
        );
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body["code"], code, "{sql} {body}");
        if code == "model_temporarily_unavailable" {
            assert_eq!(
                body["message"],
                format!("No seller of {MODEL} is available right now.")
            );
        }
    }
    let c = state.store.conn.lock().await;
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn retired_model_switches_but_an_early_stop_prevents_both_admissions() {
    let api = Api::Responses;
    let (state, key) = setup(api, "fallback-stop").await;
    let app = axum::Router::new().fallback(move || async move { answer(api, "astra", false) });
    let _server = client(&state, app).await;
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE token_market_products SET enabled=0 WHERE model=?1",
            params![MODEL],
        )
        .unwrap();
    let intent = |action: &str, nonce: &str| {
        inference::handle(
            state.clone(),
            Request::builder()
                .uri(format!("/v1/intents/{action}"))
                .method("POST")
                .header("x-api-key", &key)
                .header("idempotency-key", nonce)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let send = |nonce: &str| {
        inference::handle(state.clone(), request(&key, api, MODEL, false, nonce, None))
    };
    assert_eq!(intent("cancel", "stop").await.status(), 200);
    assert_eq!(send("stop").await.status(), 409);
    let ok = send("new").await;
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.headers()["x-tokenswitch-fallback-model"], "astra");
    let lookup = to_bytes(intent("lookup", "new").await.into_body(), 8192)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&lookup).unwrap()["orderId"],
        ok.headers()["x-tokenswitch-order-id"].to_str().unwrap()
    );
    let c = state.store.conn.lock().await;
    assert_eq!(
        c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn pre_byte_seller_failure_can_switch_but_a_bad_request_cannot() {
    for (status, switched) in [
        (StatusCode::INTERNAL_SERVER_ERROR, true),
        (StatusCode::BAD_REQUEST, false),
    ] {
        let api = Api::Responses;
        let (state, key) = setup(api, "fallback-upstream").await;
        restore_primary(&*state.store.conn.lock().await);
        let app =
            axum::Router::new().fallback(move |axum::Json(doc): axum::Json<Value>| async move {
                if doc["model"] == MODEL {
                    status.into_response()
                } else {
                    answer(api, "astra", false)
                }
            });
        let _server = client(&state, app).await;
        let send = || {
            inference::handle(
                state.clone(),
                request(&key, api, MODEL, false, "retry", None),
            )
        };
        let r = send().await;
        assert_eq!(r.status().is_success(), switched);
        assert_eq!(
            r.headers().contains_key("x-tokenswitch-fallback-model"),
            switched
        );
        let replay = send().await;
        assert_eq!(replay.status(), 202);
        assert_eq!(
            r.headers()["x-tokenswitch-order-id"],
            replay.headers()["x-tokenswitch-order-id"]
        );
        let c = state.store.conn.lock().await;
        let (n,unpaid):(i64,bool)=c.query_row("SELECT count(*),max(model=?1 AND settlement_seq IS NOT NULL AND paid_units=0) FROM token_market_orders",params![MODEL],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(n, if switched { 2 } else { 1 });
        assert!(unpaid);
    }
}

#[tokio::test]
async fn original_key_limit_and_balance_errors_do_not_try_the_free_fallback() {
    for funded in [false, true] {
        let api = Api::Responses;
        let (state, key) = trials::queued_trial("fallback-limits").await;
        let c = state.store.conn.lock().await;
        restore_primary(&c);
        c.execute(
            "UPDATE token_market_products SET sources_json=json_object('codex',100000)",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE token_market_keys SET fallback_model='astra',limit_units=?1",
            params![funded.then_some(1)],
        )
        .unwrap();
        if funded {
            wallet::credit_verified_topup_tx(
                &c,
                "fallback-limits",
                "paid",
                5000,
                "proof",
                &time(now()).unwrap(),
            )
            .unwrap();
        }
        drop(c);
        let r = inference::handle(
            state.clone(),
            request(&key, api, MODEL, false, "no-buy", None),
        )
        .await;
        let body: Value =
            serde_json::from_slice(&to_bytes(r.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(
            body["code"],
            if funded {
                "token_market_key_limit"
            } else {
                "token_market_balance_low"
            }
        );
        let c = state.store.conn.lock().await;
        assert_eq!(
            c.query_row("SELECT count(*) FROM token_market_orders", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn cancelling_the_original_nonce_finds_the_active_fallback_or_stops_the_gap() {
    for second in [false, true] {
        let c = memory(1000);
        catalog(&c);
        let mut rule = rules(None, "total");
        rule.fallback_model = Some(Some(MODEL.to_owned()));
        let (key, _) = keys::create_tx(&c, &KeyVault::for_test(), "b", rule, T).unwrap();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("idempotency-key", "nonce".parse().unwrap());
        let idem = hash(json!([key, "nonce"]).to_string());
        // The fixture gives orders their own idem; real orders are created with it.
        c.execute_batch("DROP TRIGGER token_market_preserve_terms")
            .unwrap();
        let a = start_as(&c, &key, &terms(&c), &[offer("p", "s")], T).unwrap();
        c.execute(
            "UPDATE token_market_orders SET idem=?2 WHERE id=?1",
            params![a.order, idem],
        )
        .unwrap();
        settle_tx(&c, &a.order, Outcome::Failed("upstream_error"), T + 1).unwrap();
        if second {
            let b = start_as(&c, &key, &terms(&c), &[offer("another", "s2")], T + 2).unwrap();
            evidence::create(&c, &b.order).unwrap();
            c.execute(
                "UPDATE token_market_orders SET idem=?2,requested_model='original' WHERE id=?1",
                params![b.order, fallback_idem(&idem)],
            )
            .unwrap();
            let cancel = inference::intent_tx(&c, &headers, "b", &key, "cancel", T + 3).unwrap();
            assert_eq!(cancel["orderId"], b.order);
            assert_eq!(cancel["accepted"], true);
            assert_eq!(billed(&c, &b.order).1, 0);
        } else {
            let cancel = inference::intent_tx(&c, &headers, "b", &key, "cancel", T + 1).unwrap();
            assert_eq!(cancel["status"], "stopped");
            assert!(c.query_row("SELECT EXISTS(SELECT 1 FROM token_market_stopped_intents WHERE buyer='b' AND key_id=?1 AND idem=?2)",
                params![key,idem],|r|r.get::<_,bool>(0)).unwrap());
        }
    }
}
