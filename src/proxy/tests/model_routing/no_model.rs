use super::*;
use serde_json::json;

const MISSING: &str = " {\"error\": {\"code\": \"model_not_found\"}}\n";
const ENCRYPTED: &str =
    r#"{"error":{"code":"invalid_encrypted_content","message":"private error"}}"#;
const UNREADABLE: &str =
    r#"{"code":"conversation_history_unreadable","message":"Start a new conversation."}"#;
const CODEX: &str =
    r#"{"detail":"The 'm' model is not supported when using Codex with a ChatGPT account."}"#;
const LAST: &str = "{ \"code\": \"invalid_model\", \"message\": \"缺少模型\" }\r\n";

#[test]
fn only_explicit_model_refusals_match() {
    use refusals::model_denied;
    for (status, code, body) in [
        (
            400,
            None,
            json!({"error":{"code":"invalid_model","param":"model"}}),
        ),
        (
            404,
            None,
            json!({"error":{"message":"The model `m` does not exist","type":"invalid_request_error","param":null,"code":"model_not_found"}}),
        ),
        (403, None, json!({"code":"model_access_denied"})),
        (404, Some("model_not_found"), json!({})),
        (422, None, json!({"error":{"code":"model_not_supported"}})),
        (
            400,
            None,
            json!({"error":{"subreason":"model_not_in_accessible_catalog"}}),
        ),
        (400, None, serde_json::from_str(CODEX).unwrap()),
        (
            404,
            None,
            json!({"error":{"type":"not_found_error","message":"model: m"}}),
        ),
        (
            404,
            None,
            json!({"error":{"status":"NOT_FOUND","message":"models/m is not found for API version v1beta"}}),
        ),
    ] {
        assert!(model_denied(status, code, &body));
    }
    for (status, code, body) in [
        (
            400,
            None,
            json!({"error":{"code":"context_length_exceeded"}}),
        ),
        (
            404,
            None,
            json!({"error":{"code":"previous_response_not_found"}}),
        ),
        (
            400,
            None,
            json!({"error":{"code":"model_not_found","param":"input"}}),
        ),
        (
            422,
            Some("invalid_model"),
            json!({"error":{"param":"previous_response_id"}}),
        ),
        (404, None, json!("Not found")),
        (
            404,
            None,
            json!({"error":{"type":"not_found_error","message":"file: m"}}),
        ),
        (
            404,
            None,
            json!({"error":{"status":"NOT_FOUND","message":"models/m is not found"}}),
        ),
        (
            400,
            None,
            json!({"error":{"message":"see model_not_found"}}),
        ),
        (404, None, json!({"error":{"type":"model_not_found"}})),
        (404, None, serde_json::from_str(CODEX).unwrap()),
        (
            403,
            Some("tokenswitch_devin_content_policy_blocked"),
            json!({"code":"invalid_model"}),
        ),
        (
            400,
            Some("invalid_model"),
            json!({"error":{"code":"content_policy_violation"}}),
        ),
        (403, Some(overflow::CODE), json!({"code":"invalid_model"})),
        (
            403,
            Some("SHARE_CAPABILITY_DISABLED"),
            json!({"code":"invalid_model"}),
        ),
    ] {
        assert!(!model_denied(status, code, &body));
    }
    for status in [200, 401, 408, 409, 429, 500, 503] {
        assert!(!model_denied(status, Some("model_not_found"), &Value::Null));
    }
}

async fn fixture(
    status: StatusCode,
    body: &'static str,
    code: Option<&'static str>,
    backup: StatusCode,
) -> QueueFixture {
    let mut statuses = [backup; 6];
    statuses[0] = status;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "application/json; charset=utf-8".parse().unwrap(),
    );
    headers.insert("x-fixture", "primary".parse().unwrap());
    if let Some(code) = code {
        headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
    }
    let second = if backup.is_success() { "{}" } else { LAST };
    QueueFixture::with_responses([true; 6], statuses, headers, body, Some(second)).await
}

async fn assert_neutral(f: &QueueFixture) {
    for scope in [&f.route_id, &f.target_scope().await] {
        assert!(!f.state.store.route_breakers.needs_record(
            scope,
            "queue-0",
            crate::route_breaker::BreakerOutcome::Success
        ));
    }
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
}

