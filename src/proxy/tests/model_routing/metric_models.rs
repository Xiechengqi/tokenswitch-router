use super::*;

const MESSAGES: &str = "/v1/messages";
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17777);

async fn fixture(status: StatusCode) -> QueueFixture {
    let mut f =
        QueueFixture::with_responses([true; 6], [status; 6], HeaderMap::new(), "unchanged", None)
            .await;
    f.state.config.metrics.enabled = true;
    f.state.metrics = MetricsRegistry::new(f.state.config.metrics.clone());
    long_answers::protocols(&f).await;
    f
}

fn direct(f: &QueueFixture, path: &str, body: impl Into<Body>) -> Request {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, format!("queue-0.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.into())
        .unwrap()
}

async fn check(f: &QueueFixture, status: u16, expected: Option<&str>) {
    f.state
        .metrics
        .project_once(&f.state.store, &mut None)
        .await
        .unwrap();
    let c = rusqlite::Connection::open(f.state.metrics.store().path()).unwrap();
    let row: (u16, Option<String>, Option<String>) = c
        .query_row(
            "SELECT http_status,requested_model,actual_model FROM llm_request_metrics
         WHERE share_id='queue-0' ORDER BY rowid DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (status, expected.map(str::to_owned), None));
}

#[tokio::test]
async fn a_failed_dispatch_and_a_direct_header_timeout_keep_the_requested_model() {
    let f = fixture(StatusCode::OK).await;
    f.servers[0].abort();
    while !f.servers[0].is_finished() {
        tokio::task::yield_now().await;
    }
    // The next Share succeeds. The first attempt must still identify the model.
    assert_eq!(
        f.chat_turn("hello", 1, false).await.status(),
        StatusCode::OK
    );
    check(&f, 503, Some("fixture-model")).await;

    let mut f = fixture(StatusCode::OK).await;
    f.state.config.proxy_stream.response_header_timeout_secs = 12;
    let _hold = f.primary_headers_gate.write().await;
    let mut req = direct(
        &f,
        "/v1/responses",
        r#"{"model":"requested","input":"hello"}"#,
    );
    BodyContext::attach(&mut req, PEER);
    let call = f
        .at_target(0, proxy_handler_inner(f.state.clone(), PEER, req))
        .await;
    long_answers::advance(13).await;
    assert_eq!(call.await.status(), StatusCode::GATEWAY_TIMEOUT);
    check(&f, 504, Some("requested")).await;
}

#[tokio::test]
async fn client_503_keeps_messages_and_gemini_names_without_holding_body_memory() {
    let f = fixture(StatusCode::SERVICE_UNAVAILABLE).await;
    for (path, model) in [
        (MESSAGES, "body-model"),
        ("/v1beta/models/path-model:generateContent", "path-model"),
    ] {
        let req = direct(&f, path, r#"{"model":"body-model","messages":[]}"#);
        let r = proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req).await;
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        request_body::body_memory_released(&f).await;
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            "unchanged"
        );
        check(&f, 503, Some(model)).await;
    }
}

