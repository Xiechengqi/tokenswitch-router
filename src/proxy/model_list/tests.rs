use super::*;
use crate::proxy::tests::{proxy_test_config, proxy_test_state};

fn list(uri: &str) -> ModelList {
    ModelList::parse(uri, &HeaderMap::new()).unwrap()
}

async fn body(r: Response) -> Bytes {
    axum::body::to_bytes(r.into_body(), 8192).await.unwrap()
}

async fn payload(r: Response) -> Value {
    serde_json::from_slice(&body(r).await).unwrap()
}

#[test]
fn list_paths_hints_and_direct_fallback() {
    let mut anthropic = HeaderMap::new();
    anthropic.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    let mut key = HeaderMap::new();
    key.insert("x-api-key", HeaderValue::from_static("test"));
    for uri in [
        "/v1/models",
        "/v1/models/",
        "/v1/models?limit=1000",
        "/v1/models/vendor%2Fmodel/",
    ] {
        for headers in [&HeaderMap::new(), &anthropic, &key] {
            let req = ModelList::parse(uri, headers).unwrap();
            for app in ["codex", "claude", "gemini"] {
                assert_eq!(req.clone().with_apps(&[app], true).app, app);
            }
            let hint = if headers.is_empty() {
                "codex"
            } else {
                "claude"
            };
            assert_eq!(req.clone().with_apps(&["claude", "codex"], true).app, hint);
            assert_eq!(req.with_apps(&["claude", "gemini"], true).app, hint);
        }
    }
    for root in [
        "/v1beta/models",
        "/gemini/v1beta/models",
        "/gemini/v1/models",
    ] {
        for suffix in ["", "/", "/vendor/model", "/vendor%2Fmodel/"] {
            let path = format!("{root}{suffix}");
            assert!(is_browser_share_model_api_path(&Method::GET, &path));
            let req = ModelList::parse(
                &format!("{path}?app=codex&client_version=0.177.0"),
                &anthropic,
            )
            .unwrap();
            assert_eq!(req.app, "gemini");
            assert_eq!(
                req.id.as_deref(),
                suffix.contains("vendor").then_some("vendor/model")
            );
        }
        for suffix in [
            ":generateContent",
            "%3AstreamGenerateContent",
            ":countTokens",
        ] {
            assert!(!is_path(&format!("{root}/model{suffix}")));
        }
    }
    assert_eq!(
        list("/v1/models?app=codex")
            .with_apps(&["claude"], true)
            .app,
        "codex"
    );
    assert_eq!(
        ModelList::parse("/v1/models?app=gemini", &key).unwrap().app,
        "gemini"
    );
    // Only Google's own path or key header asks for its list format.
    let mut google = HeaderMap::new();
    google.insert("x-goog-api-key", HeaderValue::from_static("test"));
    let native = ModelList::parse("/v1/models", &google).unwrap();
    let native = native.with_apps(&["gemini"], true);
    assert_eq!((native.app, native.format()), ("gemini", "gemini"));
    let common = list("/v1/models").with_apps(&["gemini"], true);
    assert_eq!((common.app, common.format()), ("gemini", "codex"));
    assert_eq!(
        ModelList::parse("/v1/models?client_version=0.177.3", &anthropic)
            .unwrap()
            .app,
        "codex"
    );
    assert_eq!(
        ModelList::parse("/v1/models", &key)
            .unwrap()
            .with_apps(&["codex"], false)
            .app,
        "claude"
    );
    assert_eq!(
        list("/v1/models?app=codex&app=claude").cache_variant(),
        None
    );
    assert_eq!(
        list("/v1/models?client_version=bogus").cache_variant(),
        None
    );
    assert_eq!(
        list("/v1/models?client_version=0.176.9").cache_variant(),
        Some(Some("0.176.0"))
    );
    assert_eq!(
        list("/v1/models?client_version=0.177.3").cache_variant(),
        Some(Some("0.177.0"))
    );
    for (method, path) in [
        ("HEAD", "/v1/models"),
        ("POST", "/v1/models"),
        ("POST", "/v1/responses/input_tokens"),
        ("GET", "/v1/models/m:generateContent"),
        ("GET", "/v1/modelsX"),
    ] {
        let (parts, _) = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap()
            .into_parts();
        assert!(ModelList::request(&parts).is_none());
    }
}

fn catalog() -> Value {
    json!({"object":"list","data":[
        {"id":"org/a","ownedBy":"provider","contextWindow":8192,"maxOutputTokens":512},
        {"id":"b","description":"second"}],
        "source":"opencode_zen_live_model_catalog","stale":false,
        "claudeCode":{"fixed":true,"models":[{"id":"org/a"}]},
        "codexCli":{"fixed":false,"models":[{"id":"b"}]}})
}

