use super::*;
use agent_layers::error_json;

const OWNER: &str = "owner@example.com";
const UNSUPPORTED: &str = "user_model_route_path_unsupported";

#[test]
fn only_one_unambiguous_base_path_correction_is_allowed() {
    for (path, expected) in [
        ("//v1//v1///messages", "/v1/messages"),
        ("///chat/completions", "/v1/chat/completions"),
        ("/v1//messages/count_tokens", "/v1/messages/count_tokens"),
        ("/models", "/v1/models"),
        ("/models/a%2Fb//C", "/v1/models/a%2Fb//C"),
        ("/v1/v1/models//m", "/v1/models//m"),
        (
            "/models/a//b%2fc:countTokens",
            "/v1beta/models/a//b%2fc:countTokens",
        ),
        (
            "/v1//v1beta//models/m:embedContent",
            "/v1beta/models/m:embedContent",
        ),
        (
            "/v1beta/v1beta/models/m:batchEmbedContents",
            "/v1beta/models/m:batchEmbedContents",
        ),
        (
            "//gemini//v1//models/m:generateContent",
            "/gemini/v1/models/m:generateContent",
        ),
        ("/gemini/v1beta///models/m", "/gemini/v1beta/models/m"),
    ] {
        assert_eq!(
            base_path::corrected(path).as_deref(),
            Some(expected),
            "{path}"
        );
        assert_eq!(base_path::corrected(expected), None, "{expected}");
    }
    for path in [
        "/v1/messages",
        "/v1/responses",
        "/v1/models/a//b",
        "/v1/models/m:generateContent",
        "/v1beta/models/m:streamGenerateContent",
        "/v1/healthz",
        "/healthz",
        "/v1/v1/healthz",
        "/V1/messages",
        "/Messages",
        "/v1/v1/v1/messages",
        "/v1beta/v1/models/m",
        "/v1/v1beta/v1beta/models/m:generateContent",
        "/models/m:unknown",
        "/models/m%3Aunknown",
        "/models/:countTokens",
        "/v1/responses/compact",
        "/embeddings",
        "/v1/v1/embeddings",
        "/completions",
        "/v1/v1/completions",
        "/images/edits",
        "/audio/transcriptions",
        "/v1/messages/v1/messages",
        "/anthropic/v1/messages",
        "/openai/responses",
        "/codex/responses",
        "/gemini/models/m:generateContent",
        "/share-api/context",
        "/",
    ] {
        assert_eq!(base_path::corrected(path), None, "{path}");
    }
}

#[tokio::test]
async fn messages_reach_the_share_with_one_version_and_one_separator() {
    let f = token_counts::fixture(200).await;
    for path in [
        "/v1/v1/messages",
        "/messages",
        "//v1/messages",
        "/v1//messages",
    ] {
        assert_eq!(f.send_with_headers(path, &[]).await.status(), 200, "{path}");
        assert_eq!(f.take_seen(), [(0, "/v1/messages".into(), false)]);
    }
}

#[tokio::test]
async fn openai_requests_reach_the_standard_share_endpoints() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for (path, expected) in [
        ("/responses", "/v1/responses"),
        ("/v1/v1/responses", "/v1/responses"),
        ("/chat/completions", "/v1/chat/completions"),
        ("/images/generations", "/v1/images/generations"),
    ] {
        assert_eq!(f.send_with_headers(path, &[]).await.status(), 200, "{path}");
        assert_eq!(f.take_seen(), [(0, expected.into(), false)]);
    }
}