#[tokio::test]
async fn the_backup_answers_and_keeps_the_session() {
    for (status, body, code, reason) in [
        (StatusCode::NOT_FOUND, MISSING, None, "no_model"),
        (StatusCode::BAD_REQUEST, CODEX, None, "no_model"),
        (StatusCode::BAD_REQUEST, ENCRYPTED, None, "history"),
        (
            StatusCode::BAD_REQUEST,
            "{}",
            Some("invalid_encrypted_content"),
            "history",
        ),
        (StatusCode::BAD_REQUEST, UNREADABLE, None, "history"),
        (
            StatusCode::BAD_REQUEST,
            MISSING,
            Some("conversation_history_unreadable"),
            "history",
        ),
    ] {
        let f = fixture(status, body, code, StatusCode::OK).await;
        let call = || f.request_in_session(Some("same-session"));
        let r = call().await;
        assert_eq!(r.status(), 200);
        assert_eq!(axum::body::to_bytes(r.into_body(), 64).await.unwrap(), "{}");
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
        let event = f
            .state
            .store
            .get_user_model_routing_traffic("owner@example.com", None, None)
            .await
            .unwrap()
            .events
            .pop()
            .unwrap();
        assert!(event.continued_search);
        assert_eq!(event.attempts[0].reason, Some(reason));
        assert_eq!(event.attempts[1].reason, None);
        assert_neutral(&f).await;
        assert_eq!(call().await.status(), 200);
        assert_eq!(f.counts(), [1, 2, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn exhausted_history_refusals_keep_the_last_clients_response_and_legacy_hint() {
    for last in [ENCRYPTED, UNREADABLE] {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        headers.insert("x-fixture", "primary".parse().unwrap());
        let f = QueueFixture::with_responses(
            [true; 6],
            [StatusCode::BAD_REQUEST; 6],
            headers,
            ENCRYPTED,
            Some(last),
        )
        .await;
        let r = f.request().await;
        assert_eq!(r.status(), 400);
        assert!(!r.headers().contains_key("x-fixture"));
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        if last == ENCRYPTED {
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"]["code"], "invalid_encrypted_content");
            assert!(
                body["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Start a new conversation.")
            );
            assert!(!body.to_string().contains("private error"));
        } else {
            assert_eq!(body, UNREADABLE);
        }
        assert_eq!(f.counts(), [1; 6]);
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.len(), 6);
        assert!(attempts.iter().all(|a| a.reason == Some("history")));
        assert_neutral(&f).await;
    }
}

#[tokio::test]
async fn history_requires_an_exact_code_and_a_400() {
    let ordinary = r#" {"error":{"message":"invalid_encrypted_content","subreason":"conversation_history_unreadable"}} "#;
    for (status, body) in [
        (StatusCode::BAD_REQUEST, ordinary),
        (StatusCode::UNPROCESSABLE_ENTITY, ENCRYPTED),
    ] {
        let f = fixture(status, body, None, StatusCode::OK).await;
        let r = f.request().await;
        assert_eq!(r.status(), status);
        assert_eq!(r.headers()["x-fixture"], "primary");
        assert_eq!(r.headers()[header::CONTENT_LENGTH], body.len().to_string());
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            body
        );
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        assert_eq!(f.quota_attempts().await[0].reason, None);
        assert_neutral(&f).await;
    }
}

#[tokio::test]
async fn five_forbidden_model_refusals_do_not_cool_down_the_share() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        "model_access_denied".parse().unwrap(),
    );
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::FORBIDDEN;
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    for _ in 0..5 {
        assert_eq!(f.request().await.status(), 200);
    }
    assert_eq!(f.counts(), [5, 5, 0, 0, 0, 0]);
    assert_neutral(&f).await;
}

#[tokio::test]
async fn an_exhausted_exact_rule_returns_the_last_response_without_trying_the_wildcard() {
    for backup in [false, true] {
        let f = fixture(
            StatusCode::NOT_FOUND,
            MISSING,
            None,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        let mut wildcard = quota::rule("*", false);
        wildcard.target_share_id = "queue-2".into();
        f.state
            .store
            .replace_user_model_routing(
                &f.config,
                "owner@example.com",
                1,
                vec![quota::rule("fixture-model", backup), wildcard],
                &HashSet::new(),
            )
            .await
            .unwrap();
        let r = f.request().await;
        let expected = if backup {
            assert_eq!(r.status(), 422);
            assert_eq!(r.headers()[header::CONTENT_TYPE], "application/json");
            assert!(!r.headers().contains_key("x-fixture"));
            LAST
        } else {
            assert_eq!(r.status(), 404);
            assert_eq!(
                r.headers()[header::CONTENT_TYPE],
                "application/json; charset=utf-8"
            );
            assert_eq!(r.headers()["x-fixture"], "primary");
            MISSING
        };
        assert_eq!(
            r.headers()[header::CONTENT_LENGTH],
            expected.len().to_string()
        );
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            expected
        );
        assert_eq!(f.counts(), [1, usize::from(backup), 0, 0, 0, 0]);
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.len(), 1 + usize::from(backup));
        assert!(attempts.iter().all(|a| a.reason == Some("no_model")));
    }
}

