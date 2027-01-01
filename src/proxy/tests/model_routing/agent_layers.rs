//! Fingerprint routing on the unified entry point.
use super::*;
use crate::models::UserModelRoutingAgentLayerInput;

impl QueueFixture {
    /// Default layer `*` → queue-1, Codex layer `*` → queue-0, pi layer `*` →
    /// queue-2, Grok layer only an exact `grok-only` → queue-3. CodeBuddy and WorkBuddy use queues 4 and 5.
    async fn with_agent_layers() -> Self {
        let f = Self::new([true; 6], [StatusCode::OK; 6]).await;
        let wildcard = |target: &str| UserModelRouteInput {
            strategy: Default::default(),
            app_type: "codex".into(),
            requested_model: "*".into(),
            target_share_id: target.into(),
            candidates: Vec::new(),
        };
        let layer = |agent_key: &str, routes| UserModelRoutingAgentLayerInput {
            agent_key: agent_key.into(),
            routes,
        };
        f.state
            .store
            .replace_user_model_routing_layers(
                &f.config,
                "owner@example.com",
                1,
                vec![wildcard("queue-1")],
                Some(vec![
                    layer("codex", vec![wildcard("queue-0")]),
                    layer("pi", vec![wildcard("queue-2")]),
                    layer("codebuddy", vec![wildcard("queue-4")]),
                    layer("workbuddy", vec![wildcard("queue-5")]),
                    layer(
                        "grok",
                        vec![UserModelRouteInput {
                            strategy: Default::default(),
                            requested_model: "grok-only".into(),
                            ..wildcard("queue-3")
                        }],
                    ),
                ]),
                &HashSet::new(),
            )
            .await
            .unwrap();
        f
    }

    pub(super) async fn send_with_headers(&self, uri: &str, extra: &[(&str, &str)]) -> Response {
        let mut builder = Request::builder()
            .method("POST")
            .uri(uri)
            .header("host", format!("api.{}", self.config.tunnel_domain))
            .header("authorization", format!("Bearer {}", self.token))
            .header("content-type", "application/json");
        for (name, value) in extra {
            builder = builder.header(*name, *value);
        }
        user_model_proxy_handler(
            State(self.state.clone()),
            ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345)),
            builder
                .body(Body::from(r#"{"model":"fixture-model","input":"fixture"}"#))
                .unwrap(),
        )
        .await
    }

    pub(super) fn take_seen(&self) -> Vec<(usize, String, bool)> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

pub(super) async fn error_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 16384)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn retired_declarations_cannot_select_a_layer_or_reach_a_share() {
    let f = QueueFixture::with_agent_layers().await;
    let path = "/v1/responses";
    let res = f.send_with_headers("/agent/codex/v1/responses", &[]).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(f.take_seen().is_empty());
    for key in ["codex", "unknown"] {
        let res = f
            .send_with_headers(path, &[("x-tokenswitch-agent", key)])
            .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(f.take_seen(), vec![(1, path.into(), false)]);
    }
    let res = f
        .send_with_headers(
            "/v1/responses?trace=1",
            &[
                ("originator", "codex_cli_rs"),
                (
                    "user-agent",
                    "codex_cli_rs/0.172.0 (Ubuntu 24.4.0; x86_64) xterm-256color",
                ),
                ("x-tokenswitch-agent", "pi"),
            ],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        f.take_seen(),
        vec![(0, "/v1/responses?trace=1".into(), false)]
    );
}

/// A pi CLI pointed straight at `<entry>/v1` carries no declaration; its
/// fingerprint picks the pi layer under the default `route` detection mode.
/// Headers as sent by pi 1.7.0 on Bun (openai SDK 7.59.0), captured locally
/// against a loopback listener on 2026-11-30.
#[tokio::test]
async fn pi_fingerprint_routes_to_the_pi_layer_by_default() {
    let f = QueueFixture::with_agent_layers().await;
    assert_eq!(
        f.state.store.agent_detect.mode(),
        crate::agent_detect::policy::DetectionMode::Route
    );
    let response = f
        .send_with_headers(
            "/v1/chat/completions",
            &[
                ("user-agent", "pi/1.7.0 (linux; bun/1.4.4; x64)"),
                ("x-stainless-lang", "js"),
                ("x-stainless-runtime", "node"),
                ("x-stainless-package-version", "7.59.0"),
            ],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        f.take_seen(),
        vec![(2, "/v1/chat/completions".to_string(), false)]
    );
}