#[tokio::test]
async fn model_lists_keep_the_protocol_selected_by_headers() {
    let f = token_counts::fixture(200).await;
    f.save_rules(
        2,
        vec![
            quota::rule("responses-model", false),
            UserModelRouteInput {
                app_type: "claude".into(),
                ..quota::rule("messages-model", false)
            },
        ],
    )
    .await;
    for (anthropic, model) in [(false, "responses-model"), (true, "messages-model")] {
        let mut standard = None;
        for path in ["/v1/models", "/models", "/v1/v1/models"] {
            let mut req = Request::builder()
                .uri(path)
                .header(header::HOST, format!("api.{}", f.config.tunnel_domain))
                .header(header::AUTHORIZATION, format!("Bearer {}", f.token));
            if anthropic {
                req = req.header("anthropic-version", "2023-06-01");
            }
            let res = user_model_proxy_handler(
                State(f.state.clone()),
                ConnectInfo(SocketAddr::from((Ipv4Addr::LOCALHOST, 12345))),
                req.body(Body::empty()).unwrap(),
            )
            .await;
            let (status, doc) = error_json(res).await;
            assert_eq!(status, 200, "{path}");
            assert_eq!(doc["data"][0]["id"], model);
            if let Some(expected) = &standard {
                assert_eq!(&doc, expected, "{path}");
            } else {
                standard = Some(doc);
            }
        }
    }
}

#[tokio::test]
async fn unsupported_paths_never_reach_a_share() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for path in [
        "/v1/embeddings",
        "/embeddings",
        "/v1/v1/embeddings",
        "/v1/completions",
        "/completions",
        "/v1/v1/completions",
        "/v1/responses/compact",
        "/v1/audio/transcriptions",
        "/v1/images/edits",
        "/anthropic/v1/messages",
        "/openai/v1/responses",
        "/codex/v1/responses",
        "/v1/v1/v1/messages",
        "/v1/messages/v1/messages",
        "/share-api/context",
        "/",
    ] {
        let (status, doc) = error_json(f.send_with_headers(path, &[]).await).await;
        assert_eq!(status, 404, "{path}");
        assert_eq!(doc["code"], UNSUPPORTED);
        assert_eq!(doc["details"]["path"], path);
    }
    assert_eq!(f.counts(), [0; 6]);
}

#[tokio::test]
async fn unsupported_path_hint_uses_the_configured_entry_and_only_the_first_80_characters() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let entry = f.config.tunnel_url("api");
    for path in [
        "/v1/audio/transcriptions".to_owned(),
        format!("/{}", "x".repeat(90)),
    ] {
        let shown: String = path.chars().take(80).collect();
        let en = format!(
            "The gateway has no address {shown}. Set your tool's base URL to {entry}, or {entry}/v1 if the tool doesn't add /v1 itself."
        );
        let zh = format!(
            "网关没有 {shown} 这个地址。工具里的地址填 {entry}，工具不会自己加 /v1 的，填 {entry}/v1"
        );
        for (lang, message) in [
            (Some("zh-CN"), zh.clone()),
            (Some("en-US"), en.clone()),
            (None, format!("{en} {zh}")),
        ] {
            let headers: Vec<_> = lang.map(|s| ("accept-language", s)).into_iter().collect();
            let res = f
                .send_with_headers(&format!("{path}?key=private"), &headers)
                .await;
            let (status, doc) = error_json(res).await;
            assert_eq!(status, 404);
            assert_eq!(doc["code"], UNSUPPORTED);
            assert_eq!(doc["details"]["path"], path);
            assert_eq!(doc["message"], message);
            assert_eq!(doc["error"]["message"], message);
            assert!(!doc.to_string().contains("private"));
        }
    }
    assert!(f.take_seen().is_empty());
}

#[tokio::test]
async fn only_supported_calls_create_one_traffic_event_each() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for (path, status, count) in [
        ("/v1/responses", 200, 1),
        ("/v1/v1/responses", 200, 2),
        ("/responses", 200, 3),
        ("/v1/responses/compact", 404, 3),
    ] {
        let response = f.send_with_headers(path, &[]).await;
        assert_eq!(response.status(), status, "{path}");
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let events = f
            .state
            .store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap()
            .events;
        assert_eq!(events.len(), count, "{path}");
        for event in events {
            assert_eq!(event.status_code, Some(200));
            assert_eq!(event.target_share_id.as_deref(), Some("queue-0"));
            assert_eq!(event.attempts.len(), 1);
        }
    }
}