#[tokio::test]
async fn a_later_refusal_names_the_share_without_the_model() {
    let mut statuses = [StatusCode::BAD_REQUEST; 6];
    statuses[0] = StatusCode::FORBIDDEN;
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        "value_quota_exhausted".parse().unwrap(),
    );
    let f = QueueFixture::with_responses([true; 6], statuses, headers, "", Some(CODEX)).await;
    let mut rule = quota::rule("fixture-model", true);
    rule.target_share_id = "queue-1".into();
    rule.candidates = vec!["queue-0".into()];
    f.state
        .store
        .replace_user_model_routing(
            &f.config,
            "owner@example.com",
            1,
            vec![rule],
            &HashSet::new(),
        )
        .await
        .unwrap();
    let r = f.request().await;
    assert_eq!(r.status(), 403);
    let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("queue-1 模型不可用；queue-0 额度用完"),
        "{message}"
    );
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
}

#[tokio::test(start_paused = true)]
async fn an_incomplete_read_never_uses_the_prefix_and_replays_the_entire_stream() {
    let (parts, _) = Request::post("/v1/responses")
        .body(Body::empty())
        .unwrap()
        .into_parts();
    for case in ["overflow", "timeout", "error", "limit"] {
        let padding = Bytes::from(vec![
            b' ';
            64 * 1024 - MISSING.len()
                + usize::from(case == "overflow")
        ]);
        let chunk = padding.clone();
        let stream = async_stream::stream! {
            yield Ok::<_, std::io::Error>(Bytes::from_static(MISSING.as_bytes()));
            match case {
                "timeout" => tokio::time::sleep(Duration::from_secs(2)).await,
                "error" => yield Err(std::io::Error::other("disconnected")),
                _ => yield Ok(chunk),
            }
            if case != "limit" {
                yield Ok(Bytes::from_static(b"tail"));
            }
        };
        let mut r = Response::builder()
            .status(404)
            .header(header::CONTENT_TYPE, "application/problem+json")
            .header("x-tokenswitch-error-code", "model_not_found")
            .body(Body::from_stream(stream))
            .unwrap();
        let headers = r.headers().clone();
        let start = tokio::time::Instant::now();
        assert_eq!(
            refusals::queue_refusal(&parts, &mut r).await,
            (case == "limit").then_some("no_model")
        );
        assert_eq!(r.headers(), &headers);
        assert_eq!(r.status(), 404);
        assert!(!model_route_status_is_failoverable(r.status()));
        if case == "timeout" {
            assert_eq!(start.elapsed(), Duration::from_secs(1));
        }
        let mut output = r.into_body().into_data_stream();
        let first = output.next().await.unwrap().unwrap();
        if case == "limit" {
            assert_eq!(first.len(), 64 * 1024);
            assert!(first.starts_with(MISSING.as_bytes()));
        } else {
            assert_eq!(first, MISSING);
            match case {
                "overflow" => assert_eq!(output.next().await.unwrap().unwrap(), padding),
                "error" => assert_eq!(
                    output.next().await.unwrap().unwrap_err().to_string(),
                    "disconnected"
                ),
                _ => {}
            }
            assert_eq!(output.next().await.unwrap().unwrap(), "tail");
        }
        assert!(output.next().await.is_none());
    }
}

#[tokio::test]
async fn unrelated_bodies_are_never_polled() {
    for (status, path, mime, encoded) in [
        (404, "/v1/responses", "text/plain", false),
        (400, "/v1/responses", "application/json", true),
        (404, "/health", "application/json", false),
        (429, "/v1/responses", "application/json", false),
        (200, "/v1/responses", "text/event-stream", false),
    ] {
        let (parts, _) = Request::post(path)
            .body(Body::empty())
            .unwrap()
            .into_parts();
        let mut response = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, mime);
        if encoded {
            response = response.header(header::CONTENT_ENCODING, "gzip");
        }
        let stream = futures_util::stream::poll_fn::<Result<Bytes, std::io::Error>, _>(|_| {
            panic!("unexpected read")
        });
        let mut r = response.body(Body::from_stream(stream)).unwrap();
        assert_eq!(refusals::queue_refusal(&parts, &mut r).await, None);
    }
}
