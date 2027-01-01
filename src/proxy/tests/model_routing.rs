use super::*;
use crate::models::UserModelRouteInput;

mod account;
mod agent_layers;
mod answer_models;
mod answers;
mod base_paths;
mod codex_catalog;
mod concurrency;
mod daily_queue;
mod expiring;
mod final_failure;
mod last_resort;
mod limit_replies;
mod long_answers;
mod metric_models;
mod model_lists;
mod no_model;
mod no_response;
mod ordinary_queue;
mod overloaded;
mod own_limit;
pub(crate) mod quota;
mod repeated_waits;
mod request_body;
mod responses;
mod restart;
mod share_refusals;
mod stream_answers;
mod token_counts;
mod tool_refusals;

const CODEX_CATALOG_BODY: &str = r#"{"models":[{"slug":"account-only","vendor_extension":true}]}"#;

#[tokio::test]
async fn unified_codex_catalog_keeps_version_and_provider_bytes() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let request = Request::builder()
        .uri("/v1/models?client_version=0.170.0")
        .header("originator", "codex_cli_rs")
        .header(
            "user-agent",
            "codex_cli_rs/0.172.0 (Ubuntu 24.4.0; x86_64) xterm-256color",
        )
        .header("host", format!("api.{}", f.config.tunnel_domain))
        .header("authorization", format!("Bearer {}", f.token))
        .body(Body::empty())
        .unwrap();
    let response = user_model_proxy_handler(
        State(f.state.clone()),
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
        request,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["etag"], r#""fixture""#);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap()
            .as_ref(),
        CODEX_CATALOG_BODY.as_bytes()
    );
    assert_eq!(
        f.seen.lock().unwrap().as_slice(),
        &[(0, "/v1/models?client_version=0.170.0".into(), false)]
    );
}

/// Real proxy requests, but only to loopback fixtures; no model calls or UI.
pub(crate) struct QueueFixture {
    config: Config,
    pub(crate) state: ServerState,
    pub(crate) token: String,
    route_id: String,
    hits: Vec<Arc<AtomicUsize>>,
    primary_status: Arc<std::sync::atomic::AtomicU16>,
    signed_attempts: Arc<StdMutex<Vec<HeaderMap>>>,
    primary_headers_gate: Arc<tokio::sync::RwLock<()>>,
    backup_headers_gate: Arc<tokio::sync::RwLock<()>>,
    waiting: Arc<tokio::sync::Semaphore>,
    /// Every forwarded request as `(target index, path and query, carried the
    /// Agent declaration header)`.
    seen: Arc<std::sync::Mutex<Vec<(usize, String, bool)>>>,
    servers: Vec<tokio::task::JoinHandle<()>>,
}

impl QueueFixture {
    pub(crate) async fn new(online: [bool; 6], statuses: [StatusCode; 6]) -> Self {
        Self::with_primary_headers(online, statuses, HeaderMap::new()).await
    }

    async fn with_primary_headers(
        online: [bool; 6],
        statuses: [StatusCode; 6],
        primary_headers: HeaderMap,
    ) -> Self {
        Self::with_responses(online, statuses, primary_headers, "", None).await
    }

    async fn with_responses(
        online: [bool; 6],
        statuses: [StatusCode; 6],
        primary_headers: HeaderMap,
        primary_response: &'static str,
        secondary_response: Option<&'static str>,
    ) -> Self {
        let mut headers = HeaderMap::new();
        if secondary_response.is_some() {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        Self::with_replies(
            online,
            statuses,
            (primary_headers, primary_response),
            (headers, secondary_response.unwrap_or_default()),
        )
        .await
    }

    async fn with_replies(
        online: [bool; 6],
        statuses: [StatusCode; 6],
        primary: (HeaderMap, impl Into<Bytes>),
        backup: (HeaderMap, &'static str),
    ) -> Self {
        let bytes = primary.1.into();
        Self::with_body(
            online,
            statuses,
            primary.0,
            move || Body::from(bytes.clone()),
            backup,
        )
        .await
    }

    async fn with_body(
        online: [bool; 6],
        statuses: [StatusCode; 6],
        primary_headers: HeaderMap,
        primary_body: impl Fn() -> Body + Send + Sync + 'static,
        backup: (HeaderMap, &'static str),
    ) -> Self {
        let primary_body = Arc::new(primary_body);
        let backup = (backup.0, Bytes::from_static(backup.1.as_bytes()));
        let config = proxy_test_config("model-route-queue");
        let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[19_u8; 32]);
        let registered = state
            .store
            .register_installation(
                signed_registration_request(&signing_key, "nonce-model-route-queue"),
                crate::models::ClientMetadata {
                    ip: None,
                    country_code: None,
                },
            )
            .await
            .unwrap();
        {
            let conn = state.store.conn.lock().await;
            for index in 0..6 {
                let id = format!("queue-{index}");
                conn.execute(
                    "INSERT INTO shares (share_id, capacity_pool_id, installation_id, share_name,
                     owner_email, subdomain, app_type, enabled_codex, token_limit, parallel_limit,
                     tokens_used, requests_count, share_status, created_at, expires_at, updated_at)
                     VALUES (?1, ?1, ?2, 'Queue fixture', 'owner@example.com',
                     ?1, 'codex', 1, -1, -1, 0, 0, 'active', '2026-01-01T00:00:00Z',
                     '2099-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    crate::db::params![id, registered.installation_id],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO share_bindings (share_id, app_type, provider_id)
                     VALUES (?1, 'codex', 'fixture-provider')",
                    crate::db::params![id],
                )
                .unwrap();
            }
        }
        let mut hits = Vec::new();
        let mut servers = Vec::new();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let signed_attempts = Arc::new(StdMutex::new(Vec::new()));
        let primary_status = Arc::new(std::sync::atomic::AtomicU16::new(statuses[0].as_u16()));
        let primary_headers_gate = Arc::new(tokio::sync::RwLock::new(()));
        let backup_headers_gate = Arc::new(tokio::sync::RwLock::new(()));
        let waiting = Arc::new(tokio::sync::Semaphore::new(1024));
        for (index, status) in statuses.into_iter().enumerate() {
            let count = Arc::new(AtomicUsize::new(0));
            hits.push(count.clone());
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let primary_status = primary_status.clone();
            let gate = if index == 0 {
                primary_headers_gate.clone()
            } else {
                backup_headers_gate.clone()
            };
            let waiting = waiting.clone();
            let headers = if index == 0 {
                primary_headers.clone()
            } else {
                backup.0.clone()
            };
            let primary_body = primary_body.clone();
            let backup_body = backup.1.clone();
            let seen = seen.clone();
            let signed_attempts = signed_attempts.clone();
            let upstream = axum::Router::new().fallback(any(move |req: Request| {
                if headers.get("x-tokenswitch-error-code").is_some_and(|code| code == "tokenswitch_share_concurrency_limit_exceeded") {
                    signed_attempts.lock().unwrap().push(req.headers().clone());
                }
                let count = count.clone();
                let seen = seen.clone();
                let primary_status = primary_status.clone();
                let gate = gate.clone();
                let waiting = waiting.clone();
                let headers = headers.clone();
                let response = if index == 0 { primary_body() } else { Body::from(backup_body.clone()) };
                async move {
                    {
                        let _active = waiting.acquire().await.unwrap();
                        count.fetch_add(1, AtomicOrdering::SeqCst);
                        drop(gate.read().await);
                    }
                    let path = req
                        .uri()
                        .path_and_query()
                        .map(|value| value.as_str().to_string())
                        .unwrap_or_default();
                    let declared = req.headers().contains_key("x-tokenswitch-agent");
                    seen.lock().unwrap().push((index, path, declared));
                    if req.method() == axum::http::Method::GET && req.uri().path() == "/v1/models" {
                        if !req.uri().query().is_some_and(|q| q.contains("client_version")) {
                            return axum::Json(serde_json::json!({"object":"list","data":[{"id":"fixture-only","ownedBy":"fixture"}]})).into_response();
                        }
                        return ([("etag", "\"fixture\"")], CODEX_CATALOG_BODY).into_response();
                    }
                    if req.uri().path()==crate::ingress_context::WS_INTERRUPT {
                        use base64::Engine;
                        let encoded=&req.headers()[crate::ingress_context::INGRESS_CONTEXT_HEADER];
                        let raw=base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded.as_bytes()).unwrap();
                        let ctx:crate::ingress_context::IngressContext=serde_json::from_slice(&raw).unwrap();
                        let session=ctx.responses_session.unwrap();
                        assert!(session.interrupt_request.is_some());
                        assert_eq!(session.turn,1);
                        assert_eq!(ctx.path_and_query,crate::ingress_context::WS_INTERRUPT);
                        let body=axum::body::to_bytes(req.into_body(),4096).await.unwrap();
                        assert_eq!(ctx.body_sha256,crate::ingress_context::body_sha256_hex(&body));
                        let target:Value=serde_json::from_slice(&body).unwrap();
                        assert_eq!(target["response_id"],"resp_hold");
                        return axum::Json(serde_json::json!({"type":"response.interrupt.accepted","response_id":"resp_hold"})).into_response();
                    }
                    let status = if index == 0 {
                        StatusCode::from_u16(primary_status.load(AtomicOrdering::SeqCst)).unwrap()
                    } else {
                        status
                    };
                    if status.is_success() && req.headers().contains_key("x-tokenswitch-responses-websocket") {
                        assert_eq!(req.method(), "POST");
                        assert!(!req.headers().contains_key("upgrade"));
                        assert_eq!(req.headers().get("accept-encoding").unwrap(), "identity");
                        let body:Value=serde_json::from_slice(&axum::body::to_bytes(req.into_body(),4096).await.unwrap()).unwrap();
                        assert_eq!(body["stream"],true);
                        assert!(body.get("type").is_none());
                        assert!(body.get("generate").is_none());
                        if body["previous_response_id"] == "resp_ok" && body["input"] == "continue" {
                            return (StatusCode::CONFLICT, axum::Json(serde_json::json!({
                                "error":{"code":"previous_response_not_found","param":"previous_response_id","message":"No response with ID resp_ok"}
                            }))).into_response();
                        }
                        if body["input"].is_array() {
                            assert_eq!(body["input"], serde_json::json!(["prepare", "continue"]));
                            assert!(body.get("previous_response_id").is_none());
                        }
                        if body["input"] == "uncertain" {
                            return StatusCode::BAD_GATEWAY.into_response();
                        }
                        if index == 0 || body["previous_response_id"].is_string() {
                            let refusal = match body["input"].as_str() {
                                Some("missing-model") => Some((StatusCode::NOT_FOUND, "model_not_found")),
                                Some("unreadable") => Some((StatusCode::BAD_REQUEST, "invalid_encrypted_content")),
                                _ => None,
                            };
                            if let Some((status, code)) = refusal {
                                return (status, axum::Json(serde_json::json!({"error":{"code":code}}))).into_response();
                            }
                        }
                        if body["input"] == "hold" {
                            let chunks = async_stream::stream! {
                                yield Ok::<_, std::io::Error>("data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_hold\"}}\n\n");
                                std::future::pending::<()>().await;
                            };
                            return ([("content-type","text/event-stream")], Body::from_stream(chunks)).into_response();
                        }
                        let chunks = futures_util::stream::iter([
                            Ok::<_,std::io::Error>("data: {\"type\":\"response.created\"}\r"),
                            Ok("\n\r\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\"}}\n\n")
                        ]);
                        return ([("content-type","text/event-stream")],Body::from_stream(chunks)).into_response();
                    }
                    (status, headers, response).into_response()
                }
            }));
            servers.push(tokio::spawn(async move {
                axum::serve(listener, upstream).await.unwrap();
            }));
            if online[index] {
                let id = format!("queue-{index}");
                state
                    .proxy
                    .set_route_with_kind(
                        id.clone(),
                        address.to_string(),
                        RouteKind::Share,
                        Some(registered.installation_id.clone()),
                        None,
                        Some(id),
                        None,
                        false,
                        -1,
                        None,
                    )
                    .await;
            }
        }
        let token = state
            .store
            .legacy_api_token("owner@example.com")
            .await
            .unwrap()
            .api_token
            .unwrap();
        let profile = state
            .store
            .replace_user_model_routing(
                &config,
                "owner@example.com",
                0,
                vec![UserModelRouteInput {
                    strategy: Default::default(),
                    app_type: "codex".into(),
                    requested_model: "*".into(),
                    target_share_id: "queue-0".into(),
                    candidates: (1..6).map(|index| format!("queue-{index}")).collect(),
                }],
                &HashSet::new(),
            )
            .await
            .unwrap();
        Self {
            config,
            state,
            token,
            route_id: profile.routes[0].id.clone(),
            hits,
            primary_status,
            signed_attempts,
            primary_headers_gate,
            backup_headers_gate,
            waiting,
            seen,
            servers,
        }
    }

    fn open(&self, index: usize) {
        for _ in 0..3 {
            self.state.store.route_breakers.record_failure(
                &self.route_id,
                &format!("queue-{index}"),
                None,
            );
        }
    }

    async fn target_scope(&self) -> String {
        let user = self
            .state
            .store
            .ensure_user_by_email("owner@example.com")
            .await
            .unwrap();
        crate::route_breaker::target_scope(&user.id, "codex")
    }

    fn end_cooldown(&self, index: usize) {
        self.state
            .store
            .route_breakers
            .end_cooldown(&self.route_id, &format!("queue-{index}"));
    }

    pub(crate) fn counts(&self) -> Vec<usize> {
        self.hits
            .iter()
            .map(|count| count.load(AtomicOrdering::SeqCst))
            .collect()
    }

    async fn request(&self) -> Response {
        self.request_in_session(None).await
    }

    /// A request carrying a client session id, as Codex and Claude Code send.
    async fn request_in_session(&self, session: Option<&str>) -> Response {
        self.post_json(
            "/v1/responses",
            session,
            Body::from(r#"{"model":"fixture-model","input":"fixture"}"#),
        )
        .await
    }

    fn post_json(
        &self,
        path: &str,
        session: Option<&str>,
        body: Body,
    ) -> futures_util::future::BoxFuture<'static, Response> {
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .header("host", format!("api.{}", self.config.tunnel_domain))
            .header("authorization", format!("Bearer {}", self.token))
            .header("content-type", "application/json");
        if let Some(session) = session {
            request = request.header("session_id", session);
        }
        user_model_proxy_handler(
            State(self.state.clone()),
            ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345)),
            request.body(body).unwrap(),
        )
    }

    fn chat_turn(
        &self,
        opening: &str,
        turn: usize,
        tools: bool,
    ) -> futures_util::future::BoxFuture<'static, Response> {
        use serde_json::json;
        let mut messages = vec![json!({"role":"user","content":opening})];
        for n in 1..turn {
            messages.push(json!({"role":"assistant","content":"ok"}));
            messages.push(json!({"role":"user","content":format!("next {n}")}));
        }
        let mut body = json!({"model":"fixture-model","messages":messages});
        if tools {
            body["tools"] = json!([{"type":"function","function":{"name":"read"}}]);
        }
        self.post_json("/v1/chat/completions", None, Body::from(body.to_string()))
    }

    /// Saves the fixture route again with another strategy.
    async fn set_strategy(&mut self, strategy: crate::models::ModelRouteStrategy) {
        let profile = self
            .state
            .store
            .replace_user_model_routing(
                &self.config,
                "owner@example.com",
                1,
                vec![UserModelRouteInput {
                    strategy,
                    app_type: "codex".into(),
                    requested_model: "*".into(),
                    target_share_id: "queue-0".into(),
                    candidates: (1..6).map(|index| format!("queue-{index}")).collect(),
                }],
                &HashSet::new(),
            )
            .await
            .unwrap();
        self.route_id = profile.routes[0].id.clone();
    }
}

