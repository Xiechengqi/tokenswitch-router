use super::*;
use crate::agent_detect::policy::DetectionMode;
use crate::proxy::tool_refusal::tests::{codex, fixture};

const PATH: &str = "/v1/responses";
const ID: &str = "queue-0";

fn call(
    f: &QueueFixture,
    host: &str,
    mut h: HeaderMap,
    auth: bool,
    stream: bool,
) -> futures_util::future::BoxFuture<'static, Response> {
    h.insert(
        header::HOST,
        format!("{host}.{}", f.config.tunnel_domain)
            .parse()
            .unwrap(),
    );
    if auth {
        h.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", f.token).parse().unwrap(),
        );
    }
    let mut req = Request::builder()
        .method("POST")
        .uri(PATH)
        .body(Body::from(format!(
            r#"{{"model":"fixture-model","input":"fixture","stream":{stream}}}"#
        )))
        .unwrap();
    *req.headers_mut() = h;
    dispatch(f, host, req)
}

fn dispatch(
    f: &QueueFixture,
    host: &str,
    req: Request,
) -> futures_util::future::BoxFuture<'static, Response> {
    let peer = ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345)));
    if host == "api" {
        user_model_proxy_handler(State(f.state.clone()), peer, req)
    } else {
        proxy_handler(State(f.state.clone()), peer, req)
    }
}

async fn bytes(r: Response) -> Bytes {
    axum::body::to_bytes(r.into_body(), 16384).await.unwrap()
}

fn detection(f: &QueueFixture, mode: DetectionMode) {
    let runtime = &f.state.store.agent_detect;
    let mut policy = runtime.policy();
    policy.version += 1;
    policy.mode = mode;
    runtime.install(policy);
}

#[tokio::test]
async fn claude_sees_the_reason_on_both_entries_but_gateway_records_404() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let store = &f.state.store;
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE installations SET client_activated_at=created_at;
         UPDATE shares SET enabled_claude=1 WHERE share_id='queue-0';
         INSERT INTO share_bindings (share_id, app_type, provider_id)
         VALUES ('queue-0', 'claude', 'fixture-provider');",
        )
        .unwrap();
    let missing = "user_model_route_not_configured";
    let url = format!("{}/gateway/?protocol=claude", f.config.web_origin());
    for (mode, file, index, status) in [
        (DetectionMode::Off, "claude-code/2.1.329.json", 0, 404),
        (DetectionMode::Route, "negative/2026-11-30.json", 0, 404),
        (DetectionMode::Route, "negative/2026-11-30.json", 3, 404),
        (DetectionMode::Observe, "claude-code/2.1.329.json", 0, 403),
        (DetectionMode::Route, "claude-code/2.1.329.json", 0, 403),
    ] {
        detection(&f, mode);
        for (host, code) in [("api", missing), ("unknown", "share_address_unknown")] {
            let mut req = Request::post("/v1/messages?beta=true")
                .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
                .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"model":"fixture-model","messages":[]}"#))
                .unwrap();
            req.headers_mut().extend(fixture(file, index));
            let r = dispatch(&f, host, req).await;
            assert_eq!(r.status(), status, "{host} {mode:?} {file}#{index}");
            assert_eq!(r.headers()["x-tokenswitch-error-code"], code);
            assert_eq!(r.headers()["x-should-retry"], "false");
            let doc: Value = serde_json::from_slice(&bytes(r).await).unwrap();
            assert_eq!(doc["code"], code);
            assert_eq!(doc["error"]["type"], "not_found_error");
            if host == "api" {
                assert_eq!(doc["details"]["url"], url);
                assert!(doc["error"]["message"].as_str().unwrap().contains(&url));
            }
        }
    }
    let traffic = store
        .get_user_model_routing_traffic("owner@example.com", None, None)
        .await
        .unwrap();
    assert_eq!(traffic.events.len(), 5);
    for event in traffic.events {
        assert_eq!(event.status_code, Some(404));
        assert_eq!(event.error_code, Some(missing));
        assert!(event.attempts.is_empty());
    }
}

#[tokio::test]
async fn auth_failures_use_native_headers_without_counting_or_routing_them() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let runtime = &f.state.store.agent_detect;
    let before = runtime.counters().total;
    for mode in [
        DetectionMode::Route,
        DetectionMode::Observe,
        DetectionMode::Off,
    ] {
        detection(&f, mode);
        for host in ["api", ID] {
            let r = call(&f, host, codex(), false, false).await;
            assert_eq!(r.headers()["x-tokenswitch-error-code"], "api_key_missing");
            assert_eq!(r.headers()["x-should-retry"], "false");
            if mode == DetectionMode::Off {
                assert_eq!(r.status(), 401);
                assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
                let original = KeyError::Missing.response(
                    &f.config,
                    if host == "api" {
                        KeySite::Gateway
                    } else {
                        KeySite::Share
                    },
                    PATH,
                );
                assert_eq!(bytes(r).await, bytes(original).await);
            } else {
                assert_eq!(r.status(), 400);
                assert_eq!(
                    r.headers()[header::CONTENT_TYPE],
                    "text/plain; charset=utf-8"
                );
                let body = bytes(r).await;
                assert!(body.starts_with(b"No API key was sent."));
                assert!(body.ends_with(b"/account/security/"));
            }
        }
    }
    assert_eq!(before, runtime.counters().total);
    assert_eq!(f.counts(), [0; 6]);
}