#[tokio::test]
async fn direct_share_keeps_its_original_path_checks() {
    let f = token_counts::fixture(200).await;
    for (path, status) in [
        ("/messages", 404),
        ("/v1/v1/messages", 403),
        ("/v1/embeddings", 403),
    ] {
        let res = call_with_key(&f, "queue-0", path, Some(&f.token)).await;
        assert_eq!(res.status(), status, "{path}");
    }
    assert_eq!(f.counts(), [0; 6]);
    // A direct Share still passes completions to its Client.
    let path = "/v1/completions";
    f.primary_status.store(404, AtomicOrdering::SeqCst);
    let res = call_with_key(&f, "queue-0", path, Some(&f.token)).await;
    assert_eq!(res.status(), 404);
    assert_eq!(f.take_seen(), [(0, path.into(), false)]);
}

#[tokio::test]
async fn token_counts_can_retry_without_moving_the_conversation() {
    let f = token_counts::fixture(200).await;
    for (session, path) in [
        ("one", "/messages/count_tokens"),
        ("two", "/v1/v1/messages/count_tokens"),
    ] {
        assert_eq!(f.reached("/v1/messages", session).await, [0]);
        f.primary_status.store(500, AtomicOrdering::SeqCst);
        assert_eq!(f.reached(path, session).await, [0, 1]);
        for (_, forwarded, _) in f.take_seen() {
            assert_eq!(forwarded, "/v1/messages/count_tokens");
        }
        let traffic = f
            .state
            .store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap();
        assert!(traffic.events.last().unwrap().token_count);
        f.primary_status.store(200, AtomicOrdering::SeqCst);
        assert_eq!(f.reached("/v1/messages", session).await, [0]);
    }
}

#[tokio::test]
async fn gemini_keeps_the_raw_model_and_query() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    long_answers::protocols(&f).await;
    f.save_rules(
        1,
        vec![UserModelRouteInput {
            app_type: "gemini".into(),
            ..quota::rule("*", false)
        }],
    )
    .await;
    for (prefix, resource) in [
        ("/v1beta/v1beta", "m:streamGenerateContent?alt=sse"),
        ("/v1/v1beta", "m:streamGenerateContent?alt=sse"),
        ("", "m:generateContent"),
        ("", "a%2Fb//c%2dd:generateContent?x=a%2fb&x=b+c&empty="),
    ] {
        let path = format!("{prefix}/models/{resource}");
        assert_eq!(
            f.send_with_headers(&path, &[]).await.status(),
            200,
            "{path}"
        );
        assert_eq!(
            f.take_seen(),
            [(0, format!("/v1beta/models/{resource}"), false)]
        );
    }
}