#[tokio::test]
async fn agent_layer_with_rules_never_falls_back_to_the_default_layer() {
    let f = QueueFixture::with_agent_layers().await;
    // Grok has a codex rule, just not for this model: the default `*` is not
    // consulted.
    let (status, json) = error_json(
        f.send_with_headers(
            "/v1/responses",
            &[
                ("x-grok-client-identifier", "grok-shell"),
                ("user-agent", "grok-shell/0.1.0 (linux; x86_64)"),
            ],
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], "user_model_route_not_configured");
    assert_eq!(json["details"]["agentKey"], "grok");
    assert_eq!(json["details"]["strict"], true);
    assert_eq!(json["details"]["appType"], "codex");
    assert_eq!(json["details"]["requestedModel"], "fixture-model");
    assert_eq!(f.counts(), vec![0; 6]);
    check_opencode_rules(&f).await;
}

fn check_opencode_rules(f: &QueueFixture) -> futures_util::future::BoxFuture<'_, ()> {
    use crate::agent_detect::policy::DetectionMode;
    Box::pin(async move {
        // OpenCode 1.4.0，官方发布包，本机实测，2026-12-29（@ai-sdk/openai）。
        let path = "/v1/responses";
        let ua = (
            "user-agent",
            "opencode/1.4.0 ai-sdk/provider-utils/4.0.21 runtime/bun/1.3.11",
        );
        let session = ("x-session-affinity", "affinity-placeholder");
        let store = &f.state.store;
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE installations SET client_activated_at=created_at",
                [],
            )
            .unwrap();
        let url = format!("{}/gateway/?protocol=codex", f.config.web_origin());
        // No OpenCode rules yet. The default wildcard still applies.
        assert_eq!(
            f.send_with_headers(path, &[ua, session]).await.status(),
            200
        );
        assert_eq!(f.take_seen(), [(1, path.into(), false)]);
        f.save_rules(2, vec![]).await;
        let (status, doc) = error_json(
            f.send_with_headers(path, &[ua, session, ("accept-language", "zh-CN")])
                .await,
        )
        .await;
        assert_eq!(status, 404);
        assert_eq!(doc["details"]["strict"], false);
        assert_eq!(doc["details"]["url"], url);
        assert_eq!(
            doc["message"],
            format!("没有匹配的规则。你有 6 份可用的 Share，请到统一网关配置规则：{url}")
        );

        store
            .replace_user_model_routing_layers(
                &f.config,
                "owner@example.com",
                3,
                vec![UserModelRouteInput {
                    target_share_id: "queue-1".into(),
                    ..quota::rule("*", false)
                }],
                Some(vec![UserModelRoutingAgentLayerInput {
                    agent_key: "opencode".into(),
                    routes: vec![quota::rule("other-model", false)],
                }]),
                &HashSet::new(),
            )
            .await
            .unwrap();
        let url = format!("{url}&tool=opencode");
        for (lang, message) in [
            (
                "zh-CN",
                format!(
                    "OpenCode 有单独的规则，但没有包含这个模型。请到统一网关加上，或改为沿用默认规则：{url}"
                ),
            ),
            (
                "en-US",
                format!(
                    "OpenCode has its own rules, but they don't cover this model. Add it in the gateway or switch to the default rules. {url}"
                ),
            ),
        ] {
            let (status, doc) = error_json(
                f.send_with_headers(path, &[ua, session, ("accept-language", lang)])
                    .await,
            )
            .await;
            assert_eq!(status, 404);
            assert_eq!(doc["code"], "user_model_route_not_configured");
            assert_eq!(
                doc["details"],
                serde_json::json!({
                    "appType":"codex", "agentKey":"opencode", "strict":true, "requestedModel":"fixture-model",
                    "eligibleShares":6, "url":url
                })
            );
            assert_eq!(doc["message"], message);
            assert_eq!(doc["error"]["message"], message);
        }
        assert!(f.take_seen().is_empty());
        for mode in [DetectionMode::Observe, DetectionMode::Off] {
            let mut policy = store.agent_detect.policy();
            policy.mode = mode;
            policy.version += 1;
            store.agent_detect.install(policy);
            assert_eq!(
                f.send_with_headers(path, &[ua, session]).await.status(),
                200
            );
            assert_eq!(f.take_seen(), [(1, path.into(), false)]);
        }
    })
}