impl Drop for QueueFixture {
    fn drop(&mut self) {
        for server in &self.servers {
            server.abort();
        }
        let _ = std::fs::remove_file(&self.config.database.path);
    }
}

#[tokio::test]
async fn missing_rule_points_only_to_shares_the_viewer_can_add_for_this_protocol() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let store = &f.state.store;
    store
        .replace_user_model_routing(&f.config, "owner@example.com", 1, vec![], &HashSet::new())
        .await
        .unwrap();
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE installations SET client_activated_at=created_at",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE shares SET enabled_codex=0 WHERE share_id='queue-0'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE shares SET owner_email='other@example.com' WHERE share_id='queue-1'",
            [],
        )
        .unwrap();
    }
    let r = f.request().await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["code"], "user_model_route_not_configured");
    assert_eq!(body["details"]["requestedModel"], "fixture-model");
    assert_eq!(body["details"]["eligibleShares"], 4);
    let url = format!("{}/gateway/", f.config.web_origin());
    assert!(body["message"].as_str().unwrap().contains(&url));
    assert_eq!(body["details"]["url"], format!("{url}?protocol=codex"));

    let user = store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    for app in ["codex", "claude"] {
        let error = model_route_not_configured(
            &f.state,
            &user.id,
            "owner@example.com",
            app,
            Some("m"),
            None,
            Some(&HeaderValue::from_static("zh-CN")),
        )
        .await;
        let AppError::Coded {
            message, details, ..
        } = error
        else {
            panic!()
        };
        if app == "codex" {
            assert!(message.contains("4 份") && message.contains(&url));
        } else {
            assert!(
                message.contains("没有可用的 Claude Share") && message.contains("/share-market/")
            );
            assert!(details.get("eligibleShares").is_none());
            assert_eq!(
                details["url"],
                format!("{}/share-market/", f.config.web_origin())
            );
        }
    }
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn model_route_queue_reaches_the_tail_after_offline_and_open_targets() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[4] = StatusCode::SERVICE_UNAVAILABLE;
    let f = QueueFixture::new([false, true, false, true, true, true], statuses).await;
    f.open(1);
    f.open(3);
    let response = f.request().await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![0, 0, 0, 0, 1, 1]);
}

#[tokio::test]
async fn model_route_queue_forwards_to_every_target_once() {
    let f = QueueFixture::new([true; 6], [StatusCode::SERVICE_UNAVAILABLE; 6]).await;
    assert_eq!(f.request().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(f.counts(), vec![1; 6]);
}

#[tokio::test]
async fn model_route_queue_first_request_reaches_the_sixth_past_five_failing_targets() {
    let mut statuses = [StatusCode::BAD_GATEWAY; 6];
    statuses[1] = StatusCode::TOO_MANY_REQUESTS;
    statuses[5] = StatusCode::OK;
    let f = QueueFixture::new([true; 6], statuses).await;
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![1; 6]);
}

#[tokio::test]
async fn model_route_queue_probes_one_cooled_target_per_request_and_rotates() {
    let mut statuses = [StatusCode::BAD_GATEWAY; 6];
    statuses[5] = StatusCode::OK;
    let f = QueueFixture::new([true; 6], statuses).await;
    for index in 0..5 {
        f.open(index);
    }
    for index in 0..4 {
        f.end_cooldown(index);
    }
    // queue-0 is probed and reopens; 1-3 wait their turn instead of burning
    // the request; queue-4 is still cooling down; queue-5 serves.
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 1]);
    assert!(f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![1, 1, 0, 0, 0, 2]);
}

#[tokio::test]
async fn model_route_queue_offline_probe_does_not_use_up_the_probe() {
    let f = QueueFixture::new([false, true, true, true, true, true], [StatusCode::OK; 6]).await;
    f.open(0);
    f.open(1);
    f.end_cooldown(0);
    f.end_cooldown(1);
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![0, 1, 0, 0, 0, 0]);
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-1"));
}

#[tokio::test]
async fn model_route_queue_tries_deferred_probes_before_failing() {
    use crate::models::ModelRouteTestMode;
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::BAD_GATEWAY;
    let f = QueueFixture::new([true; 6], statuses).await;
    f.fix_answer_models().await;
    for index in 0..6 {
        f.open(index);
    }
    f.end_cooldown(0);
    f.end_cooldown(2);
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let probe = build_user_model_route_test_probe("codex", "fixture-model").unwrap();
    let outcome = execute_user_model_route_test(
        f.state.clone(),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
        &user.id,
        "owner@example.com",
        &probe,
        ModelRouteTestMode::SavedRoute,
        Some(1),
        tokio::time::Instant::now() + Duration::from_secs(30),
    )
    .await
    .unwrap();
    assert!(outcome.success);
    assert_eq!(outcome.target_share_id.as_deref(), Some("queue-2"));
    assert_eq!(f.counts(), vec![1, 0, 1, 0, 0, 0]);
    assert_eq!(
        outcome.attempts[0].answer_model.as_deref(),
        Some("codex-queue-0")
    );
    assert!(
        outcome.attempts[1..5]
            .iter()
            .all(|a| a.answer_model.is_none())
    );
    assert_eq!(
        outcome.attempts[5].answer_model.as_deref(),
        Some("codex-queue-2")
    );
    // One entry per target in execution order; the retried deferral moved last.
    assert_eq!(
        outcome
            .attempts
            .iter()
            .map(|attempt| (attempt.position, attempt.outcome))
            .collect::<Vec<_>>(),
        vec![
            (0, "response"),
            (1, "breaker_open"),
            (3, "breaker_open"),
            (4, "breaker_open"),
            (5, "breaker_open"),
            (2, "response"),
        ]
    );
}

async fn image_request(f: &QueueFixture, stream: bool) -> Response {
    {
        let conn = f.state.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET bindings_json = ?1, app_providers_json = ?2",
            crate::db::params![
                serde_json::json!({"codex": "fixture-provider"}).to_string(),
                serde_json::json!({"codex": [{
                    "id": "fixture-provider",
                    "name": "Fixture",
                    "app": "codex",
                    "enabled": true,
                    "codexImageGenerationEnabled": true
                }]})
                .to_string(),
            ],
        )
        .unwrap();
    }
    user_model_proxy_handler(
        State(f.state.clone()),
        ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 12345))),
        Request::builder()
            .method("POST")
            .uri("/v1/images/generations")
            .header("host", format!("api.{}", f.config.tunnel_domain))
            .header("authorization", format!("Bearer {}", f.token))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "model":"fixture-model","prompt":"fixture","stream":stream,
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await
}

#[tokio::test]
async fn model_route_image_stream_forwards_to_every_target_and_counts_retries() {
    let f = QueueFixture::new([true; 6], [StatusCode::INTERNAL_SERVER_ERROR; 6]).await;
    let response = image_request(&f, true).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(f.counts(), vec![1; 6]);
    assert_eq!(f.state.metrics.model_route_failover_total_for_tests(), 5);
}

#[tokio::test]
async fn model_route_queue_tries_cooling_targets_in_order_until_one_answers() {
    let mut statuses = [StatusCode::BAD_GATEWAY; 6];
    statuses[3] = StatusCode::OK;
    let f = QueueFixture::new([true; 6], statuses).await;
    for index in 0..6 {
        f.open(index);
    }
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 1, 1, 0, 0]);
    assert_eq!(
        f.seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.0)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(
        f.quota_attempts()
            .await
            .iter()
            .map(|a| (a.position, a.outcome, a.status_code))
            .collect::<Vec<_>>(),
        [
            (4, "breaker_open", None),
            (5, "breaker_open", None),
            (0, "response", Some(502)),
            (1, "response", Some(502)),
            (2, "response", Some(502)),
            (3, "response", Some(200)),
        ]
    );
}