#[tokio::test]
async fn shapes_pages_etags_and_binding_checks() {
    let mut h = HeaderMap::new();
    let req = list("/v1/models?limit=1000&before_id=b&pageSize=1&unknown=value");
    assert_eq!(req.cache_variant(), Some(None));
    let codex = req.render(catalog(), &h, &[]);
    let tag = codex.headers()[header::ETAG].clone();
    let doc = payload(codex).await;
    assert_eq!(doc["data"].as_array().unwrap().len(), 2);
    assert_eq!(doc["data"][0]["ownedBy"], "provider");
    assert_eq!(doc["data"][0]["owned_by"], "provider");
    assert_eq!(doc["data"][0]["created"], 0);
    for app in ["gemini", "claude"] {
        let req = list(&format!("/v1/models?app={app}"));
        let doc = payload(req.render(catalog(), &h, &[])).await;
        assert!(doc.get("has_more").is_none());
        assert_eq!(doc["object"], "list");
        assert_eq!(doc["data"][0]["id"], "org/a");
    }
    h.insert(
        header::IF_NONE_MATCH,
        format!("W/{}", tag.to_str().unwrap()).parse().unwrap(),
    );
    let matched = req.render(catalog(), &h, &[]);
    assert_eq!(matched.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(matched.headers()[header::ETAG], tag);
    assert!(body(matched).await.is_empty());
    let claude = req.with_apps(&["claude"], true).render(catalog(), &h, &[]);
    let ctag = claude.headers()[header::ETAG].clone();
    assert_ne!(ctag, tag);
    let doc = payload(claude).await;
    assert_eq!(doc["first_id"], "org/a");
    assert_eq!(doc["last_id"], "b");
    assert_eq!(doc["data"][0]["display_name"], "org/a");
    assert_eq!(doc["data"][0]["object"], "model");
    assert_eq!(doc["data"][0]["type"], "model");
    assert_eq!(doc["data"][0]["owned_by"], "provider");
    assert_eq!(doc["has_more"], false);
    let gemini = list("/v1beta/models").render(catalog(), &h, &["generateContent"]);
    assert_ne!(gemini.headers()[header::ETAG], ctag);
    assert_ne!(gemini.headers()[header::ETAG], tag);
    let doc = payload(gemini).await;
    assert!(doc.get("nextPageToken").is_none());
    assert_eq!(
        doc["models"][0],
        json!({"name":"models/org/a","displayName":"org/a",
        "inputTokenLimit":8192,"outputTokenLimit":512,"supportedGenerationMethods":["generateContent"]})
    );
    assert!(doc["models"][1].get("outputTokenLimit").is_none());
    for (uri, field) in [
        ("/v1/models?after_id=b", "data"),
        ("/v1beta/models?pageToken=x", "models"),
    ] {
        let empty = payload(list(uri).render(catalog(), &h, &[])).await;
        assert_eq!(empty[field], json!([]));
    }
    h.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    let path = "/v1/models?app=claude&expectedShareId=s&expectedProviderId=p";
    let zen = ModelList::parse(path, &h).unwrap();
    assert_eq!(zen.cache_variant(), None);
    assert_eq!(zen.client_path(&path.parse().unwrap()), path);
    let doc = payload(zen.render(catalog(), &h, &[])).await;
    for field in ["source", "stale", "claudeCode", "codexCli"] {
        assert_eq!(doc[field], catalog()[field]);
    }
}

#[tokio::test]
async fn single_model_is_selected_after_filtering_and_never_echoes_an_unknown_id() {
    let filter: crate::request_model_filter::RequestModelFilter =
        serde_json::from_value(json!({"mode":"allowlist","models":["org/a","blocked"]})).unwrap();
    let mut doc = catalog();
    doc["data"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"blocked"}));
    assert!(filter_catalog(&mut doc, "codex", |id| id != "blocked" && filter.allows(id)));
    assert_eq!(doc["codexCli"]["models"], json!([]));
    let h = HeaderMap::new();
    for (app, root) in [
        ("claude", "/v1/models"),
        ("gemini", "/v1beta/models"),
        ("codex", "/v1/models"),
    ] {
        let item = |id: &str| {
            list(&format!("{root}/{id}"))
                .with_apps(&[app], true)
                .render(doc.clone(), &h, &[])
        };
        let found = payload(item("org%2Fa")).await;
        if app == "gemini" {
            assert_eq!(found["name"], "models/org/a");
        } else {
            assert_eq!(found["id"], "org/a");
        }
        for name in ["missing", "blocked", "b"] {
            let denied = item(name);
            assert_eq!(denied.status(), StatusCode::NOT_FOUND);
            let error = payload(denied).await;
            assert_eq!(error["code"], "model_not_found");
            assert!(!error.to_string().contains("org/a"));
            match app {
                "claude" => assert_eq!(error["error"]["type"], "not_found_error"),
                "gemini" => assert_eq!(error["error"]["status"], "NOT_FOUND"),
                _ => assert_eq!(error["error"]["code"], "model_not_found"),
            }
        }
    }
}

#[tokio::test]
async fn manifest_bytes_and_legacy_client_codes() {
    let config = proxy_test_config("list-client");
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    let h = HeaderMap::new();
    let raw = Bytes::from_static(br#"{ "models": [ {"vendor": 3, "slug": "a"} ] }"#);
    let req = list("/v1/models?client_version=0.177.3");
    let r = req
        .catalog(&state.store, "s", &h, raw.clone(), None, true)
        .await;
    assert_eq!(body(r).await, raw);
    let upstream = |code| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [("x-tokenswitch-error-code", code)],
            "old",
        )
            .into_response()
    };
    let r = req
        .client(
            &state.store,
            "s",
            "reader@example.com",
            &h,
            upstream("quota_unavailable"),
        )
        .await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.headers()[header::RETRY_AFTER], "30");
    let error = payload(r).await;
    assert_eq!(error["code"], "model_list_unavailable");
    assert!(error["message"].as_str().unwrap().contains("不影响调用"));
    let other = req
        .client(
            &state.store,
            "s",
            "reader@example.com",
            &h,
            upstream("other"),
        )
        .await;
    assert_eq!(body(other).await, "old");
    let _ = std::fs::remove_file(&config.database.path);
}