#[tokio::test]
async fn invalid_labels_and_uninspected_compressed_messages_are_forwarded_unchanged() {
    let f = fixture(StatusCode::OK).await;
    let (backend, mut rx) = request_body::capture_tunnel(&f).await;
    let compressed = zstd::stream::encode_all(&br#"{"model":"compressed"}"#[..], 1).unwrap();
    for raw in [
        b"{}".to_vec(),
        br#"{"model":42}"#.to_vec(),
        format!(r#"{{"model":"{}"}}"#, "x".repeat(251)).into_bytes(),
        br#"{"model":"sk-private"}"#.to_vec(),
        br#"{"model":"two words"}"#.to_vec(),
        compressed.clone(),
    ] {
        let mut req = direct(&f, MESSAGES, raw.clone());
        if raw == compressed {
            // No JSON, usage or stream inspection requested by the caller.
            req.headers_mut().insert(
                header::CONTENT_TYPE,
                "application/octet-stream".parse().unwrap(),
            );
            req.headers_mut()
                .insert("x-tokenswitch-dashboard-test", "1".parse().unwrap());
            req.headers_mut()
                .insert(header::CONTENT_ENCODING, "zstd".parse().unwrap());
        }
        let r = proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(rx.recv().await.unwrap().1, raw);
        assert!(
            axum::body::to_bytes(r.into_body(), 4096)
                .await
                .unwrap()
                .is_empty()
        );
        check(&f, 200, None).await;
    }
    backend.abort();
}

#[tokio::test]
async fn chat_reuses_model_block_inspection_including_an_empty_result() {
    let f = fixture(StatusCode::OK).await;
    let (backend, mut rx) = request_body::capture_tunnel(&f).await;
    // Only the prefix reader accepts duplicate keys. Only the block check
    // can see the name beyond 256 KiB.
    let duplicate = r#"{"model":"first","model":"second"}"#;
    let late = format!(
        r#"{{"messages":["{}"],"model":"late"}}"#,
        "x".repeat(256 * 1024)
    );
    for inspected in [false, true] {
        if inspected {
            f.state
                .store
                .replace_share_requested_model_blocks(
                    "queue-0",
                    "owner@example.com",
                    0,
                    std::collections::BTreeMap::from([(
                        "codex".into(),
                        vec!["another-model".into()],
                    )]),
                )
                .await
                .unwrap();
        }
        for (raw, expected) in [
            (duplicate, (!inspected).then_some("first")),
            (late.as_str(), inspected.then_some("late")),
        ] {
            let req = direct(&f, "/v1/chat/completions", raw.to_owned());
            let r = proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req).await;
            assert_eq!(r.status(), StatusCode::OK);
            assert_eq!(rx.recv().await.unwrap().1, raw.as_bytes());
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
            check(&f, 200, expected).await;
        }
    }
    backend.abort();
}

#[tokio::test]
async fn gemini_metrics_use_the_path_even_when_body_bytes_are_unavailable() {
    let f = fixture(StatusCode::OK).await;
    let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
    let path = "/v1beta/models/vendor%2Fpath-model:generateContent";
    let mut req = direct(&f, path, Body::empty());
    req.headers_mut()
        .insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
    let context = BodyContext::attach(&mut req, PEER);
    let mut guard = share_llm_proxy_metrics_guard(
        &f.state,
        &route,
        Some("path"),
        Some("gemini".into()),
        None,
        true,
        None,
    )
    .unwrap();
    guard.capture_model(None, &context, req.headers(), &Bytes::new(), path);
    assert_eq!(guard.requested_model.as_deref(), Some("vendor/path-model"));
    assert!(context.available_body(&[], req.headers()).is_none());
}

#[tokio::test]
async fn gateway_metrics_only_borrow_available_bytes_and_do_not_set_a_messages_stream_model() {
    // Ordinary Shares have no legacy Gateway grant. Exercise its post-auth guard directly.
    let f = fixture(StatusCode::OK).await;
    let route = f.state.proxy.route_by_share_id("queue-0").await.unwrap();
    let mut req = direct(&f, MESSAGES, Body::empty());
    req.headers_mut()
        .insert(header::CONTENT_ENCODING, "zstd".parse().unwrap());
    let context = BodyContext::attach(&mut req, PEER);
    let wire =
        Bytes::from(zstd::stream::encode_all(&br#"{"model":"claude-test"}"#[..], 1).unwrap());
    let headers = req.headers();
    for (id, expected) in [("untouched", None), ("cached", Some("claude-test"))] {
        if expected.is_some() {
            inspect_proxy_request_body(
                &f.state,
                &context,
                headers,
                &wire,
                MESSAGES,
                "gateway_moderation",
            )
            .await
            .unwrap();
        }
        let stream_model =
            responses_request_model(&f.state, &context, headers, &wire, MESSAGES).await;
        assert_eq!(stream_model, None);
        let mut guard = share_llm_proxy_metrics_guard(
            &f.state,
            &route,
            Some(id),
            Some("claude".into()),
            Some("gateway".into()),
            true,
            None,
        )
        .unwrap();
        guard.capture_model(stream_model.as_deref(), &context, headers, &wire, MESSAGES);
        assert_eq!(
            context.available_body(&wire, headers).is_some(),
            expected.is_some()
        );
        guard.response_headers(StatusCode::SERVICE_UNAVAILABLE, &HeaderMap::new());
        drop(guard);
        check(&f, 503, expected).await;
    }
}
