use super::*;
use crate::agent_detect::policy::DetectionMode;
use crate::proxy::tool_refusal::tests::codex;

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
        let mut policy = runtime.policy();
        policy.version += 1;
        policy.mode = mode;
        runtime.install(policy);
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
    assert!(
        bytes(r)
            .await
            .ends_with(b"/share-market/?view=mine&daily=sub")
    );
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
async fn the_direct_market_continuation_finishes_before_codex_gets_text() {
    let f = account::fixture().await;
    let r = call(&f, ID, codex(), true, false).await;
    assert_eq!(r.status(), 400);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::ACCOUNT);
    assert_eq!(
        r.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert!(!r.headers().contains_key(header::RETRY_AFTER));
    let text = String::from_utf8(bytes(r).await.to_vec()).unwrap();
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
