use super::*;
use axum::{
    Json,
    routing::{get, post},
};
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "set TOKENSWITCH_TEST_CODEX_CLI to a released binary"]
async fn released_codex_cli_selects_models_through_wildcard_and_mixed_routes() {
    let cli = std::env::var("TOKENSWITCH_TEST_CODEX_CLI").unwrap();
    let fixture = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let queries = Arc::new(std::sync::Mutex::new(Vec::new()));
    let selections = Arc::new(std::sync::Mutex::new(Vec::new()));
    let catalog_queries = queries.clone();
    let model_selections = selections.clone();
    let app = axum::Router::new()
        .route("/v1/models", get(move |uri: axum::http::Uri| {
            catalog_queries.lock().unwrap().push(uri.query().unwrap().to_owned());
            async {
                ([(header::ETAG, "\"wildcard-fixture\"")], Json(json!({"models":[{
                    "slug":"wildcard-model", "display_name":"Wildcard model", "base_instructions":"Be helpful.",
                    "supported_reasoning_levels":[], "shell_type":"disabled", "visibility":"list", "supported_in_api":true,
                    "priority":0, "support_verbosity":false, "truncation_policy":{"mode":"tokens","limit":10000},
                    "experimental_supported_tools":[], "input_modalities":["text"], "vendor_extension":"preserved"
                }]})))
            }
        }))
        .route("/v1/responses", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let share = headers["x-tokenswitch-share-id"].to_str().unwrap().to_owned();
            let model = body["model"].as_str().unwrap().to_owned();
            model_selections.lock().unwrap().push((share, model.clone()));
            async move {
                let item = json!({"id":"msg_1","type":"message","role":"assistant","status":"completed",
                    "content":[{"type":"output_text","text":"OK","annotations":[]}]});
                let events = [
                    json!({"type":"response.created","response":{"id":"resp_1","object":"response","status":"in_progress","output":[]}}),
                    json!({"type":"response.output_item.done","output_index":0,"item":item}),
                    json!({"type":"response.completed","response":{"id":"resp_1","object":"response","model":model,
                        "status":"completed","output":[item],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
                ];
                let sse = events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect::<String>();
                ([(header::CONTENT_TYPE, "text/event-stream")], sse)
            }
        }));
    let upstream = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = upstream.local_addr().unwrap().to_string();
    for share in ["queue-0", "queue-1"] {
        let route = fixture.state.proxy.route_by_share_id(share).await.unwrap();
        fixture
            .state
            .proxy
            .set_route_with_kind(
                share.into(),
                address.clone(),
                RouteKind::Share,
                route.installation_id,
                None,
                Some(share.into()),
                None,
                false,
                -1,
                None,
            )
            .await;
    }
    let backend = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let base = format!("http://{}/agent/codex/v1", listener.local_addr().unwrap());
    let router = axum::Router::new()
        .fallback(user_model_proxy_handler)
        .with_state(fixture.state.clone());
    let gateway = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    for (slug, share) in [("wildcard-model", "queue-0"), ("exact-model", "queue-1")] {
        let previous_queries = queries.lock().unwrap().len();
        if slug == "exact-model" {
            let rules =
                [("*", "queue-0"), (slug, share)].map(|(model, target)| UserModelRouteInput {
                    strategy: Default::default(),
                    app_type: "codex".into(),
                    requested_model: model.into(),
                    target_share_id: target.into(),
                    candidates: vec![],
                });
            fixture
                .state
                .store
                .replace_user_model_routing(
                    &fixture.config,
                    "owner@example.com",
                    1,
                    rules.to_vec(),
                    &HashSet::new(),
                )
                .await
                .unwrap();
        }
        let dir =
            std::env::temp_dir().join(format!("tokenswitch-router-codex-cli-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), format!(
            "model_provider=\"share\"\nweb_search=\"disabled\"\n[model_providers.share]\nname=\"TokenSwitch\"\nbase_url=\"{base}\"\nmodel_catalog_url=\"{base}/models\"\nwire_api=\"responses\"\nenv_key=\"TOKENSWITCH_API_KEY\"\n"
        )).unwrap();
        let run = |args: &[&str]| {
            let mut command = tokio::process::Command::new(&cli);
            command
                .env_clear()
                .env("PATH", "/usr/local/bin:/usr/bin:/bin")
                .env("CODEX_HOME", &dir)
                .env("TOKENSWITCH_API_KEY", &fixture.token)
                .current_dir(&dir)
                .args(args)
                .kill_on_drop(true);
            async move {
                let output = tokio::time::timeout(Duration::from_secs(40), command.output())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stdout).unwrap()
            }
        };
        let version = run(&["--version"]).await;
        let menu: Value = serde_json::from_str(&run(&["debug", "models"]).await).unwrap();
        let rows = menu["models"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["slug"], slug);
        let after_catalog = queries.lock().unwrap().len();
        assert_eq!(
            after_catalog,
            previous_queries + usize::from(slug == "wildcard-model")
        );
        let cached: Value = serde_json::from_str(&run(&["debug", "models"]).await).unwrap();
        assert_eq!(cached["models"], menu["models"]);
        assert_eq!(queries.lock().unwrap().len(), after_catalog);
        let answer = run(&[
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--model",
            slug,
            "Reply with OK.",
        ])
        .await;
        assert_eq!(answer.trim(), "OK");
        let version_query = format!(
            "client_version={}",
            version.split_whitespace().last().unwrap()
        );
        {
            let queries = queries.lock().unwrap();
            assert!(queries.iter().all(|q| q == &version_query));
            if slug == "exact-model" {
                assert_eq!(queries.len(), previous_queries);
            }
        }
        assert_eq!(
            selections.lock().unwrap().last(),
            Some(&(share.to_owned(), slug.to_owned()))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    assert_eq!(selections.lock().unwrap().len(), 2);
    gateway.abort();
    backend.abort();
}
