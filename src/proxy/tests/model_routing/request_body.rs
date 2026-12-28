use super::*;

fn request(f: &QueueFixture, host: &str, body: Body) -> Request {
    Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("host", format!("{host}.{}", f.config.tunnel_domain))
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .header("session_id", "same-long-session")
        .body(body)
        .unwrap()
}

fn peer() -> ConnectInfo<SocketAddr> {
    ConnectInfo("127.0.0.1:12345".parse().unwrap())
}

/// The usage estimate reads the body in the background and lets go of it last.
async fn body_memory_released(f: &QueueFixture) {
    for _ in 0..200 {
        if f.state.proxy.request_body_metrics().memory_used_bytes == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("request body memory is still held");
}

#[tokio::test]
async fn ingress_long_session_timeout_then_same_history_retry_does_not_dispatch_twice() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state
        .config
        .proxy_stream
        .request_body_first_byte_timeout_secs = 0;
    let body = Body::from_stream(futures_util::stream::pending::<
        Result<Bytes, std::convert::Infallible>,
    >());
    let response =
        user_model_proxy_handler(State(f.state.clone()), peer(), request(&f, "api", body)).await;
    assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    assert_eq!(response.headers().get(header::CONNECTION).unwrap(), "close");
    assert_eq!(
        response
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "*"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let error: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(error["code"], "user_model_route_request_body_timeout");
    assert_eq!(error["error"]["code"], error["code"]);
    assert_eq!(error["details"]["phase"], "first_byte_timeout");
    assert_eq!(error["details"]["upstreamSent"], false);
    assert_eq!(f.counts(), vec![0; 6]);
    assert!(f.state.proxy.inflight_by_share().await.is_empty());
    assert_eq!(f.state.proxy.request_body_metrics().memory_used_bytes, 0);
    for index in 0..6 {
        assert!(
            !f.state
                .store
                .route_breakers
                .is_open(&f.route_id, &format!("queue-{index}"))
        );
    }
    f.state
        .config
        .proxy_stream
        .request_body_first_byte_timeout_secs = 30;
    let body =
        serde_json::json!({"model":"fixture-model","input":"history".repeat(100_000)}).to_string();
    let response = user_model_proxy_handler(
        State(f.state.clone()),
        peer(),
        request(&f, "api", Body::from(body)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let _ = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
    body_memory_released(&f).await;
    assert_eq!(f.state.proxy.request_body_metrics().completed_total, 1);
}

#[tokio::test]
async fn ingress_unified_and_direct_uploads_share_the_same_timeout_policy() {
    for host in ["api", "queue-0"] {
        let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
        f.state
            .config
            .proxy_stream
            .request_body_first_byte_timeout_secs = 1;
        tokio::time::pause();
        let start = tokio::time::Instant::now();
        let body = Body::from_stream(async_stream::stream! {
            yield Ok::<_, std::convert::Infallible>(Bytes::from_static(b"{\"model\":\"fixture-model\",\"input\":\""));
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_secs(20)).await;
                yield Ok::<_, std::convert::Infallible>(Bytes::from_static(b"history "));
            }
            yield Ok::<_, std::convert::Infallible>(Bytes::from_static(b"\"}"));
        });
        // Freeze only the upload; resume before libSQL/socket operations.
        let mut req = request(&f, host, body);
        let context = BodyContext::attach(&mut req, peer().0);
        let (parts, body) = req.into_parts();
        let wire = read_proxy_request_body(
            &f.state,
            &context,
            &parts.headers,
            body,
            "/v1/responses",
            "integration",
        )
        .await
        .unwrap();
        assert!(start.elapsed() >= Duration::from_secs(60));
        assert!(start.elapsed() < Duration::from_secs(61));
        tokio::time::resume();
        let req = Request::from_parts(parts, Body::from(wire));
        let response = if host == "api" {
            user_model_proxy_handler(State(f.state.clone()), peer(), req).await
        } else {
            proxy_handler(State(f.state.clone()), peer(), req).await
        };
        assert_eq!(response.status(), StatusCode::OK);
        let _ = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
        assert_eq!(f.state.proxy.request_body_metrics().completed_total, 1);
        drop(context);
        body_memory_released(&f).await;
    }
}

#[tokio::test]
async fn ingress_unified_compressed_body_routes_then_preserves_wire_for_backend() {
    use std::io::Write;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let (backend, mut rx) = capture_tunnel(&f).await;
    let json = br#"{"model":"fixture-model","input":[{"role":"assistant","content":"full history preserved"}]}"#;
    let mut compressor = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    compressor.write_all(json).unwrap();
    let wire = compressor.finish().unwrap();
    let mut req = request(&f, "api", Body::from(wire.clone()));
    req.headers_mut()
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    req.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&wire.len().to_string()).unwrap(),
    );
    let response = user_model_proxy_handler(State(f.state.clone()), peer(), req).await;
    assert_eq!(response.status(), StatusCode::OK);
    let _ = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let (headers, received) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(headers.get(header::CONTENT_ENCODING).unwrap(), "gzip");
    assert_eq!(
        headers
            .get(header::CONTENT_LENGTH)
            .unwrap()
            .to_str()
            .unwrap(),
        wire.len().to_string()
    );
    assert_eq!(received.as_ref(), wire);
    assert_eq!(f.state.proxy.request_body_metrics().completed_total, 1);
    assert_eq!(f.state.proxy.request_body_metrics().memory_used_bytes, 0);
    backend.abort();
}