/// The whole detection, not just the Agent, for every recorded fingerprint.
#[test]
fn every_recorded_fingerprint_is_detected_the_same_after_a_correction() {
    use crate::agent_detect::{detect_agent_with, path_template};
    #[derive(serde::Deserialize)]
    struct Case {
        path: String,
        headers: Vec<(String, String)>,
    }
    let detect = |path: &str, headers: &HeaderMap| {
        let app = unified_model_list_app(path, headers)
            .map(str::to_owned)
            .or_else(|| infer_user_model_request_app(path));
        let found = detect_agent_with(app.as_deref(), &path_template(path), headers, true);
        (app, found)
    };
    let mut dirs =
        vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent_detect")];
    let mut agents = HashSet::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                dirs.push(file);
                continue;
            }
            let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            for case in cases {
                let mut headers = HeaderMap::new();
                for (k, v) in &case.headers {
                    headers.append(
                        axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                        HeaderValue::from_str(v).unwrap(),
                    );
                }
                let expected = detect(&case.path, &headers);
                agents.insert(expected.1.agent.map(|agent| agent.as_str()));
                let (path, query) = case.path.split_once('?').unwrap_or((&case.path, ""));
                let mut wrong = vec![format!("/{path}"), format!("/v1{path}")];
                // A bare Gemini list is read as `/v1/models`: nothing in it says otherwise.
                if path != "/v1beta/models" {
                    let bare = path
                        .strip_prefix("/v1beta")
                        .or(path.strip_prefix("/v1"))
                        .unwrap();
                    wrong.push(bare.to_owned());
                }
                for wrong in wrong {
                    // One case uses `/v1/embeddings`, which the gateway does not serve.
                    let Some(app) = &expected.0 else {
                        assert_eq!(base_path::corrected(&wrong), None, "{wrong}");
                        continue;
                    };
                    let fixed = base_path::corrected(&wrong).unwrap();
                    assert_eq!(fixed, path, "{app} {wrong}");
                    let actual = detect(&format!("{fixed}?{query}"), &headers);
                    assert_eq!(actual, expected, "{} {wrong}", file.display());
                }
            }
        }
    }
    assert!(agents.contains(&None) && agents.len() > 6, "{agents:?}");
}

#[tokio::test]
async fn native_fingerprints_keep_the_same_agent_and_layer() {
    use crate::models::UserModelRoutingAgentLayerInput;
    #[derive(serde::Deserialize)]
    struct Case {
        path: String,
        headers: Vec<(String, String)>,
        expected: Value,
    }

    let f = token_counts::fixture(200).await;
    f.state.store.conn.lock().await.execute_batch(
        "UPDATE shares SET enabled_gemini=1 WHERE share_id IN ('queue-0','queue-1');
         INSERT INTO share_bindings(share_id,app_type,provider_id,gemini_profile_id,gemini_driver_id)
         SELECT share_id,'gemini','fixture-provider','gemini.google_api_key','http.gemini_native'
         FROM shares WHERE share_id IN ('queue-0','queue-1');"
    ).unwrap();
    let rule = |app: &str, share: &str| UserModelRouteInput {
        app_type: app.into(),
        target_share_id: share.into(),
        ..quota::rule("*", false)
    };
    let apps = ["claude", "codex", "gemini"];
    let layer = |agent: &str, apps: &[&str]| UserModelRoutingAgentLayerInput {
        agent_key: agent.into(),
        routes: apps.iter().map(|app| rule(app, "queue-0")).collect(),
    };
    f.state
        .store
        .replace_user_model_routing_layers(
            &f.config,
            OWNER,
            2,
            apps.map(|app| rule(app, "queue-1")).into(),
            Some(vec![
                layer("claude-code", &["claude"]),
                layer("codex", &["codex"]),
                layer("pi", &["claude", "gemini"]),
                layer("opencode", &apps),
            ]),
            &HashSet::new(),
        )
        .await
        .unwrap();

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent_detect");
    for (file, index) in [
        ("claude-code/2.1.329.json", 0),
        ("codex/0.172.0.json", 0),
        ("pi/1.7.0.json", 0),
        ("pi/1.7.0.json", 6),
        ("opencode/1.4.0.json", 0),
        ("opencode/1.18.30.json", 1),
        ("opencode/1.19.6.json", 0),
        ("opencode/1.19.6.json", 1),
        ("opencode/1.19.6.json", 2),
        ("opencode/1.19.6.json", 3),
        ("opencode/1.19.6.json", 4),
        ("opencode/2.7.0.json", 1),
        ("negative/2026-11-30.json", 0),
        ("negative/2026-11-30.json", 3),
    ] {
        let cases: Vec<Case> =
            serde_json::from_slice(&std::fs::read(root.join(file)).unwrap()).unwrap();
        let case = &cases[index];
        let headers: Vec<_> = case
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let agent = case.expected["agent"].as_str();
        let (layer, target) = if agent.is_some() {
            ("agent", 0)
        } else {
            ("default", 1)
        };
        for path in [
            case.path.as_str(),
            case.path
                .strip_prefix("/v1beta")
                .or_else(|| case.path.strip_prefix("/v1"))
                .unwrap(),
            &format!("/v1{}", case.path),
        ] {
            let res = f.send_with_headers(path, &headers).await;
            assert_eq!(res.status(), 200, "{file}#{index} {path}");
            axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
            assert_eq!(f.take_seen(), [(target, case.path.clone(), false)]);
            let traffic = f
                .state
                .store
                .get_user_model_routing_traffic(OWNER, None, None)
                .await
                .unwrap();
            let found = &traffic.events.last().unwrap().agent;
            assert_eq!(found.agent_key.map(|key| key.as_str()), agent);
            assert_eq!(found.variant.as_deref(), case.expected["variant"].as_str());
            assert_eq!(found.conflict, case.expected["conflict"] == true);
            assert_eq!(found.matched_layer, Some(layer));
        }
    }
}