#[tokio::test]
async fn model_route_queue_commits_success_or_nonretryable_errors_without_fallback() {
    for status in [StatusCode::OK, StatusCode::BAD_REQUEST] {
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = status;
        let f = QueueFixture::new([true; 6], statuses).await;
        assert_eq!(f.request().await.status(), status);
        assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn model_route_queue_500_falls_back_but_400_never_opens_the_breaker() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::INTERNAL_SERVER_ERROR;
    let f = QueueFixture::new([true; 6], statuses).await;
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![1, 1, 0, 0, 0, 0]);
    statuses[0] = StatusCode::BAD_REQUEST;
    let f = QueueFixture::new([true; 6], statuses).await;
    for _ in 0..5 {
        assert_eq!(f.request().await.status(), StatusCode::BAD_REQUEST);
    }
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
    assert_eq!(f.counts(), vec![5, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn devin_request_rejections_stay_on_the_original_share_without_opening_the_breaker() {
    let mut statuses = [StatusCode::OK; 6];
    for (status, code) in [
        (
            StatusCode::BAD_REQUEST,
            "tokenswitch_devin_content_policy_blocked",
        ),
        (
            StatusCode::BAD_REQUEST,
            "tokenswitch_devin_tool_configuration_rejected",
        ),
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_devin_content_policy_blocked",
        ),
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_devin_tool_configuration_rejected",
        ),
    ] {
        statuses[0] = status;
        let mut headers = HeaderMap::new();
        headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
        headers.insert(
            "x-tokenswitch-error-scope",
            HeaderValue::from_static("request"),
        );
        assert_eq!(
            llm_error_kind(status, &headers).as_deref(),
            Some("policy_rejected")
        );
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        for _ in 0..4 {
            let response = f.request().await;
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()["x-tokenswitch-error-code"], code);
        }
        assert_eq!(f.quota_attempts().await[0].reason, Some("rejected"));
        assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
        f.primary_status
            .store(StatusCode::OK.as_u16(), AtomicOrdering::SeqCst);
        assert_eq!(f.request().await.status(), StatusCode::OK);
        assert_eq!(f.counts(), vec![5, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn policy_feedback_stops_replay_and_only_pauses_the_rejected_session() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::FORBIDDEN;
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-internal-policy",
        HeaderValue::from_static("cyber_policy"),
    );
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    let runtime = &f.state.request_moderation;
    {
        let c = f.state.store.conn.lock().await;
        c.execute(
            "UPDATE request_moderation_settings SET mode='enforce', policy_session=1",
            [],
        )
        .unwrap();
    }
    runtime.reload(&f.state.store).await.unwrap();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let writer = tokio::spawn(crate::request_moderation::run_writer(
        runtime.clone(),
        f.state.store.clone(),
        shutdown,
    ));
    for _ in 0..3 {
        let response = f.request_in_session(Some("test-session-a")).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            !response
                .headers()
                .contains_key("x-tokenswitch-internal-policy")
        );
    }
    assert_eq!(f.counts(), vec![3, 0, 0, 0, 0, 0]);
    assert_eq!(f.quota_attempts().await[0].reason, Some("rejected"));
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
    stop.send(true).unwrap();
    writer.await.unwrap().unwrap();
    {
        let c = f.state.store.conn.lock().await;
        let n=c.query_row("SELECT count(*) FROM request_moderation_feedback WHERE kind='request_policy_rejected' AND ingress='unified' AND attempt_id IS NOT NULL",[],|r|r.get::<_,i64>(0)).unwrap();
        assert_eq!(n, 3);
    }
    let blocked = f.request_in_session(Some("test-session-a")).await;
    assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
    assert!(blocked.headers().contains_key("retry-after"));
    assert_eq!(
        f.request_in_session(Some("test-session-b")).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(f.counts(), vec![4, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn request_model_filter_403_continues_without_tripping_the_provider_breaker() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::FORBIDDEN;
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static("provider_requested_model_filtered"),
    );
    headers.insert(
        "x-tokenswitch-error-scope",
        HeaderValue::from_static("provider"),
    );
    headers.insert("x-tokenswitch-upstream-sent", HeaderValue::from_static("0"));
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    for _ in 0..4 {
        assert_eq!(f.request().await.status(), StatusCode::OK);
    }
    assert_eq!(f.counts(), vec![4, 4, 0, 0, 0, 0]);
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
}

#[tokio::test]
async fn other_forbidden_responses_still_fail_over_and_open_the_route_breaker() {
    let mut statuses = [StatusCode::OK; 6];
    for (status, code, scope) in [
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_forbidden",
            Some("request"),
        ),
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_devin_upstream_forbidden",
            None,
        ),
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_devin_model_access_denied",
            Some("provider_account"),
        ),
        (
            StatusCode::UNAUTHORIZED,
            "tokenswitch_devin_upstream_unauthenticated",
            Some("provider_account"),
        ),
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_devin_content_policy_blocked",
            None,
        ),
        (
            StatusCode::FORBIDDEN,
            "tokenswitch_devin_tool_configuration_rejected",
            Some("share"),
        ),
        (
            StatusCode::BAD_GATEWAY,
            "tokenswitch_devin_content_policy_blocked",
            Some("request"),
        ),
    ] {
        statuses[0] = status;
        let mut headers = HeaderMap::new();
        headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
        if let Some(scope) = scope {
            headers.insert("x-tokenswitch-error-scope", HeaderValue::from_static(scope));
        }
        assert!(
            !share_error_code(status, &headers)
                .is_some_and(crate::models::is_devin_request_rejection)
        );
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        for i in 0..3 {
            assert_eq!(f.request().await.status(), StatusCode::OK);
            if i == 0 {
                assert_eq!(f.quota_attempts().await[0].reason, None, "{code}");
            }
        }
        if status == StatusCode::UNAUTHORIZED {
            // A revoked credential is an account fact: the first 401 opens the
            // account for every route of the user.
            let scope = f.target_scope().await;
            assert!(
                f.state.store.route_breakers.is_open(&scope, "queue-0"),
                "{code}"
            );
            assert_eq!(f.counts(), vec![1, 3, 0, 0, 0, 0]);
        } else {
            assert!(
                f.state.store.route_breakers.is_open(&f.route_id, "queue-0"),
                "{code}"
            );
            assert_eq!(f.counts(), vec![3, 3, 0, 0, 0, 0]);
        }
    }
}

#[tokio::test]
async fn model_route_queue_deleted_primary_and_blocked_candidates_do_not_spend_budget() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute("DELETE FROM shares WHERE share_id='queue-0'", [])
        .unwrap();
    for index in 1..5 {
        f.state
            .store
            .replace_share_requested_model_blocks(
                &format!("queue-{index}"),
                "owner@example.com",
                0,
                std::collections::BTreeMap::from([("codex".into(), vec!["fixture-model".into()])]),
            )
            .await
            .unwrap();
    }
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![0, 0, 0, 0, 0, 1]);
    for index in 1..5 {
        assert!(
            !f.state
                .store
                .route_breakers
                .is_open(&f.route_id, &format!("queue-{index}"))
        );
    }
}