/// Chat fingerprints observed with CodeBuddy CLI 2.191.3 and WorkBuddy 5.13.1.
/// Exercise catalog lookup, inference, retired header rejection and the test curl.
#[tokio::test]
async fn buddy_agent_layers_route_catalog_and_chat_to_the_same_share() {
    use crate::agent_detect::AgentKey;
    let f = QueueFixture::with_agent_layers().await;
    let chat = "/v1/chat/completions";
    for (agent, ua, index) in [
        (AgentKey::CodeBuddy, "CLI/2.191.3 CodeBuddy/2.191.3", 4),
        (
            AgentKey::WorkBuddy,
            "WorkBuddy/5.13.1 WorkBuddy/5.13.1 CLI/2.185.0",
            5,
        ),
    ] {
        let response = f.send_with_headers(chat, &[("user-agent", ua)]).await;
        assert_eq!(response.status(), StatusCode::OK);
        let request = Request::builder()
            .uri("/v1/models")
            .header("host", format!("api.{}", f.config.tunnel_domain))
            .header("authorization", format!("Bearer {}", f.token))
            .header("user-agent", ua)
            .body(Body::empty())
            .unwrap();
        let response = user_model_proxy_handler(
            State(f.state.clone()),
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
            request,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            f.take_seen(),
            vec![
                (index, chat.into(), false),
                (index, "/v1/models".into(), false)
            ]
        );
        let probe = build_user_model_route_test_probe("codex", "fixture-model")
            .unwrap()
            .for_agent(Some(agent));
        assert_eq!(probe.path, chat);
        assert!(probe.body.contains("messages"));
        assert!(
            unified_model_test_curl("https://example.test/", &probe)
                .contains(&format!("https://example.test{chat}"))
        );
    }
    let ua = ("user-agent", "CLI/2.191.3 CodeBuddy/2.191.3");
    let other = ("x-tokenswitch-agent", "workbuddy");
    f.send_with_headers(chat, &[ua, other]).await;
    f.send_with_headers(chat, &[("user-agent", "CLI/2.191.3")])
        .await;
    assert_eq!(
        f.take_seen(),
        vec![(4, chat.into(), false), (1, chat.into(), false)]
    );
}

/// FreeHand 0.1.5 OpenAI-compatible calls
/// (`clients/freehand@f0e2395f46d0:src/freehand/runtime/providers.py:328-339,1038-1047`,
/// `src/freehand/runtime/auth.py:122-123`) pick the FreeHand layer; a bare or
/// foreign UA stays on the default layer.
#[tokio::test]
async fn freehand_agent_layer_routes_openai_compatible_calls() {
    use crate::agent_detect::AgentKey;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let wildcard = |target: &str| UserModelRouteInput {
        strategy: Default::default(),
        app_type: "codex".into(),
        requested_model: "*".into(),
        target_share_id: target.into(),
        candidates: Vec::new(),
    };
    f.state
        .store
        .replace_user_model_routing_layers(
            &f.config,
            "owner@example.com",
            1,
            vec![wildcard("queue-1")],
            Some(vec![UserModelRoutingAgentLayerInput {
                agent_key: "freehand".into(),
                routes: vec![wildcard("queue-3")],
            }]),
            &HashSet::new(),
        )
        .await
        .unwrap();
    let ua = ("user-agent", "freehand/0.1.5");
    let session = ("session_id", "3f2a8c1e-5b7d-4e9a-8c21-6d4f0b9a7e13");
    for (path, extra) in [
        ("/v1/responses", vec![ua, session]),
        ("/v1/chat/completions", vec![ua]),
        ("/v1/responses", vec![("user-agent", "freehand")]),
    ] {
        let response = f.send_with_headers(path, &extra).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let request = Request::builder()
        .uri("/v1/models")
        .header("host", format!("api.{}", f.config.tunnel_domain))
        .header("authorization", format!("Bearer {}", f.token))
        .header("accept", "application/json")
        .header("user-agent", "freehand")
        .body(Body::empty())
        .unwrap();
    let response = user_model_proxy_handler(
        State(f.state.clone()),
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
        request,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        f.take_seen(),
        vec![
            (3, "/v1/responses".into(), false),
            (3, "/v1/chat/completions".into(), false),
            (1, "/v1/responses".into(), false),
            (3, "/v1/models".into(), false),
        ]
    );
    // FreeHand speaks Responses by default, so the route test keeps that probe.
    let probe = build_user_model_route_test_probe("codex", "fixture-model")
        .unwrap()
        .for_agent(Some(AgentKey::FreeHand));
    assert_eq!(probe.path, "/v1/responses");
    assert!(
        unified_model_test_curl("https://example.test/", &probe)
            .contains("https://example.test/v1/responses")
    );
}