#[tokio::test]
async fn messages_still_stream_and_long_responses_still_send_keepalives() {
    let sse = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    let f = QueueFixture::with_responses([true; 6], [StatusCode::OK; 6], headers, sse, None).await;
    long_answers::protocols(&f).await;
    f.save_rules(
        1,
        vec![UserModelRouteInput {
            app_type: "claude".into(),
            ..quota::rule("*", false)
        }],
    )
    .await;
    for path in ["/v1/messages", "/v1/v1/messages"] {
        let body = Body::from(r#"{"model":"fixture-model","stream":true}"#);
        let r = f.post_json(path, None, body).await;
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "text/event-stream");
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            sse
        );
    }

    let reply = r#"{"output":"done"}"#;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let f =
        QueueFixture::with_responses([true; 6], [StatusCode::OK; 6], headers, reply, None).await;
    for path in ["/v1/responses", "/responses"] {
        let hold = f.primary_headers_gate.write().await;
        let body = Body::from(r#"{"model":"fixture-model","input":"fixture","stream":false}"#);
        let r = long_answers::commit(&f, 0, f.post_json(path, None, body)).await;
        drop(hold);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            reply
        );
    }
}

#[tokio::test]
async fn responses_websocket_upgrades_and_dispatches_on_the_standard_path() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let handshake = responses::endpoint(&mut f, true).await;
    for path in ["/v1/v1/responses", "/responses"] {
        let mut req = handshake.clone();
        let mut uri = req.uri().clone().into_parts();
        uri.path_and_query = Some(path.parse().unwrap());
        *req.uri_mut() = axum::http::Uri::from_parts(uri).unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        responses::complete(&mut ws).await;
        assert_eq!(f.take_seen(), [(0, "/v1/responses".into(), false)]);
        ws.close(None).await.unwrap();
    }
}

#[tokio::test]
async fn key_errors_match_the_standard_messages_endpoint() {
    use crate::store::share_keys;
    let f = token_counts::fixture(200).await;
    let store = &f.state.store;
    let user = store.ensure_user_by_email(OWNER).await.unwrap();
    let restricted = share_keys::create(
        &*store.conn.lock().await,
        &user.id,
        share_keys::Rules {
            name: "Other Share".into(),
            share_ids: vec!["queue-2".into()],
            daily_limit_picos: None,
            expires_ms: None,
        },
        Utc::now(),
        None,
    )
    .unwrap();
    for (key, status) in [
        (None, 401),
        (Some("ccrt_unknown"), 401),
        (Some(restricted.as_str()), 403),
    ] {
        let standard = error_json(call_with_key(&f, "api", "/v1/messages", key).await).await;
        assert_eq!(standard.0, status);
        for path in ["/messages", "/v1/v1/messages"] {
            let actual = error_json(call_with_key(&f, "api", path, key).await).await;
            assert_eq!(actual, standard, "{path}");
        }
    }
    assert_eq!(f.counts(), [0; 6]);
}