#[tokio::test]
async fn model_route_queue_model_blocked_and_runtime_skip_have_stable_error_priority() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for index in 0..6 {
        f.state
            .store
            .replace_share_requested_model_blocks(
                &format!("queue-{index}"),
                "owner@example.com",
                0,
                std::collections::BTreeMap::from([("codex".into(), vec!["fixture-model".into()])]),
            )
            .await
            .unwrap();
    }
    assert_eq!(f.request().await.status(), StatusCode::FORBIDDEN);
    f.state
        .store
        .replace_share_requested_model_blocks(
            "queue-5",
            "owner@example.com",
            1,
            std::collections::BTreeMap::new(),
        )
        .await
        .unwrap();
    f.rate_limit(5, 60).await;
    assert_eq!(f.request().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn model_route_diagnostic_matches_production_candidate_loop_and_records_body_fact() {
    use crate::models::ModelRouteTestMode;
    let statuses = [
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::OK,
        StatusCode::OK,
        StatusCode::OK,
        StatusCode::OK,
        StatusCode::OK,
    ];
    let production = QueueFixture::new([true; 6], statuses).await;
    assert_eq!(production.request().await.status(), StatusCode::OK);
    let diagnostic = QueueFixture::new([true; 6], statuses).await;
    let user = diagnostic
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let probe = build_user_model_route_test_probe("codex", "fixture-model").unwrap();
    let outcome = execute_user_model_route_test(
        diagnostic.state.clone(),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
        &user.id,
        "owner@example.com",
        &probe,
        ModelRouteTestMode::SavedRoute,
        Some(1),
        tokio::time::Instant::now() + Duration::from_secs(30),
    )
    .await
    .unwrap();
    assert!(outcome.success);
    assert_eq!(outcome.target_share_id.as_deref(), Some("queue-1"));
    assert_eq!(production.counts(), diagnostic.counts());
    assert_eq!(
        outcome
            .attempts
            .iter()
            .map(|attempt| attempt.position)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    let profile = diagnostic
        .state
        .store
        .get_user_model_routing(&diagnostic.config, "owner@example.com", &HashSet::new())
        .await
        .unwrap();
    assert_eq!(profile.route_recent_results.len(), 1);
    assert_eq!(profile.route_recent_results[0].phase, "body_complete");
    assert!(profile.route_recent_results[0].used_backup);
}

#[tokio::test]
async fn model_route_diagnostic_revision_and_rate_rejections_never_forward() {
    use crate::models::ModelRouteTestMode;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let probe = build_user_model_route_test_probe("codex", "fixture-model").unwrap();
    for revision in [None, Some(0)] {
        assert!(
            execute_user_model_route_test(
                f.state.clone(),
                SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
                &user.id,
                "owner@example.com",
                &probe,
                ModelRouteTestMode::SavedRoute,
                revision,
                tokio::time::Instant::now() + Duration::from_secs(30)
            )
            .await
            .is_err()
        );
    }
    assert_eq!(f.counts(), vec![0; 6]);
    for _ in 0..3 {
        f.state
            .store
            .model_route_runtime
            .admit_diagnostic(&user.id)
            .unwrap();
    }
    let error = execute_user_model_route_test(
        f.state.clone(),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
        &user.id,
        "owner@example.com",
        &probe,
        ModelRouteTestMode::SavedRoute,
        Some(1),
        tokio::time::Instant::now() + Duration::from_secs(30),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, AppError::RateLimited { .. }));
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn model_route_test_preview_preserves_prefix_and_classifies_incomplete_bodies() {
    use crate::models::ModelRouteBodyState;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    for (size, expected) in [
        (0, ModelRouteBodyState::Complete),
        (
            USER_MODEL_ROUTE_TEST_BODY_LIMIT,
            ModelRouteBodyState::Complete,
        ),
        (
            USER_MODEL_ROUTE_TEST_BODY_LIMIT + 100,
            ModelRouteBodyState::Truncated,
        ),
    ] {
        let (bytes, state) =
            read_model_route_test_preview(Body::from(vec![b'x'; size]), deadline).await;
        assert_eq!(state, expected);
        assert_eq!(bytes.len(), size.min(USER_MODEL_ROUTE_TEST_BODY_LIMIT));
    }
    let stream = futures_util::stream::iter([
        Ok::<_, std::io::Error>(Bytes::from_static(b"prefix")),
        Err(std::io::Error::other("fixture read failure")),
    ]);
    let (bytes, state) = read_model_route_test_preview(Body::from_stream(stream), deadline).await;
    assert_eq!(bytes, b"prefix");
    assert_eq!(state, ModelRouteBodyState::ReadError);
    let body = Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
    let (_, state) = read_model_route_test_preview(body, tokio::time::Instant::now()).await;
    assert_eq!(state, ModelRouteBodyState::Timeout);
}

impl QueueFixture {
    async fn session_headers(&self) -> HeaderMap {
        use sha2::Digest;
        let user = self
            .state
            .store
            .ensure_user_by_email("owner@example.com")
            .await
            .unwrap();
        let token = "fixture-router-session";
        let hash = base64::engine::general_purpose::STANDARD
            .encode(sha2::Sha256::digest(token.as_bytes()));
        let conn = self.state.store.conn.lock().await;
        let installation: String = conn
            .query_row("SELECT installation_id FROM shares LIMIT 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        conn.execute("INSERT INTO user_sessions (id,user_id,auth_source_kind,auth_source_id,access_token_hash,refresh_token_hash,access_expires_at,refresh_expires_at,created_at,last_used_at)
            VALUES ('fixture-session',?1,'client_installation',?2,?3,'fixture-refresh',?4,?4,?5,?5)",
            crate::db::params![user.id, installation, hash, (Utc::now()+chrono::Duration::hours(1)).to_rfc3339(), Utc::now().to_rfc3339()]).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        headers
    }
}

#[tokio::test]
async fn model_route_api_preserves_legacy_timeout_wrapper_and_get_disables_caching() {
    use crate::models::{ModelRouteTestMode, UserModelRoutingTestRequest};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let headers = f.session_headers().await;
    let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 9999));
    for (mode, revision, expected) in [
        (ModelRouteTestMode::Primary, None, StatusCode::OK),
        (
            ModelRouteTestMode::Primary,
            Some(1),
            StatusCode::GATEWAY_TIMEOUT,
        ),
        (
            ModelRouteTestMode::SavedRoute,
            Some(1),
            StatusCode::GATEWAY_TIMEOUT,
        ),
    ] {
        let response = match crate::api::test_my_model_routing_at(
            f.state.clone(),
            peer,
            headers.clone(),
            UserModelRoutingTestRequest {
                app_type: "codex".into(),
                requested_model: "fixture-model".into(),
                mode,
                expected_revision: revision,
                agent_key: None,
            },
            tokio::time::Instant::now(),
        )
        .await
        {
            Ok(value) => value.into_response(),
            Err(error) => error.into_response(),
        };
        assert_eq!(response.status(), expected);
        let bytes = axum::body::to_bytes(response.into_body(), 16384)
            .await
            .unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["code"], "user_model_route_test_timeout");
        if revision.is_none() {
            assert_eq!(json["success"], false);
        }
    }
    assert_eq!(f.counts(), vec![0; 6]);
    let response = crate::api::get_my_model_routing(State(f.state.clone()), headers.clone())
        .await
        .unwrap()
        .into_response();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    // An unchanged save takes no new revision but returns the same per-user body.
    let response = crate::api::replace_my_model_routing(
        State(f.state.clone()),
        headers,
        axum::Json(crate::models::ReplaceUserModelRoutingRequest {
            expected_revision: 1,
            routes: vec![UserModelRouteInput {
                strategy: Default::default(),
                app_type: "codex".into(),
                requested_model: "*".into(),
                target_share_id: "queue-0".into(),
                candidates: (1..6).map(|index| format!("queue-{index}")).collect(),
            }],
            agent_layers: None,
        }),
    )
    .await
    .unwrap()
    .into_response();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn model_route_observation_never_waits_for_database_lock_and_keeps_completed_result() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let resolution = f
        .state
        .store
        .resolve_user_model_route(&user.id, "owner@example.com", "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    let first = f.state.store.model_route_runtime.next_sequence().unwrap();
    let _connection = f.state.store.conn.lock().await;
    let operation = async {
        f.state
            .store
            .begin_user_model_route_observation(&resolution, first);
        let result = crate::models::ModelRouteRecentResult {
            route_id: resolution.route_id.clone(),
            revision: resolution.revision,
            request_sequence: first.to_string(),
            observed_at: Utc::now(),
            source: "request",
            phase: "response_headers",
            target_share_id: Some("queue-0".into()),
            position: Some(0),
            status_code: 200,
            continued_search: false,
            used_backup: false,
            body_state: None,
        };
        f.state
            .store
            .record_user_model_route_observation(&resolution, first, result);
        f.state
            .store
            .begin_user_model_route_observation(&resolution, first + 1);
        let results = f.state.store.model_route_runtime.results(
            &user.id,
            resolution.revision,
            &HashSet::from([resolution.route_id.clone()]),
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].request_sequence, first.to_string());
    };
    tokio::time::timeout(Duration::from_secs(1), operation)
        .await
        .expect("observations must not wait for Store");
}

#[tokio::test]
async fn model_route_deleted_primary_test_and_app_disabled_with_offline_backups() {
    use crate::models::ModelRouteTestMode;
    let f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    {
        let conn = f.state.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET enabled_codex=0 WHERE share_id='queue-0'",
            [],
        )
        .unwrap();
    }
    assert_eq!(f.request().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    let probe = build_user_model_route_test_probe("codex", "fixture-model").unwrap();
    let primary_test = || {
        execute_user_model_route_test(
            f.state.clone(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
            &user.id,
            "owner@example.com",
            &probe,
            ModelRouteTestMode::Primary,
            None,
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
    };
    // The primary test reports the primary's own failure, not the generic
    // offline error the production queue returns once backups are exhausted.
    let error = primary_test().await.unwrap_err();
    assert!(
        matches!(
            error,
            AppError::Coded {
                status: StatusCode::CONFLICT,
                code: "user_model_route_app_unavailable",
                ..
            }
        ),
        "{error:?}"
    );
    {
        let conn = f.state.store.conn.lock().await;
        conn.execute("DELETE FROM shares WHERE share_id='queue-0'", [])
            .unwrap();
    }
    let error = primary_test().await.unwrap_err();
    assert!(
        matches!(
            &error,
            AppError::Coded {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "user_model_route_target_unavailable",
                message,
                ..
            } if message == "configured target Share is unavailable"
        ),
        "deleted primary must keep its own error, not the offline one: {error:?}"
    );
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn metrics_track_same_model_retry_across_shares_without_counting_model_substitution() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::INTERNAL_SERVER_ERROR;
    let mut fixture = QueueFixture::with_responses(
        [true; 6],
        statuses,
        HeaderMap::new(),
        "",
        Some(r#"{"model":"fixture-model","output":"ok"}"#),
    )
    .await;
    let mut config = fixture.config.metrics.clone();
    config.enabled = true;
    let metrics = crate::metrics::MetricsRegistry::new(config);
    fixture.state.metrics = metrics.clone();
    let response = fixture.request().await;
    assert_eq!(response.status(), StatusCode::OK);
    let _body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(fixture.counts(), vec![1, 1, 0, 0, 0, 0]);
    tokio::time::timeout(Duration::from_secs(2), async {
        while metrics.llm_inflight() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    metrics
        .project_once(&fixture.state.store, &mut None)
        .await
        .unwrap();
    let s = metrics.store().llm_snapshot(300).await.unwrap();
    assert_eq!(
        (
            s.rpm,
            s.retried_requests,
            s.failover_success_rate,
            s.substitution_success_rate
        ),
        (0.4, 1, Some(1.), None)
    );
    assert_eq!((s.service.succeeded, s.service.failed), (1, 1));
    assert_eq!(s.tpm, None);
    let _ = std::fs::remove_file(&fixture.config.metrics.db_path);
}

#[tokio::test]
async fn model_route_counter_ignores_search_without_forward_and_counts_actual_retry() {
    for (online, expected) in [
        ([true, false, false, false, false, false], 0),
        ([true; 6], 1),
    ] {
        let f = QueueFixture::new(
            online,
            [
                StatusCode::INTERNAL_SERVER_ERROR,
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
            ],
        )
        .await;
        let _ = f.request().await;
        assert_eq!(
            f.state.metrics.model_route_failover_total_for_tests(),
            expected
        );
    }
}

#[tokio::test]
async fn model_route_diagnostic_preparation_failures_do_not_consume_admission() {
    use crate::models::ModelRouteTestMode;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let probe = build_user_model_route_test_probe("codex", "fixture-model").unwrap();
    // A stale page revision fails before the test counts against the limit.
    for _ in 0..4 {
        let result = execute_user_model_route_test(
            f.state.clone(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
            &user.id,
            "owner@example.com",
            &probe,
            ModelRouteTestMode::SavedRoute,
            Some(99),
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await;
        assert!(result.is_err());
    }
    // Already-expired requests also leave all three admission slots available.
    let error = execute_user_model_route_test(
        f.state.clone(),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
        &user.id,
        "owner@example.com",
        &probe,
        ModelRouteTestMode::SavedRoute,
        Some(1),
        tokio::time::Instant::now(),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        AppError::Coded {
            status: StatusCode::GATEWAY_TIMEOUT,
            ..
        }
    ));
    for _ in 0..3 {
        f.state
            .store
            .model_route_runtime
            .admit_diagnostic(&user.id)
            .unwrap();
    }
    assert!(
        f.state
            .store
            .model_route_runtime
            .admit_diagnostic(&user.id)
            .is_err()
    );
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn model_route_local_acl_rejections_do_not_count_as_upstream_retries() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.fix_answer_models().await;
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let resolution = f
        .state
        .store
        .resolve_user_model_route(&user.id, "owner@example.com", "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    // Revoke access after taking the route snapshot. The Share handler must
    // reject this target locally; the next real forward is the first one.
    {
        let conn = f.state.store.conn.lock().await;
        conn.execute(
            "UPDATE shares SET owner_email = 'another@example.test' WHERE share_id = 'queue-0'",
            [],
        )
        .unwrap();
    }
    let (parts, _) = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let execution = execute_resolved_model_route(
        &f.state,
        SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
        parts,
        Bytes::from_static(br#"{"model":"fixture-model","input":"fixture"}"#),
        &resolution,
        "codex",
        "fixture-model",
    )
    .await;
    assert_eq!(execution.response.status(), StatusCode::OK);
    assert!(execution.attempts[0].answer_model.is_none());
    assert_eq!(
        execution.attempts[1].answer_model.as_deref(),
        Some("codex-queue-1")
    );
    assert_eq!(f.counts(), vec![0, 1, 0, 0, 0, 0]);
    assert_eq!(f.state.metrics.model_route_failover_total_for_tests(), 0);
}

#[tokio::test]
async fn model_route_api_control_errors_preserve_outer_status_and_do_not_forward() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let headers = f.session_headers().await;
    let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 9999));
    for (fields, status) in [
        (
            serde_json::json!({"mode":"saved_route"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            serde_json::json!({"mode":"saved_route","expectedRevision":0}),
            StatusCode::CONFLICT,
        ),
        (
            serde_json::json!({"mode":"primary","expectedRevision":0}),
            StatusCode::CONFLICT,
        ),
    ] {
        let mut value = serde_json::json!({"appType":"codex","requestedModel":"fixture-model"});
        value
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let error = crate::api::test_my_model_routing_at(
            f.state.clone(),
            peer,
            headers.clone(),
            serde_json::from_value(value).unwrap(),
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await
        .unwrap_err();
        assert_eq!(error.into_response().status(), status);
    }
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    for _ in 0..3 {
        f.state
            .store
            .model_route_runtime
            .admit_diagnostic(&user.id)
            .unwrap();
    }
    let error = crate::api::test_my_model_routing_at(
        f.state.clone(), peer, headers, serde_json::from_value(serde_json::json!({
            "appType":"codex","requestedModel":"fixture-model","mode":"saved_route","expectedRevision":1,
        })).unwrap(), tokio::time::Instant::now() + Duration::from_secs(30),
    ).await.unwrap_err().into_response();
    assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(error.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn model_route_api_deadline_includes_waiting_for_session_store_lock() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let headers = f.session_headers().await;
    let _connection = f.state.store.conn.lock().await;
    for (fields, expected) in [
        (serde_json::json!({}), StatusCode::OK),
        (
            serde_json::json!({"mode":"saved_route","expectedRevision":1}),
            StatusCode::GATEWAY_TIMEOUT,
        ),
    ] {
        let mut value = serde_json::json!({"appType":"codex","requestedModel":"fixture-model"});
        value
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            crate::api::test_my_model_routing_at(
                f.state.clone(),
                SocketAddr::from((Ipv4Addr::LOCALHOST, 9999)),
                headers.clone(),
                serde_json::from_value(value).unwrap(),
                tokio::time::Instant::now(),
            ),
        )
        .await
        .expect("expired diagnostics cannot wait for authentication SQL");
        let response = match result {
            Ok(value) => value.into_response(),
            Err(error) => error.into_response(),
        };
        assert_eq!(response.status(), expected);
    }
    assert_eq!(f.counts(), vec![0; 6]);
}

#[tokio::test]
async fn model_route_session_stays_on_the_target_that_served_it() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::BAD_GATEWAY;
    let f = QueueFixture::new([true; 6], statuses).await;
    assert_eq!(
        f.request_in_session(Some("session-a")).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), vec![1, 1, 0, 0, 0, 0]);
    // The primary recovers. The session keeps its warm prompt cache on
    // queue-1, while a request without a session follows the saved order.
    f.primary_status
        .store(StatusCode::OK.as_u16(), AtomicOrdering::SeqCst);
    assert_eq!(
        f.request_in_session(Some("session-a")).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), vec![1, 2, 0, 0, 0, 0]);
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![2, 2, 0, 0, 0, 0]);
    assert_eq!(
        f.request_in_session(Some("session-b")).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), vec![3, 2, 0, 0, 0, 0]);
}

#[tokio::test]
async fn model_route_sticky_session_does_not_probe_other_targets() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::BAD_GATEWAY;
    let f = QueueFixture::new([true; 6], statuses).await;
    for _ in 0..3 {
        assert_eq!(
            f.request_in_session(Some("session-a")).await.status(),
            StatusCode::OK
        );
    }
    // The pinned session went straight to queue-1 after the first failover.
    assert_eq!(f.counts(), vec![1, 3, 0, 0, 0, 0]);
    f.open(0);
    f.end_cooldown(0);
    assert_eq!(
        f.request_in_session(Some("session-a")).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), vec![1, 4, 0, 0, 0, 0]);
    // The probe is left to a request that has no working target yet.
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![2, 5, 0, 0, 0, 0]);
}

