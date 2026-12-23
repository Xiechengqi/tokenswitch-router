use super::*;
use http::Method;
use serde_json::json;

#[tokio::test]
async fn moderation_http_permissions_publication_and_unified_ingress() {
    let mut config = proxy_test_config("moderation-http");
    config.router_owner_email = Some("owner@example.test".into());
    config
        .admin_emails
        .extend(["owner@example.test".into(), "operator@example.test".into()]);
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    {
        let conn = state.store.conn.lock().await;
        for actor in ["owner", "operator", "visitor"] {
            let session = crate::market_finance_auth::test_session(&conn, actor);
            conn.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                crate::db::params![
                    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(actor)),
                    session.session_id
                ],
            )
            .unwrap();
        }
    }
    let runtime = &state.request_moderation;
    runtime.reload(&state.store).await.unwrap();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let writer = tokio::spawn(crate::request_moderation::run_writer(
        runtime.clone(),
        state.store.clone(),
        shutdown,
    ));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let router = crate::api::router(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = format!("http://{addr}/v1/admin/request-moderation");
    let call = async |method: Method, path: &str, user: &str, body: Value, status: StatusCode| {
        let mut request = client
            .request(method, format!("{base}/{path}"))
            .header("host", "router.test")
            .bearer_auth(user);
        if !body.is_null() {
            request = request.json(&body);
        }
        let reply = request.send().await.unwrap();
        let actual = reply.status();
        let data = reply.text().await.unwrap();
        assert_eq!(actual, status, "{path}: {data}");
        serde_json::from_str::<Value>(&data).unwrap()
    };
    call(
        Method::GET,
        "feedback",
        "visitor",
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    let empty = call(
        Method::GET,
        "feedback",
        "operator",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(empty["summary"]["total"], 0);
    call(
        Method::GET,
        "overview",
        "visitor",
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    let settings = call(
        Method::GET,
        "settings",
        "operator",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(settings["canManage"], false);
    for key in ["policySession", "guardImages", "checkFiles"] {
        assert_eq!(settings[key], false);
    }
    let update = json!({"expectedRevision":settings["revision"],"mode":"enforce","forceObserve":false,"policySession":true,"checkFiles":true,
        "guardUrl":"","guardModel":"","guardKeyAction":"keep","guardScope":"signal","timeoutMs":1500,"concurrency":2});
    call(
        Method::PUT,
        "settings",
        "operator",
        update.clone(),
        StatusCode::FORBIDDEN,
    )
    .await;
    call(
        Method::POST,
        "events/revoke-by-rule",
        "operator",
        json!({"ruleId":1,"revision":1,"fromMs":1,"toMs":2,"reason":"test"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let saved = call(
        Method::PUT,
        "settings",
        "owner",
        update.clone(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(saved["mode"], "enforce");
    assert_eq!(saved["policySession"], true);
    assert_eq!(saved["checkFiles"], true);
    call(
        Method::PUT,
        "settings",
        "owner",
        update,
        StatusCode::CONFLICT,
    )
    .await;
    let rule = |pattern: &str| json!({"name":"test","category":"terror","tier":"strict","match":{"kind":"regex","pattern":pattern}});
    let created = call(
        Method::POST,
        "rules",
        "operator",
        json!({"rule":rule("alpha"),"activate":true}),
        StatusCode::OK,
    )
    .await;
    let path = format!("rules/{}", created["id"]);
    let stage = |pattern: &str| json!({"rule":rule(pattern),"expectedRevision":1});
    call(
        Method::PUT,
        &path,
        "operator",
        stage("["),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let trial = call(
        Method::PUT,
        &path,
        "operator",
        stage("alpha|beta"),
        StatusCode::OK,
    )
    .await;
    assert_eq!(trial["liveRevision"], 1);
    assert_eq!(trial["trial"]["match"]["pattern"], "alpha|beta");
    let probe = call(
        Method::POST,
        "rules/test",
        "operator",
        json!({"text":"alpha"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(probe["simulation"], "block");
    assert_eq!(probe["hits"].as_array().unwrap().len(), 2);
    let token = state
        .store
        .get_default_api_token("visitor@example.test")
        .await
        .unwrap()
        .api_token
        .unwrap();
    let request = async |prompt: &str| {
        let req = Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("host", format!("api.{}", config.tunnel_domain))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"model":"sample","stream":true,"input":prompt}).to_string(),
            ))
            .unwrap();
        user_model_proxy_handler(State(state.clone()), ConnectInfo(addr), req).await
    };
    let response = request("alpha").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.headers()["x-tokenswitch-error-code"],
        crate::request_moderation::hook::BLOCKED_CODE
    );
    let request_id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let response = request("beta").await;
    assert!(
        response
            .headers()
            .get("x-tokenswitch-error-code")
            .is_none_or(|h| h != crate::request_moderation::hook::BLOCKED_CODE)
    );
    call(
        Method::POST,
        &format!("{path}/publish"),
        "operator",
        json!({"expectedRevision":2}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(request("beta").await.status(), StatusCode::BAD_REQUEST);
    stop.send(true).unwrap();
    writer.await.unwrap().unwrap();
    let page = call(
        Method::GET,
        &format!("events?requestId={request_id}&ingress=unified&appType=codex"),
        "operator",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let item = &page["items"][0];
    assert_eq!(item["countStatus"], "counted");
    assert_eq!(item["decisionRuleRevision"], 1);
    assert_eq!(item["hits"].as_array().unwrap().len(), 2);
    assert!(item.get("evidence").is_none());
    let id = &item["id"];
    let evidence_url = format!("events/{id}/evidence");
    call(
        Method::GET,
        &evidence_url,
        "visitor",
        Value::Null,
        StatusCode::FORBIDDEN,
    )
    .await;
    let evidence = call(
        Method::GET,
        &evidence_url,
        "operator",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        evidence["evidence"]["snippets"][0]["revisions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let mut sample = json!({"eventId":id,"category":"terror","expect":"block"});
    call(
        Method::POST,
        "samples",
        "operator",
        sample.clone(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    sample["retainEvent"] = json!(true);
    call(Method::POST, "samples", "operator", sample, StatusCode::OK).await;
    let runtime = call(
        Method::GET,
        "runtime",
        "operator",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(runtime["activeVersion"], runtime["storedVersion"]);
    let overview = call(
        Method::GET,
        "overview?days=7",
        "operator",
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(overview["totals"]["full"], 3);
    let own = client
        .get(format!("http://{addr}/v1/me/moderation-events"))
        .header("host", "router.test")
        .bearer_auth("visitor")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(own["violations30d"], 2);
    assert!(own["items"][0].get("hits").is_none());
    server.abort();
    let _ = std::fs::remove_file(&config.database.path);
}