// Exercise Axum's full HTTP handshake, without opening a client socket. The
// returned OnUpgrade has no stream, so the session ends after the 101.
async fn responses_get(
    f: &QueueFixture,
    host: &str,
    key: &str,
    headers: HeaderMap,
    websocket: bool,
) -> (u16, HeaderMap, Bytes) {
    let mut req = Request::builder().uri(PATH);
    *req.headers_mut().unwrap() = headers;
    req = req
        .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, format!("Bearer {key}"));
    if websocket {
        req = req
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==");
    }
    let mut req = req.body(Body::empty()).unwrap();
    if websocket {
        let upgrade = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(upgrade);
    }
    let mut r = dispatch(f, host, req).await;
    // Only the per-request ingress UUID differs between otherwise identical calls.
    assert!(
        r.headers_mut()
            .remove("x-tokenswitch-ingress-request-id")
            .is_some()
    );
    (r.status().as_u16(), r.headers().clone(), bytes(r).await)
}

#[tokio::test]
async fn only_codex_handshake_auth_refusals_return_the_original_message_as_text() {
    let f = QueueFixture::new([true, false, true, true, true, true], [StatusCode::OK; 6]).await;
    let capped = subscription_key(&f, true).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "INSERT INTO share_key_days SELECT id,unixepoch()/86400,1,daily_limit_picos
           FROM user_api_tokens WHERE name='Codex';
         UPDATE shares SET owner_email='seller@example.org' WHERE share_id='queue-2';",
        )
        .unwrap();

    for (host, key, status, code) in [
        (ID, "bad-key", 401, "api_key_invalid"),
        ("api", "bad-key", 401, "api_key_invalid"),
        ("queue-2", f.token.as_str(), 403, "share_not_purchased"),
        (ID, &capped, 429, "api_key_daily_limit"),
        ("api", &capped, 429, "api_key_daily_limit"),
        ("queue-1", &f.token, 503, overflow::OFFLINE),
        (ID, &f.token, 101, ""),
        ("api", &f.token, 101, ""),
    ] {
        let handshake = |headers| responses_get(&f, host, key, headers, true);
        let original = handshake(HeaderMap::new()).await;
        assert_eq!(original.0, status, "{host} {code}");
        if status == 101 {
            assert_eq!(
                original.1[header::SEC_WEBSOCKET_ACCEPT],
                "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
            );
            assert!(original.2.is_empty());
        } else {
            assert_eq!(original.1["x-tokenswitch-error-code"], code);
            assert_eq!(original.1[header::CONTENT_TYPE], "application/json");
        }
        if status == 503 {
            assert_eq!(original.1[header::RETRY_AFTER], "5");
        }
        for other in [
            fixture("negative/2026-11-30.json", 1),
            fixture("negative/2026-11-30.json", 3),
            fixture("opencode/1.19.6.json", 1),
            fixture("claude-code/2.1.329.json", 0),
        ] {
            assert_eq!(handshake(other).await, original);
        }
        detection(&f, DetectionMode::Off);
        assert_eq!(handshake(codex()).await, original);
        detection(&f, DetectionMode::Route);
        let actual = handshake(codex()).await;
        if matches!(status, 101 | 429 | 503) {
            assert_eq!(actual, original);
            continue;
        }
        assert_eq!(responses_get(&f, host, key, codex(), false).await, original);
        let body: Value = serde_json::from_slice(&original.2).unwrap();
        assert_eq!(body["code"], code);
        let mut expected = original.1;
        expected.insert(
            header::CONTENT_TYPE,
            "text/plain; charset=utf-8".parse().unwrap(),
        );
        expected.remove(header::CONTENT_LENGTH);
        expected.remove(header::RETRY_AFTER);
        assert_eq!(actual.0, 400);
        assert_eq!(actual.1, expected);
        assert_eq!(actual.2, body["message"].as_str().unwrap());
    }
    assert_eq!(f.counts(), [0; 6]);
}

#[tokio::test]
async fn codex_at_the_socket_connection_limit_still_gets_an_empty_429() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state.config.proxy_stream.responses_ws_max_connections = 1;
    let _slot = f
        .state
        .proxy
        .responses_ws_limiter
        .try_acquire("global", 1)
        .await
        .unwrap();
    let original = responses_get(&f, ID, &f.token, HeaderMap::new(), true).await;
    assert_eq!(original, (429, HeaderMap::new(), Bytes::new()));
    assert_eq!(
        responses_get(&f, ID, &f.token, codex(), true).await,
        original
    );
}