#[tokio::test]
async fn model_route_balanced_strategy_spreads_new_sessions() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    for session in ["a", "b", "c"] {
        assert_eq!(
            f.request_in_session(Some(session)).await.status(),
            StatusCode::OK
        );
    }
    assert_eq!(f.counts(), vec![1, 1, 1, 0, 0, 0]);
    assert_eq!(
        f.request_in_session(Some("a")).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), vec![2, 1, 1, 0, 0, 0]);
}

#[tokio::test]
async fn balanced_chat_pins_tool_conversations_and_rotates_plain_chat() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    for turn in 1..=4 {
        assert_eq!(
            f.chat_turn("start", turn, true).await.status(),
            StatusCode::OK
        );
    }
    assert_eq!(f.counts(), [4, 0, 0, 0, 0, 0]);
    assert_eq!(
        f.chat_turn("another", 1, true).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), [4, 1, 0, 0, 0, 0]);
    for turn in 1..=4 {
        assert_eq!(
            f.chat_turn("start", turn, false).await.status(),
            StatusCode::OK
        );
    }
    assert_eq!(f.counts(), [4, 1, 1, 1, 1, 1]);
}

#[tokio::test]
async fn priority_tool_chat_stays_on_the_backup_after_the_primary_recovers() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    assert_eq!(f.chat_turn("start", 1, true).await.status(), StatusCode::OK);
    f.primary_status.store(502, AtomicOrdering::SeqCst);
    assert_eq!(f.chat_turn("start", 2, true).await.status(), StatusCode::OK);
    assert_eq!(f.counts(), [2, 1, 0, 0, 0, 0]);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.chat_turn("start", 3, true).await.status(), StatusCode::OK);
    assert_eq!(f.counts(), [2, 2, 0, 0, 0, 0]);
    assert_eq!(
        f.chat_turn("another", 1, true).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.counts(), [3, 2, 0, 0, 0, 0]);
}

#[tokio::test]
async fn balanced_sessions_and_load_survive_a_gateway_restart() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.set_strategy(crate::models::ModelRouteStrategy::Balanced)
        .await;
    for session in ["a", "b", "c"] {
        assert_eq!(f.request_in_session(Some(session)).await.status(), 200);
    }
    assert_eq!(f.counts(), [1, 1, 1, 0, 0, 0]);

    let dir = crate::test_support::TestDirectory::new().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    stop.send(true).unwrap();
    f.state
        .store
        .route_affinity
        .clone()
        .run_writer(dir.path().into(), stopped)
        .await;
    f.state.store.route_affinity = Default::default();
    f.state.store.restore_gateway_sessions(dir.path()).await;

    // A fresh counter starts at zero. Only the restored counts put d on Share 3.
    for (session, target) in [("d", 3), ("c", 2), ("a", 0), ("b", 1)] {
        assert_eq!(f.request_in_session(Some(session)).await.status(), 200);
        assert_eq!(f.seen.lock().unwrap().last().unwrap().0, target);
    }

    // A restored pin is only a preference. Access is checked on every request.
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET owner_email='other@example.com' WHERE share_id='queue-1'",
            [],
        )
        .unwrap();
    let before = f.counts();
    assert_eq!(f.request_in_session(Some("b")).await.status(), 200);
    assert_eq!(f.counts()[1], before[1]);
}

#[tokio::test]
async fn model_route_rate_limit_with_retry_after_opens_the_account_at_once() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::TOO_MANY_REQUESTS;
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("600"));
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    for _ in 0..3 {
        assert_eq!(f.request().await.status(), StatusCode::OK);
    }
    assert_eq!(f.counts(), vec![1, 3, 0, 0, 0, 0]);
    let scope = f.target_scope().await;
    let remaining = f
        .state
        .store
        .route_breakers
        .cooldown_remaining(&scope, "queue-0")
        .unwrap();
    assert!(remaining > Duration::from_secs(500), "{remaining:?}");
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
}

#[test]
fn model_route_breaker_outcomes_split_account_and_route_failures() {
    use crate::route_breaker::BreakerOutcome::*;
    let wait = Some(Duration::from_secs(30));
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::OK, true, false, None),
        (Success, Success)
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::UNAUTHORIZED, true, false, None),
        (DefinitiveFailure { retry_after: None }, Neutral)
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::TOO_MANY_REQUESTS, true, false, wait),
        (
            RateLimited {
                retry_after: wait,
                shared: None
            },
            Neutral
        )
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::TOO_MANY_REQUESTS, true, false, None),
        (
            RateLimited {
                retry_after: None,
                shared: None
            },
            Neutral
        )
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::FORBIDDEN, true, false, None),
        (Success, Failure { retry_after: None })
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::BAD_GATEWAY, true, false, None),
        (Success, Failure { retry_after: None })
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::BAD_REQUEST, true, false, None),
        (Neutral, Neutral)
    );
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::BAD_GATEWAY, true, true, None),
        (Neutral, Neutral)
    );
    // The Router's own answer before dispatch never clears an account.
    assert_eq!(
        model_route_breaker_outcomes(StatusCode::SERVICE_UNAVAILABLE, false, false, None),
        (Neutral, Neutral)
    );
    for status in [408, 520, 524, 529] {
        assert!(model_route_status_is_failoverable(
            StatusCode::from_u16(status).unwrap()
        ));
    }
    assert!(!model_route_status_is_failoverable(StatusCode::BAD_REQUEST));
}

#[test]
fn model_route_retry_after_reads_seconds_and_dates() {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("42"));
    assert_eq!(
        retry_after_duration(&headers),
        Some(Duration::from_secs(42))
    );
    let later = (chrono::Utc::now() + chrono::Duration::seconds(120)).to_rfc2822();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_str(&later).unwrap());
    let parsed = retry_after_duration(&headers).unwrap();
    assert!(parsed > Duration::from_secs(100) && parsed <= Duration::from_secs(120));
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("soon"));
    assert_eq!(retry_after_duration(&headers), None);
}

#[test]
fn model_route_detects_streaming_requests() {
    assert!(model_route_request_streams(
        "/v1/responses",
        br#"{"model":"m","stream":true}"#
    ));
    assert!(!model_route_request_streams(
        "/v1/responses",
        br#"{"model":"m"}"#
    ));
    assert!(model_route_request_streams(
        "/v1beta/models/m:streamGenerateContent",
        b""
    ));
}

#[tokio::test]
async fn model_route_preview_keeps_the_cooldown_but_responses_bounds_retry_after() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let account = f.target_scope().await;
    for i in 0..6 {
        f.state.store.route_breakers.record(
            &account,
            &format!("queue-{i}"),
            None,
            crate::route_breaker::BreakerOutcome::RateLimited {
                retry_after: Some(Duration::from_secs(600 + i)),
                shared: None,
            },
        );
    }
    let preview = crate::api::resolve_my_model_routing(
        State(f.state.clone()),
        f.session_headers().await,
        axum::Json(crate::models::UserModelRoutingResolveRequest {
            app_type: "codex".into(),
            agent_key: None,
            model: "fixture-model".into(),
        }),
    )
    .await
    .unwrap()
    .into_response();
    let body = axum::body::to_bytes(preview.into_body(), 16384)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["candidates"][0]["status"], "circuit_open");
    let response = f.request().await;
    // The caller's own limit has a known end, so Responses tools stop at once.
    limit_replies::promo(&response);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert!((590..=600).contains(&json["details"]["retryAfterSeconds"].as_u64().unwrap()));
    assert_eq!(json["details"]["cause"], "rate_limited");
    assert_eq!(json["details"]["scope"], "account");
    assert_eq!(f.counts(), vec![0; 6]);
    // Any other long pause is still shortened for Responses tools.
    let paused = (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "600")],
        "{}",
    )
        .into_response();
    let r = limit_reply::finish(paused, "/v1/responses", None).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.headers()[header::RETRY_AFTER], "60");
}

#[test]
fn model_route_claude_model_and_request_limits_do_not_block_other_models() {
    use crate::route_breaker::{BreakerOutcome, claude::Limit};
    let legacy = BreakerOutcome::RateLimited {
        retry_after: Some(Duration::from_secs(60)),
        shared: None,
    };
    for scope in ["request", "model"] {
        assert_eq!(
            scoped_rate_limit(legacy, Limit::parse(scope).as_ref()),
            BreakerOutcome::Neutral
        );
    }
    for invalid in ["model:bad", "5h:1:short", "7d:0:bad", "untrusted"] {
        assert_eq!(
            scoped_rate_limit(legacy, Limit::parse(invalid).as_ref()),
            legacy
        );
    }
    let shared = Limit::parse(&format!("both:42:{}", "a".repeat(64))).unwrap();
    assert!(matches!(
        scoped_rate_limit(legacy, Some(&shared)),
        BreakerOutcome::RateLimited {
            shared: Some(_),
            ..
        }
    ));
}