#[tokio::test]
async fn ingress_direct_compressed_model_block_cannot_be_bypassed() {
    use std::io::Write;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state
        .store
        .replace_share_requested_model_blocks(
            "queue-0",
            "owner@example.com",
            0,
            std::collections::BTreeMap::from([("codex".into(), vec!["fixture-model".into()])]),
        )
        .await
        .unwrap();
    let mut compressor = flate2::write::GzEncoder::new(Vec::new(), Default::default());
    compressor
        .write_all(br#"{"model":"fixture-model","input":"preserved"}"#)
        .unwrap();
    let mut req = request(&f, "queue-0", Body::from(compressor.finish().unwrap()));
    req.headers_mut()
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    let response = proxy_handler(State(f.state.clone()), peer(), req).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(f.counts(), vec![0; 6]);
    assert_eq!(f.state.proxy.request_body_metrics().completed_total, 1);
    assert_eq!(f.state.proxy.request_body_metrics().memory_used_bytes, 0);
}

#[tokio::test]
async fn ingress_local_capacity_errors_never_open_breakers_or_try_other_accounts() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state.config.proxy_stream.request_memory_budget_mb = 0; // test-only full budget
    f.state
        .store
        .replace_share_requested_model_blocks(
            "queue-0",
            "owner@example.com",
            0,
            std::collections::BTreeMap::from([("codex".into(), vec!["another-model".into()])]),
        )
        .await
        .unwrap();
    let principal = f
        .state
        .store
        .resolve_user_api_token(&f.token, "share:invoke")
        .await
        .unwrap()
        .unwrap();
    let resolution = f
        .state
        .store
        .resolve_user_model_route(
            &principal.user_id,
            "owner@example.com",
            "codex",
            "fixture-model",
        )
        .await
        .unwrap()
        .unwrap();
    for _ in 0..4 {
        let req = request(&f, "api", Body::empty());
        let execution = execute_resolved_model_route(
            &f.state,
            peer().0,
            req.into_parts().0,
            Bytes::from_static(br#"{"model":"fixture-model"}"#),
            &resolution,
            "codex",
            "fixture-model",
        )
        .await;
        assert_eq!(execution.response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(execution.attempts.len(), 1);
        assert_eq!(execution.attempts[0].outcome, "ingress_rejected");
        assert!(execution.target_share_id.is_none());
    }
    assert_eq!(f.counts(), vec![0; 6]);
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
    assert!(f.state.proxy.inflight_by_share().await.is_empty());
    assert_eq!(f.state.proxy.request_body_metrics().memory_used_bytes, 0);
}

#[tokio::test]
async fn ingress_gateway_uses_forwarded_media_limit_before_signature_authentication() {
    let mut config = proxy_test_config("gateway-upload-limits");
    config.proxy_stream.request_body_limit_mb = 1;
    config.proxy_stream.image_request_body_limit_mb = 2;
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    for (endpoint, expected) in [
        ("images/generations", StatusCode::UNAUTHORIZED),
        ("responses", StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/_gateway/proxy/test-share/v1/{endpoint}"))
            .header("host", "gateway.router.test")
            .header("content-length", (1024 * 1024 + 1).to_string())
            .body(Body::from(vec![b' '; 1024 * 1024 + 1]))
            .unwrap();
        let response = gateway_proxy_handler(State(state.clone()), peer(), req).await;
        assert_eq!(response.status(), expected);
        assert_eq!(state.proxy.request_body_metrics().memory_used_bytes, 0);
    }
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn ingress_image_and_model_block_prechecks_read_the_body_only_once() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state
        .store
        .replace_share_requested_model_blocks(
            "queue-0",
            "owner@example.com",
            0,
            std::collections::BTreeMap::from([("codex".into(), vec!["another-model".into()])]),
        )
        .await
        .unwrap();
    let mut req = request(
        &f,
        "queue-0",
        Body::from(br#"{"model":"fixture-model","stream":true,"prompt":"preserve"}"#.as_slice()),
    );
    *req.uri_mut() = "/v1/images/generations".parse().unwrap();
    let response = proxy_handler(State(f.state.clone()), peer(), req).await;
    // Fixture deliberately has no image-generation provider. All body checks
    // and the bounded rewrite ran, but no provider/Share request was admitted.
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(f.state.proxy.request_body_metrics().completed_total, 1);
    assert_eq!(f.state.proxy.request_body_metrics().memory_used_bytes, 0);
    assert_eq!(f.counts(), vec![0; 6]);
    assert!(f.state.proxy.inflight_by_share().await.is_empty());
}

#[test]
fn half_open_large_upload_respects_the_remaining_header_budget() {
    let full = Duration::from_secs(120);
    let remaining = Duration::from_secs(11);
    assert_eq!(probe_header_timeout(full, 32767), Duration::from_secs(30));
    assert_eq!(probe_header_timeout(full, 32768), full);
    assert_eq!(probe_header_timeout(remaining, 512 * 1024), remaining);
    assert_eq!(probe_header_timeout(remaining, 20), remaining);
}

#[tokio::test]
async fn tunnel_failures_fail_over_without_account_or_model_cooldown() {
    for (status, reason) in [
        (StatusCode::REQUEST_TIMEOUT, "request_body_idle_timeout"),
        (StatusCode::BAD_REQUEST, "request_body_read_error"),
        (StatusCode::SERVICE_UNAVAILABLE, "disconnect"),
    ] {
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = status;
        let mut headers = HeaderMap::new();
        headers.insert(
            crate::ingress_context::INTERNAL_INGRESS_ERROR_HEADER,
            HeaderValue::from_static(reason),
        );
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        if reason == "disconnect" {
            f.servers[0].abort();
            while !f.servers[0].is_finished() {
                tokio::task::yield_now().await;
            }
        }
        for _ in 0..4 {
            assert_eq!(f.request().await.status(), StatusCode::OK);
        }
        assert_eq!(f.counts()[1], 4);
        assert_eq!(
            f.state
                .proxy
                .request_body_metrics()
                .tunnel_transport_errors_total,
            4
        );
        assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
        assert!(
            !f.state
                .store
                .route_breakers
                .is_open(&f.target_scope().await, "queue-0")
        );
    }
    // A bare upstream timeout still contributes to the normal model breaker.
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::REQUEST_TIMEOUT;
    let f = QueueFixture::new([true; 6], statuses).await;
    for _ in 0..4 {
        assert_eq!(f.request().await.status(), StatusCode::OK);
    }
    assert_eq!(f.counts()[0], 3);
    assert!(f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
}

#[tokio::test]
async fn reconnecting_share_only_counts_as_offline_after_grace() {
    let f = QueueFixture::new([false, true, true, true, true, true], [StatusCode::OK; 6]).await;
    let scope = f.target_scope().await;
    f.state.proxy.declare_known_route("queue-0".into()).await;
    for _ in 0..4 {
        assert_eq!(f.request().await.status(), StatusCode::OK);
    }
    assert!(!f.state.store.route_breakers.is_open(&scope, "queue-0"));
    f.state
        .proxy
        .routes
        .write()
        .await
        .get_mut("queue-0")
        .unwrap()
        .reconnecting_since -= TUNNEL_RECOVERY_GRACE;
    for _ in 0..4 {
        assert_eq!(f.request().await.status(), StatusCode::OK);
    }
    assert!(f.state.store.route_breakers.is_open(&scope, "queue-0"));
}

async fn capture_tunnel(
    f: &QueueFixture,
) -> (
    tokio::task::JoinHandle<()>,
    tokio::sync::mpsc::Receiver<(HeaderMap, Bytes)>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback(any(move |req: Request| {
        let tx = tx.clone();
        async move {
            let (parts, body) = req.into_parts();
            let body = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
            tx.send((parts.headers, body)).await.unwrap();
            (StatusCode::OK, [(TUNNEL_BODY_HEADER, "zstd-v1")])
        }
    }));
    let backend = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let original = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
    f.state
        .proxy
        .set_route_with_kind(
            "queue-0".into(),
            address.to_string(),
            RouteKind::Share,
            original.installation_id.clone(),
            None,
            Some("queue-0".into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    (backend, rx)
}

#[tokio::test]
async fn claude_tunnel_zstd_is_bound_to_verified_probe_and_original_body() {
    use crate::ingress_context::{self, INGRESS_CONTEXT_HEADER, INGRESS_SIGNATURE_HEADER};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    {
        let conn = f.state.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET enabled_claude=1 WHERE share_id='queue-0'",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO share_bindings (share_id, app_type, provider_id) VALUES ('queue-0','claude','fixture-provider')", []).unwrap();
    }
    let (backend, mut rx) = capture_tunnel(&f).await;
    let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
    let id = route.installation_id().unwrap();
    let secret = f
        .state
        .store
        .ingress_control_secret(id, route.share_id())
        .await
        .unwrap()
        .unwrap();
    let raw = serde_json::to_vec(&serde_json::json!({
        "model":"claude-opus-5-6", "stream":true, "max_tokens":1,
        "messages":[{"role":"user","content":"history ".repeat(24_000)}]
    }))
    .unwrap();
    for step in 0..4 {
        if step == 2 {
            // Use the production control GET path, including its nonce.
            let health = "/_share-router/health";
            let signed = crate::ctl_client::authorize_control_request(
                reqwest::Client::new().get("http://127.0.0.1/"),
                "GET",
                health,
                id,
                &secret,
                &[],
            )
            .build()
            .unwrap();
            let mut probe = Request::builder()
                .uri(health)
                .header("host", format!("queue-0.{}", f.config.tunnel_domain))
                .header("x-share-router-probe", "1")
                .body(Body::empty())
                .unwrap();
            probe.headers_mut().extend(signed.headers().clone());
            let response = proxy_handler(State(f.state.clone()), peer(), probe).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert!(!response.headers().contains_key(TUNNEL_BODY_HEADER));
            rx.recv().await.unwrap();
        }
        if step == 3 {
            // A legacy Client doesn't advertise a codec.
            route.observe_tunnel_encoding(&HeaderMap::new());
        }
        let mut req = request(&f, "queue-0", Body::from(raw.clone()));
        *req.uri_mut() = "/v1/messages?beta=true".parse().unwrap();
        req.headers_mut()
            .insert(header::CONTENT_LENGTH, raw.len().into());
        req.headers_mut()
            .insert(TUNNEL_BODY_HEADER, HeaderValue::from_static("zstd-v1"));
        let response = proxy_handler(State(f.state.clone()), peer(), req).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(TUNNEL_BODY_HEADER));
        let (headers, wire) = rx.recv().await.unwrap();
        assert!(!headers.contains_key(TUNNEL_BODY_HEADER));
        assert!(!headers.contains_key(header::CONTENT_ENCODING));
        assert_eq!(headers[header::CONTENT_LENGTH], wire.len().to_string());
        let context: ingress_context::IngressContext = serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(headers[INGRESS_CONTEXT_HEADER].as_bytes())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(context.body_sha256, ingress_context::body_sha256_hex(&raw));
        assert_eq!(context.tunnel_zstd_bytes, (step == 2).then_some(raw.len()));
        let signed = ingress_context::sign(context, &secret).unwrap();
        assert_eq!(headers[INGRESS_SIGNATURE_HEADER], signed.signature);
        if step == 2 {
            assert!(wire.len() < raw.len() / 2);
            assert_eq!(zstd::bulk::decompress(&wire, raw.len()).unwrap(), raw);
        } else {
            // Neither the forged request nor the mock provider response enabled it.
            assert_eq!(wire.as_ref(), raw);
        }
    }
    assert_eq!(f.state.proxy.request_body_metrics().tunnel_zstd_total, 1);
    backend.abort();
}

#[tokio::test]
async fn secrets_stop_direct_unified_and_socket_turns_before_failover() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::INTERNAL_SERVER_ERROR;
    let f = QueueFixture::new([true; 6], statuses).await;
    let store = &f.state.store;
    store
        .ensure_user_by_email("seller@example.org")
        .await
        .unwrap();
    {
        let c = store.conn.lock().await;
        c.execute(
            "UPDATE shares SET free_access=1,owner_email='seller@example.org'",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO secret_protection(user_id,block) SELECT id,1 FROM users WHERE email_normalized='owner@example.com'",[]).unwrap();
    }
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let doc =
        serde_json::json!({"model":"fixture-model","input":format!("config\n{key}")}).to_string();
    for (host, ws) in [("queue-0", false), ("api", false), ("api", true)] {
        let mut req = request(&f, host, Body::from(doc.clone()));
        if ws {
            req.extensions_mut().insert(responses_ws::Turn(None));
        }
        let r = if host == "api" {
            user_model_proxy_handler(State(f.state.clone()), peer(), req).await
        } else {
            proxy_handler(State(f.state.clone()), peer(), req).await
        };
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert_eq!(r.headers()["x-tokenswitch-error-code"], "secret_detected");
    }
    assert_eq!(f.counts(), vec![0; 6]);
    assert!(
        !store
            .route_breakers
            .is_open(&f.target_scope().await, "queue-0")
    );
    {
        let c = store.conn.lock().await;
        assert_eq!(
            c.query_row("SELECT COUNT(*) FROM secret_exposures", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        c.execute("UPDATE secret_protection SET block=0", [])
            .unwrap();
    }
    let r = user_model_proxy_handler(
        State(f.state.clone()),
        peer(),
        request(&f, "api", Body::from(doc)),
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![1, 1, 0, 0, 0, 0]);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let n = store
                .conn
                .lock()
                .await
                .query_row(
                    "SELECT COUNT(DISTINCT recipient) FROM secret_exposures",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap();
            if n == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