#[tokio::test]
async fn a_refused_first_share_still_yields_to_the_second_in_the_same_rule() {
    let f = quota::fixture(StatusCode::OK, true).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let r = call(&f, "api", codex(), true, false).await;
    assert_eq!(r.status(), 200);
    assert!(!r.headers().contains_key("x-tokenswitch-billing"));
    bytes(r).await;
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        (attempts[0].status_code, attempts[0].reason),
        (Some(403), Some("quota"))
    );
    assert_eq!(attempts[1].status_code, Some(200));
    assert_eq!(account::orders(&f).await, 0);
}

#[tokio::test]
async fn only_codex_sees_400_history_traffic_metrics_and_breakers_keep_quota_403() {
    let mut f = quota::fixture(StatusCode::OK, false).await;
    f.state.config.metrics.enabled = true;
    f.state.metrics = MetricsRegistry::new(f.state.config.metrics.clone());
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let r = call(&f, "api", codex(), true, false).await;
    assert_eq!(r.status(), 400);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::CODE);
    let body = bytes(r).await;
    let (quota, suggestion) = std::str::from_utf8(&body)
        .unwrap()
        .rsplit_once('\n')
        .unwrap();
    assert!(quota.ends_with("/share-market/?view=mine&daily=sub"));
    assert!(suggestion.contains("/gateway/?protocol=codex&add=queue-"));
    let store = &f.state.store;
    let traffic = store
        .get_user_model_routing_traffic("owner@example.com", None, None)
        .await
        .unwrap();
    let event = &traffic.events[0];
    assert_eq!(event.status_code, Some(403));
    assert_eq!(event.attempts[0].status_code, Some(403));
    assert_eq!(event.attempts[0].reason, Some("quota"));
    let profile = f.quota_profile().await;
    assert_eq!(profile.route_recent_results[0].status_code, 403);
    assert!(profile.route_cooldowns.is_empty());
    assert!(!store.route_breakers.is_open(&profile.routes[0].id, ID));
    assert!(!store.route_breakers.is_open(&f.target_scope().await, ID));
    assert!(f.my_quota().await.unwrap().exhausted);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let rows = store.list_share_request_error_snapshots(ID).await.unwrap();
            if let Some(row) = rows.first()
                && f.state.metrics.llm_inflight() == 0
            {
                assert_eq!(row.status_code, 403);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        f.state.recent_traffic.snapshot().await.events[0].status_code,
        Some(403)
    );
    f.state
        .metrics
        .project_once(store, &mut None)
        .await
        .unwrap();
    let c = rusqlite::Connection::open(f.state.metrics.store().path()).unwrap();
    let status: u16 = c
        .query_row(
            "SELECT http_status FROM llm_request_metrics WHERE share_id='queue-0'
         ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, 403);
}

#[tokio::test]
async fn the_direct_market_continuation_finishes_before_the_responses_limit() {
    let f = account::fixture().await;
    let r = call(&f, ID, codex(), true, false).await;
    assert_eq!(r.status(), 429);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::ACCOUNT);
    limit_replies::promo(&r);
    let body = limit_replies::payload(r).await;
    assert_eq!(body["error"]["type"], "usage_limit_reached");
    assert_eq!(
        body["error"]["resets_at"],
        body["details"]["resetsAt"].as_i64().unwrap() / 1000
    );
    let text = body["error"]["message"].as_str().unwrap();
    assert!(
        text.contains("按量续用没有接上") && text.contains("UTC 恢复"),
        "{text}"
    );
    assert_eq!(account::orders(&f).await, 0);
}

#[tokio::test]
async fn early_json_and_sse_keepalives_preserve_the_late_protocol_refusal() {
    for stream in [false, true] {
        let f = quota::fixture(StatusCode::OK, false).await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        let hold = f.primary_headers_gate.write().await;
        let request = call(&f, "api", codex(), true, stream);
        let error = if stream {
            let call = f.at_target(0, request).await;
            long_answers::advance(91).await;
            let response = call.await;
            assert_eq!(response.status(), 200);
            let mut data = response.into_body().into_data_stream();
            assert_eq!(data.next().await.unwrap().unwrap(), ": keepalive\n\n");
            drop(hold);
            stream_answers::failure(&stream_answers::after_comments(data).await, PATH)
        } else {
            let r = long_answers::commit(&f, 0, request).await;
            drop(hold);
            serde_json::from_slice::<Value>(&bytes(r).await).unwrap()["error"].clone()
        };
        assert_eq!(error["code"], overflow::CODE);
        assert!(error["message"].as_str().unwrap().contains("view=mine"));
        assert_eq!(f.quota_attempts().await[0].status_code, Some(403));
    }
}