#[tokio::test]
async fn model_route_claude_limit_private_signal_and_post_reset_probe() {
    use crate::route_breaker::claude::{HEADER, Recovery};
    let binding = "a".repeat(64);
    let mut headers = HeaderMap::new();
    headers.insert(
        HEADER,
        HeaderValue::from_str(&format!("5h:100:{binding}")).unwrap(),
    );
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("1800"));
    let f =
        QueueFixture::with_primary_headers([true; 6], [StatusCode::TOO_MANY_REQUESTS; 6], headers)
            .await;
    {
        let conn = f.state.store.conn.lock().await;
        // Queue tests only require a registered installation. Dashboard
        // views also require an activated Client and its bindings snapshot.
        conn.execute(
            "UPDATE installations SET client_activated_at=created_at",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE shares SET enabled_claude=1, bindings_json=?1 WHERE share_id='queue-0'",
            crate::db::params![r#"{"claude":"fixture-provider","codex":"fixture-provider"}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO share_bindings (share_id, app_type, provider_id)
            VALUES ('queue-0', 'claude', 'fixture-provider')",
            [],
        )
        .unwrap();
    }
    let routes = f
        .state
        .store
        .replace_user_model_routing(
            &f.config,
            "owner@example.com",
            1,
            vec![UserModelRouteInput {
                strategy: Default::default(),
                app_type: "claude".into(),
                requested_model: "*".into(),
                target_share_id: "queue-0".into(),
                candidates: vec![],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let account = crate::route_breaker::target_scope(&user.id, "claude");
    let breakers = &f.state.store.route_breakers;
    let send = || f.send_with_headers("/v1/messages", &[]);
    let limited = send().await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(!limited.headers().contains_key(HEADER));
    assert_eq!(send().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(f.counts()[0], 1);
    assert!(breakers.has_cooldowns_for(&user.id, Some("queue-0")));
    assert!(!breakers.has_cooldowns_for("someone-else", None));
    let view = f
        .state
        .store
        .share_view_for_share_url(
            "queue-0",
            &HashSet::new(),
            &HashMap::new(),
            Some("owner@example.com"),
        )
        .await
        .unwrap();
    assert_eq!(view.gateway_cooldowns[0].window, Some("5h"));
    assert!(!serde_json::to_string(&view).unwrap().contains(&binding));
    let anonymous = f
        .state
        .store
        .share_view_for_share_url("queue-0", &HashSet::new(), &HashMap::new(), None)
        .await
        .unwrap();
    assert!(anonymous.gateway_cooldowns.is_empty());

    let proof = HashMap::from([(
        "queue-0".into(),
        Recovery {
            provider_id: "fixture-provider".into(),
            binding,
            reset_at_ms: 200,
            queried_at_ms: 201,
            five_hour: true,
            seven_day: false,
        },
    )]);
    breakers.recover_claude_limits(&proof);
    f.primary_status.store(502, AtomicOrdering::SeqCst);
    assert_eq!(send().await.status(), StatusCode::BAD_GATEWAY);
    breakers.recover_claude_limits(&proof);
    assert!(breakers.rejects(&account, "queue-0"));
    assert_eq!(send().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(f.counts()[0], 2);
    breakers.end_cooldown(&account, "queue-0");
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(send().await.status(), StatusCode::OK);
    assert!(
        breakers
            .scoped_cooldown(&routes.routes[0].id, &account, "queue-0")
            .is_none()
    );
    assert_eq!(f.counts()[0], 3);
}

#[tokio::test]
async fn responses_socket_authenticates_each_turn_on_both_hosts() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for unified in [true, false] {
        let app = if unified {
            axum::Router::new().fallback(any(user_model_proxy_handler))
        } else {
            axum::Router::new().fallback(any(proxy_handler))
        }
        .with_state(f.state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let path = if unified { "responses" } else { "v1/responses" };
        let host = if unified { "api" } else { "queue-0" };
        let mut req = format!("ws://{addr}/{path}").into_client_request().unwrap();
        req.headers_mut().insert(
            header::HOST,
            format!("{host}.{}", f.config.tunnel_domain)
                .parse()
                .unwrap(),
        );
        req.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer ccrt_wrong_ws"),
        );
        let denied = tokio_tungstenite::connect_async(req.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(denied,tokio_tungstenite::tungstenite::Error::Http(ref r) if r.status()==401),
            "{denied:?}"
        );
        let user = f
            .state
            .store
            .ensure_user_by_email("owner@example.com")
            .await
            .unwrap();
        let token = crate::store::share_keys::create(
            &*f.state.store.conn.lock().await,
            &user.id,
            crate::store::share_keys::Rules {
                name: "WebSocket".into(),
                share_ids: vec!["queue-0".into()],
                daily_limit_picos: None,
                expires_ms: None,
            },
            Utc::now(),
            None,
        )
        .unwrap();
        let key = f
            .state
            .store
            .resolve_user_api_token(&token, "share:invoke")
            .await
            .unwrap()
            .unwrap();
        req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        let (mut socket, handshake) = tokio_tungstenite::connect_async(req).await.unwrap();
        assert_eq!(handshake.status(), 101);
        let before = f.counts()[0];
        let mut warm_id = Value::Null;
        for n in 0..3 {
            let payload = match n {
                0 => {
                    serde_json::json!({"type":"response.create","model":"test","input":["prepare"],"generate":false})
                }
                1 => {
                    serde_json::json!({"type":"response.create","response":{"model":"test","previous_response_id":warm_id,"input":["continue"]}})
                }
                _ => {
                    serde_json::json!({"type":"response.create","model":"test","input":"again","previous_response_id":"resp_ok"})
                }
            };
            socket
                .send(Message::Text(payload.to_string()))
                .await
                .unwrap();
            for expected in ["response.created", "response.completed"] {
                let msg = tokio::time::timeout(Duration::from_secs(15), socket.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let event: Value = serde_json::from_slice(&msg.into_data()).unwrap();
                assert_eq!(event["type"], expected, "{event}");
                if n == 0 {
                    warm_id = event["response"]["id"].clone();
                    assert!(warm_id.as_str().unwrap().starts_with("resp_warm_"));
                }
            }
            assert_eq!(f.counts()[0], before + n);
        }
        for (payload, status) in [
            (
                serde_json::json!({"type":"response.create","model":"test","previous_response_id":warm_id,"input":[]}),
                Some(409),
            ),
            (
                serde_json::json!({"type":"response.create","model":"test","input":"hold"}),
                None,
            ),
            (
                serde_json::json!({"type":"response.create","model":"test","input":"parallel"}),
                Some(409),
            ),
            (serde_json::json!({"type":"response.cancel"}), Some(499)),
        ] {
            socket
                .send(Message::Text(payload.to_string()))
                .await
                .unwrap();
            let msg = tokio::time::timeout(Duration::from_secs(10), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let event: Value = serde_json::from_slice(&msg.into_data()).unwrap();
            if payload["previous_response_id"] == warm_id {
                assert_eq!(event["error"]["code"], "previous_response_not_found");
                assert_eq!(event["error"]["param"], "previous_response_id");
            }
            if let Some(status) = status {
                assert_eq!(event["status"], status, "{event}");
            } else {
                assert_eq!(event["type"], "response.created");
            }
        }
        assert_eq!(f.counts()[0], before + 3);
        f.state.dynamic.write().await.security.ip_blacklist =
            crate::dynamic_settings::parse_ip_blacklist("127.0.0.1");
        socket
            .send(Message::Text(
                r#"{"type":"response.create","model":"test","input":"blocked"}"#.into(),
            ))
            .await
            .unwrap();
        let blocked = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_slice(&blocked.into_data()).unwrap();
        assert_eq!(event["status"], 403);
        assert_eq!(f.counts()[0], before + 3);
        f.state.dynamic.write().await.security.ip_blacklist.clear();
        if !unified {
            f.state
                .store
                .conn
                .lock()
                .await
                .execute(
                    "UPDATE shares SET owner_email='seller@example.org' WHERE share_id='queue-0'",
                    [],
                )
                .unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"response.create","model":"test","input":"denied"}"#.into(),
                ))
                .await
                .unwrap();
            let msg = tokio::time::timeout(Duration::from_secs(10), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let event: Value = serde_json::from_slice(&msg.into_data()).unwrap();
            assert_eq!(event["type"], "error");
            assert_eq!(event["status"], 403);
            assert_eq!(event["error"]["code"], "share_not_purchased");
            let text = event["error"]["message"].as_str().unwrap();
            assert!(
                text.contains("access")
                    && text.contains("使用权")
                    && text.contains("/share-market/")
            );
        }
        crate::store::share_keys::disable(
            &*f.state.store.conn.lock().await,
            &user.id,
            key.key_id.as_ref().unwrap(),
            Utc::now(),
        )
        .unwrap();
        socket
            .send(Message::Text(
                r#"{"type":"response.create","model":"test","input":"revoked"}"#.into(),
            ))
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_slice(&msg.into_data()).unwrap();
        assert_eq!(event["status"], 401, "{event}");
        assert_eq!(f.counts()[0], before + 3);
        server.abort();
    }
}

#[tokio::test]
async fn unified_key_is_touched_once_and_rechecked_after_selection() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    {
        let conn = f.state.store.conn.lock().await;
        conn.execute_batch("CREATE TEMP TABLE touches(used TEXT); CREATE TEMP TRIGGER key_used AFTER UPDATE OF last_used_at ON user_api_tokens BEGIN INSERT INTO touches VALUES(NEW.last_used_at); END;").unwrap();
    }
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("host", format!("api.{}", f.config.tunnel_domain))
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .header("x-tokenswitch-responses-websocket", "1")
        .body(Body::from(r#"{"model":"test","input":"foo"}"#))
        .unwrap();
    let headers = req.headers().clone();
    let response = user_model_proxy_handler(
        State(f.state.clone()),
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
        req,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        f.state
            .store
            .conn
            .lock()
            .await
            .query_row("SELECT count(*) FROM touches", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let verified =
        authenticate_user_model_request(&f.state, &headers, "127.0.0.1", "/v1/responses", false)
            .await
            .unwrap();
    f.state
        .store
        .reset_default_api_token("owner@example.com")
        .await
        .unwrap();
    let selected = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header(header::HOST, format!("queue-0.{}", f.config.tunnel_domain))
        .header(header::AUTHORIZATION, &headers[header::AUTHORIZATION])
        .extension(verified)
        .body(Body::empty())
        .unwrap();
    let response = proxy_handler(
        State(f.state.clone()),
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
        selected,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()["x-tokenswitch-error-code"],
        "api_key_invalid"
    );
    assert_eq!(f.counts()[0], 1);
}

async fn call_with_key(f: &QueueFixture, host: &str, path: &str, key: Option<&str>) -> Response {
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        req = req.header("x-api-key", key);
    }
    let req = req
        .body(Body::from(r#"{"model":"test","input":"hello"}"#))
        .unwrap();
    let peer = ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345)));
    if host == "api" {
        user_model_proxy_handler(State(f.state.clone()), peer, req).await
    } else {
        proxy_handler(State(f.state.clone()), peer, req).await
    }
}

async fn enable_outage(f: &QueueFixture) -> String {
    use crate::db::params;
    let c = f.state.store.conn.lock().await;
    let now = Utc::now().timestamp_millis();
    c.execute_batch("UPDATE users SET email_verified_at=created_at;
        UPDATE token_market_settings SET enabled=1;
        INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
        total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
        SELECT 'offer',share_id,installation_id,'seller','seller@example.org','codex','codex_oauth',30,5,50,'active',1,1
        FROM shares WHERE share_id='queue-0';
        INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
        provider_user_id,entitlement_id,status,current_daily_usd,period_first_day,created_ms,updated_ms)
        SELECT 'sub','paid',o.id,o.share_id,o.installation_id,u.id,u.email_normalized,'seller','ent','active',30,
        unixepoch()/86400,1,1 FROM share_daily_offers o,users u WHERE u.email_normalized='owner@example.com';").unwrap();
    let (buyer, installation): (String, String) = c
        .query_row(
            "SELECT buyer_user_id,installation_id FROM share_daily_subscriptions WHERE id='sub'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    c.execute("UPDATE installations SET owner_email='owner@example.com',owner_verified_at=created_at WHERE id=?1",params![installation]).unwrap();
    let input = serde_json::from_value(
        serde_json::json!({"limitUsd":3,"revision":0,"acceptPaidThirdParty":true}),
    )
    .unwrap();
    crate::token_market::overflow::configure_tx(
        &c,
        &f.state.store.token_market_keys,
        &buyer,
        "sub",
        None,
        input,
        now,
    )
    .unwrap();
    installation
}

async fn direct_attempt(f: &QueueFixture, key: &str) -> Response {
    let peer = "127.0.0.1:3456".parse().unwrap();
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("host", "queue-0.router.test")
        .header("x-api-key", key)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"fixture-model","input":"fixture"}"#))
        .unwrap();
    BodyContext::attach(&mut req, peer);
    proxy_handler_inner(f.state.clone(), peer, req).await
}

async fn subscription_key(f: &QueueFixture, capped: bool) -> String {
    use crate::store::share_keys::{Rules, create};
    let user = f
        .state
        .store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    create(
        &*f.state.store.conn.lock().await,
        &user.id,
        Rules {
            name: "Codex".into(),
            share_ids: vec!["queue-0".into()],
            daily_limit_picos: capped.then(|| "1000000000000".into()),
            expires_ms: None,
        },
        Utc::now(),
        None,
    )
    .unwrap()
}

#[tokio::test]
async fn capped_keys_cannot_buy_on_a_client_refusal_or_an_exhausted_snapshot() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        "value_quota_exhausted".parse().unwrap(),
    );
    let f =
        QueueFixture::with_primary_headers([true; 6], [StatusCode::FORBIDDEN; 6], headers).await;
    enable_outage(&f).await;
    let capped = subscription_key(&f, true).await;
    let uncapped = subscription_key(&f, false).await;
    for snapshot in [false, true] {
        if snapshot {
            f.state.store.conn.lock().await.execute(
                "INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,received_ms)
                VALUES('sub',unixepoch()/86400,'30000000000000',1,0,1)", []).unwrap();
        }
        for (token, can_buy) in [(&capped, false), (&uncapped, true)] {
            let r = direct_attempt(&f, token).await;
            assert_eq!(r.status(), StatusCode::FORBIDDEN);
            assert_eq!(r.extensions().get::<overflow::Pending>().is_some(), can_buy);
        }
    }
    assert_eq!(f.counts()[0], 2);
}

#[tokio::test]
async fn converted_client_key_follows_its_parent_even_after_a_pause() {
    use crate::{db::params, store::share_keys};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let installation = enable_outage(&f).await;
    let alias = client_connection::share_key(&f.token, &installation, "queue-0", "queue-0");
    let store = &f.state.store;
    let parent = store
        .resolve_user_api_token(&f.token, "share:write")
        .await
        .unwrap()
        .unwrap();
    let id = parent.key_id.unwrap();
    let run = async |sql: &str| store.conn.lock().await.execute_batch(sql).unwrap();
    run("UPDATE shares SET share_status='paused' WHERE share_id='queue-0'").await;
    share_keys::convert(&*store.conn.lock().await, &parent.user_id, &id).unwrap();
    let aliases = async || {
        store
            .conn
            .lock()
            .await
            .query_row("SELECT count(*) FROM share_key_aliases", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(aliases().await, 6);
    run("UPDATE shares SET share_status='active' WHERE share_id='queue-0'").await;
    assert_eq!(direct_attempt(&f, &alias).await.status(), 200);
    {
        let c = store.conn.lock().await;
        c.execute(
            "UPDATE user_api_tokens SET daily_limit_picos='1' WHERE id=?1",
            params![id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO share_key_days VALUES(?1,unixepoch()/86400,1,'1')",
            params![id],
        )
        .unwrap();
    }
    for token in [&alias, &f.token] {
        assert_eq!(direct_attempt(&f, token).await.status(), 429);
    }
    run("UPDATE user_api_tokens SET expires_ms=1").await;
    assert_eq!(direct_attempt(&f, &alias).await.status(), 401);
    run("UPDATE user_api_tokens SET expires_ms=NULL,daily_limit_picos=NULL").await;
    share_keys::disable(&*store.conn.lock().await, &parent.user_id, &id, Utc::now()).unwrap();
    assert_eq!(direct_attempt(&f, &alias).await.status(), 401);
    run("DELETE FROM shares WHERE share_id='queue-5'").await;
    assert_eq!(aliases().await, 5);
    store
        .conn
        .lock()
        .await
        .execute("DELETE FROM user_api_tokens WHERE id=?1", params![id])
        .unwrap();
    assert_eq!(aliases().await, 0);
}

#[tokio::test]
async fn offline_checks_the_same_key_binding_and_acl_before_deferring() {
    let f = QueueFixture::new(
        [false, true, false, false, false, false],
        [StatusCode::OK; 6],
    )
    .await;
    let installation = enable_outage(&f).await;
    let other = f
        .state
        .store
        .legacy_api_token("other@example.com")
        .await
        .unwrap()
        .api_token
        .unwrap();
    let wrong = client_connection::share_key(&f.token, &installation, "queue-1", "queue-0");
    for token in ["invalid", wrong.as_str(), other.as_str()] {
        let r = direct_attempt(&f, token).await;
        let online = call_with_key(&f, "queue-1", "/v1/responses", Some(token)).await;
        assert!(r.status().is_client_error());
        assert!(r.extensions().get::<overflow::Pending>().is_none());
        assert_eq!(r.status(), online.status());
    }
    let right = client_connection::share_key(&f.token, &installation, "queue-0", "queue-0");
    let parent = f
        .state
        .store
        .resolve_user_api_token(&f.token, "share:write")
        .await
        .unwrap()
        .unwrap();
    crate::store::share_keys::convert(
        &*f.state.store.conn.lock().await,
        &parent.user_id,
        parent.key_id.as_ref().unwrap(),
    )
    .unwrap();
    assert!(
        direct_attempt(&f, &right)
            .await
            .extensions()
            .get::<overflow::Pending>()
            .is_some()
    );
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET free_access=1 WHERE share_id='queue-0'",
            [],
        )
        .unwrap();
    let r = direct_attempt(&f, &other).await;
    assert_eq!(r.status(), 503);
    assert!(r.extensions().get::<overflow::Pending>().is_none());
    f.state.store.conn.lock().await.execute("INSERT INTO share_user_blocks(id,share_id,user_id,reason,created_ms)
        SELECT 'block','queue-0',id,'manual',1 FROM users WHERE email_normalized='other@example.com'",[]).unwrap();
    let blocked = direct_attempt(&f, &other).await;
    assert_eq!(
        blocked.headers()["x-tokenswitch-error-code"],
        "share_user_blacklisted"
    );
    assert!(blocked.extensions().get::<overflow::Pending>().is_none());
}

#[tokio::test]
async fn offline_waits_once_then_skips_the_wait_and_prefers_a_live_backup() {
    let f = QueueFixture::new(
        [false, true, false, false, false, false],
        [StatusCode::OK; 6],
    )
    .await;
    enable_outage(&f).await;
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), vec![0, 1, 0, 0, 0, 0]);
    f.state.proxy.remove_route("queue-1").await;
    let r = f.request().await;
    assert_eq!(r.headers()["x-tokenswitch-error-code"], "share_offline");
    assert_eq!(r.status(), 503);
    assert!(r.extensions().get::<overflow::Pending>().is_none());
    assert!(!f.my_quota().await.unwrap().exhausted);
    assert!(f.quota_attempts().await.iter().all(|a| a.reason.is_none()));
    f.state.proxy.declare_known_route("queue-0".into()).await;
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let pending = direct_attempt(&f, &f.token).await;
    assert!(pending.extensions().get::<overflow::Pending>().is_some());
    assert!(start.elapsed() >= ROUTE_RECONNECT_WAIT_TIMEOUT);
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "INSERT INTO share_daily_outages VALUES('queue-0',1,NULL,'share_offline')",
            [],
        )
        .unwrap();
    let immediate = tokio::time::timeout(Duration::from_secs(1), direct_attempt(&f, &f.token))
        .await
        .unwrap();
    assert!(immediate.extensions().get::<overflow::Pending>().is_some());
    tokio::time::resume();
    let peer = "127.0.0.1:3456".parse().unwrap();
    let once = overflow::finish(&f.state, peer, immediate).await;
    assert!(once.extensions().get::<overflow::Pending>().is_none());
    let again = overflow::finish(&f.state, peer, once).await;
    assert_eq!(again.headers()["x-tokenswitch-error-code"], "share_offline");
}

#[tokio::test]
async fn recovered_share_can_probe_after_offline_cooldown_but_not_a_rate_limit() {
    use crate::route_breaker::BreakerOutcome;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let scope = f.target_scope().await;
    let breakers = &f.state.store.route_breakers;
    for _ in 0..3 {
        breakers.record(&scope, "queue-0", None, BreakerOutcome::Offline);
    }
    assert!(breakers.is_open(&scope, "queue-0"));
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
    breakers.record(
        &scope,
        "queue-0",
        None,
        BreakerOutcome::RateLimited {
            retry_after: Some(Duration::from_secs(60)),
            shared: None,
        },
    );
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), vec![1, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn quota_only_consent_continues_offline_once_the_quota_is_gone() {
    let f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    enable_outage(&f).await;
    let capped = subscription_key(&f, true).await;
    let offline = direct_attempt(&f, &capped).await;
    assert_eq!(offline.status(), 403);
    assert!(offline.extensions().get::<overflow::Pending>().is_none());
    let run = async |sql: &str| f.state.store.conn.lock().await.execute_batch(sql).unwrap();
    run("UPDATE share_daily_subscriptions SET overflow_outage=0").await;
    let stopped = direct_attempt(&f, &f.token).await;
    assert_eq!(stopped.status(), 503);
    assert!(stopped.extensions().get::<overflow::Pending>().is_none());
    run(
        "INSERT INTO share_daily_usage(subscription_id,day,used_picos,watermark,final,received_ms)
        VALUES('sub',unixepoch()/86400,'30000000000000',1,0,1)",
    )
    .await;
    let continued = direct_attempt(&f, &f.token).await;
    assert!(continued.extensions().get::<overflow::Pending>().is_some());
    let denied = direct_attempt(&f, &capped).await;
    assert_eq!(denied.status(), 403);
    assert!(denied.extensions().get::<overflow::Pending>().is_none());
}

#[tokio::test]
async fn a_full_daily_key_cannot_create_an_outage_order() {
    let f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    enable_outage(&f).await;
    {
        let c = f.state.store.conn.lock().await;
        c.execute("INSERT INTO token_market_daily SELECT 'key',id,'source','test',unixepoch()/86400,unixepoch()/86400,
            1,1,0,0,0,1,0,0,0,limit_units,0,0,0,0 FROM token_market_keys WHERE id=(SELECT overflow_key_id FROM share_daily_subscriptions WHERE id='sub')",[]).unwrap();
    }
    let r = call_with_key(&f, "queue-0", "/v1/responses", Some(&f.token)).await;
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], "share_offline");
    assert!(!r.headers().contains_key("x-tokenswitch-billing"));
    let c = f.state.store.conn.lock().await;
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM token_market_orders", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn only_a_lost_tunnel_before_headers_defers_and_a_live_route_beats_an_open_outage() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    let installation = enable_outage(&f).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "INSERT INTO share_daily_outages VALUES('queue-0',1,NULL,'share_offline')",
            [],
        )
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.state
        .proxy
        .set_route_with_kind(
            "queue-0".into(),
            listener.local_addr().unwrap().to_string(),
            RouteKind::Share,
            Some(installation),
            None,
            Some("queue-0".into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    let backend = tokio::spawn(async move {
        for bytes in [
            "",
            "",
            "HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nx",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(stream.read(&mut [0; 8192]).await.unwrap() > 0);
            stream.write_all(bytes.as_bytes()).await.unwrap();
        }
    });
    let capped = subscription_key(&f, true).await;
    let denied = direct_attempt(&f, &capped).await;
    assert_eq!(denied.status(), 403);
    assert!(denied.extensions().get::<overflow::Pending>().is_none());
    let lost = direct_attempt(&f, &f.token).await;
    assert!(lost.extensions().get::<overflow::Pending>().is_some());
    assert!(lost.extensions().get::<TunnelFailure>().is_some());
    for _ in 0..2 {
        let r = direct_attempt(&f, &f.token).await;
        assert_eq!(r.status(), 200);
        assert!(r.extensions().get::<overflow::Pending>().is_none());
    }
    backend.await.unwrap();
}

#[tokio::test]
async fn unified_and_share_accept_recent_keys_after_many_failures() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let path = "/v1/responses";
    assert_eq!(f.request().await.status(), StatusCode::OK);
    tokio::time::pause();
    // Missing credentials cannot spend the shared budget.
    for _ in 0..40 {
        assert_eq!(
            call_with_key(&f, "api", path, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    for i in 0..40 {
        let host = if i % 2 == 0 { "api" } else { "queue-0" };
        let response = call_with_key(&f, host, path, Some(&format!("ccrt_wrong_{i}"))).await;
        if i < 20 {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(response.headers()[header::RETRY_AFTER], "3");
            assert_eq!(
                response.headers()["x-tokenswitch-error-code"],
                "api_key_attempts_limited"
            );
        }
    }
    for (host, path) in [
        ("api", "/v1/messages"),
        ("queue-0", "/v1beta/models/test:generateContent"),
    ] {
        let limited = call_with_key(&f, host, path, Some("ccrt_another")).await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        let body = axum::body::to_bytes(limited.into_body(), 4096)
            .await
            .unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["message"], json["error"]["message"]);
        if host == "api" {
            assert_eq!(json["error"]["type"], "rate_limit_error");
        } else {
            assert_eq!(json["error"]["code"], 429);
            assert_eq!(json["error"]["status"], "RESOURCE_EXHAUSTED");
        }
    }
    tokio::time::resume();
    for host in ["api", "queue-0"] {
        let response = call_with_key(&f, host, path, Some(&f.token)).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn gateway_and_share_key_errors_follow_the_protocol_and_preserve_headers() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    assert_eq!(f.request().await.status(), StatusCode::OK);
    let fresh = f
        .state
        .store
        .reset_default_api_token("owner@example.com")
        .await
        .unwrap()
        .api_token;
    for host in ["api", "queue-0"] {
        for path in [
            "/v1/messages",
            "/v1/responses",
            "/v1beta/models/test:generateContent",
        ] {
            for (key, code) in [
                (None, "api_key_missing"),
                (Some("tm_live_fixture"), "api_key_wrong_type"),
                (Some("ccrt_unknown"), "api_key_invalid"),
                (Some(f.token.as_str()), "api_key_revoked"),
            ] {
                let response = call_with_key(&f, host, path, key).await;
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                let h = response.headers();
                assert_eq!(h[header::CONTENT_TYPE], "application/json");
                assert_eq!(h[header::CACHE_CONTROL], "no-store");
                assert!(!h.contains_key(header::WWW_AUTHENTICATE));
                assert_eq!(h["x-share-router-error"], "true");
                assert_eq!(h["x-tokenswitch-error-code"], code);
                assert_eq!(h["x-tokenswitch-error-scope"], "router");
                if host == "api" {
                    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
                } else {
                    assert_eq!(
                        h["x-share-router-error-reason"],
                        if key.is_none() {
                            "missing-router-api-token"
                        } else {
                            "invalid-router-api-token"
                        }
                    );
                }
                let body = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                let json: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(json["code"], code);
                assert_eq!(json["message"], json["error"]["message"]);
                assert!(
                    json["message"]
                        .as_str()
                        .unwrap()
                        .ends_with("http://router.test/account/security/")
                );
                if host == "api" {
                    assert_eq!(json["details"], serde_json::json!({}));
                }
                if path.starts_with("/v1beta/") {
                    assert_eq!(json["error"]["code"], 401);
                    assert_eq!(json["error"]["status"], "UNAUTHENTICATED");
                } else {
                    assert_eq!(json["error"]["type"], "authentication_error");
                    assert_eq!(json["error"]["code"], code);
                    if path == "/v1/messages" {
                        assert_eq!(json["type"], "error");
                    } else {
                        assert_eq!(json["error"].get("param"), Some(&Value::Null));
                    }
                }
            }
        }
        for _ in 0..300 {
            let response = call_with_key(&f, host, "/v1/responses", Some(&f.token)).await;
            assert_eq!(
                response.headers()["x-tokenswitch-error-code"],
                "api_key_revoked"
            );
        }
        let response = call_with_key(&f, host, "/v1/responses", Some(&fresh)).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn model_list_only_names_models_with_an_allowed_target() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let store = &f.state.store;
    let user = store
        .ensure_user_by_email("owner@example.com")
        .await
        .unwrap();
    let routes = (0..2)
        .map(|i| UserModelRouteInput {
            strategy: Default::default(),
            app_type: "codex".into(),
            requested_model: format!("model-{i}"),
            target_share_id: format!("queue-{i}"),
            candidates: vec![],
        })
        .collect();
    store
        .replace_user_model_routing(&f.config, &user.email, 1, routes, &HashSet::new())
        .await
        .unwrap();
    let raw = crate::store::share_keys::create(
        &*store.conn.lock().await,
        &user.id,
        crate::store::share_keys::Rules {
            name: "Codex".into(),
            share_ids: vec!["queue-1".into()],
            daily_limit_picos: None,
            expires_ms: None,
        },
        Utc::now(),
        None,
    )
    .unwrap();
    let request = Request::builder()
        .uri("/v1/models")
        .header("host", format!("api.{}", f.config.tunnel_domain))
        .header("authorization", format!("Bearer {raw}"))
        .body(Body::empty())
        .unwrap();
    let response = user_model_proxy_handler(
        State(f.state.clone()),
        ConnectInfo("127.0.0.1:3456".parse().unwrap()),
        request,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["id"], "model-1");
}

#[tokio::test]
async fn share_keys_filter_before_failover_and_stop_before_overflow() {
    use crate::{db::params, store::share_keys::*};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let principal = f
        .state
        .store
        .resolve_user_api_token(&f.token, "share:invoke")
        .await
        .unwrap()
        .unwrap();
    let user = &principal.user_id;
    let rules = |id: &str| Rules {
        name: "小王".into(),
        share_ids: vec![id.into()],
        daily_limit_picos: Some("1000000000000".into()),
        expires_ms: None,
    };
    let raw = create(
        &*f.state.store.conn.lock().await,
        user,
        rules("queue-1"),
        Utc::now(),
        None,
    )
    .unwrap();
    let key = f
        .state
        .store
        .resolve_user_api_token(&raw, "share:invoke")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(key.scopes, ["share:invoke"]);
    let id = key.key_id.as_deref().unwrap();
    let call = async |host: &str| call_with_key(&f, host, "/v1/responses", Some(&raw)).await;
    let denied = call("queue-0").await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        denied.headers()["x-tokenswitch-error-code"],
        "api_key_share_restricted"
    );
    assert_eq!(call("queue-1").await.status(), StatusCode::OK);
    assert_eq!(call("api").await.status(), StatusCode::OK);
    assert_eq!(f.counts(), vec![0, 2, 0, 0, 0, 0]);
    let now = Utc::now();
    let day = now.timestamp() / 86400;
    {
        let c = f.state.store.conn.lock().await;
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM share_key_requests WHERE key_id=?1",
                params![id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        edit(&c, user, id, rules("other"), now).unwrap();
    }
    assert_eq!(call("api").await.status(), StatusCode::FORBIDDEN);
    {
        let c = f.state.store.conn.lock().await;
        edit(&c, user, id, rules("queue-1"), now).unwrap();
        c.execute(
            "INSERT INTO share_key_days VALUES(?1,?2,1,'1000000000000')",
            params![id, day],
        )
        .unwrap();
    }
    for host in ["queue-1", "api"] {
        let limited = call(host).await;
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(limited.headers()["x-should-retry"], "false");
        assert!(!limited.headers().contains_key(header::RETRY_AFTER));
        assert!(limited.extensions().get::<overflow::Pending>().is_none());
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(limited.into_body(), 8192)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["details"]["resetAtMs"], (day + 1) * 86_400_000);
    }
    assert_eq!(f.request().await.status(), StatusCode::OK);
    disable(&*f.state.store.conn.lock().await, user, id, now).unwrap();
    assert_eq!(call("api").await.status(), StatusCode::UNAUTHORIZED);
    convert(
        &*f.state.store.conn.lock().await,
        user,
        principal.key_id.as_ref().unwrap(),
    )
    .unwrap();
    assert_eq!(f.request().await.status(), StatusCode::OK);
    assert!(
        f.state
            .store
            .resolve_user_api_token(&f.token, "share:write")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn share_only_keys_never_delegate_client_or_market_access() {
    use crate::store::share_keys::*;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let email = "owner@example.com";
    let user = f.state.store.ensure_user_by_email(email).await.unwrap();
    let raw = create(
        &*f.state.store.conn.lock().await,
        &user.id,
        Rules {
            name: "Codex".into(),
            share_ids: vec![],
            daily_limit_picos: None,
            expires_ms: None,
        },
        Utc::now(),
        None,
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {raw}").parse().unwrap(),
    );
    for path in [
        "/web-api/invoke/get_providers",
        "/web-api/invoke/update_provider",
        "/web-api/settings",
    ] {
        assert!(
            resolve_client_web_bearer(
                &f.state,
                &headers,
                email,
                client_web_required_api_token_scope(path),
                None
            )
            .await
            .is_err()
        );
    }
    for scope in [
        "share:read",
        "share:write",
        "market:access:read",
        "market:access:write",
        "market:billing:settlement",
    ] {
        assert!(
            f.state
                .store
                .resolve_user_api_token(&raw, scope)
                .await
                .is_err()
        );
    }
    let app = crate::api::router(f.state.clone());
    // Debug builds sign unknown callers in on /v1/me/shares; its scope is checked above.
    for path in [
        "/v1/me/share-keys",
        "/v1/market-access/dashboard",
        "/v1/market-wallet/transfers",
        "/v1/token-market/me/keys",
    ] {
        let req = Request::builder()
            .uri(path)
            .header("host", "router.test")
            .header(header::AUTHORIZATION, &headers[header::AUTHORIZATION])
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234))))
            .body(Body::empty())
            .unwrap();
        let result = tower::ServiceExt::oneshot(app.clone(), req).await.unwrap();
        assert_eq!(result.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}
