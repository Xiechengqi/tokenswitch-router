use super::*;
use crate::agent_detect::{self, AgentKey::*};
use serde_json::json;

const PATH: &str = "/v1/responses";
const MESSAGES: &str = "/v1/messages";
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agent_detect");
const RAW: &str = r#" { "message": "限额。\nhttps://example.org/", "error":{"type":"rate_limit_error","code":"quota","message":"限额。\nhttps://example.org/"} }
"#;
const TEXT: &str = "限额。\nhttps://example.org/";

// Use the versioned positive, SDK-only and conflict samples, including their
// provenance. Keep client request headers separate from the refusal headers.
pub(crate) fn fixture(file: &str, index: usize) -> HeaderMap {
    let path = std::path::Path::new(FIXTURES).join(file);
    let cases: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    fixture_headers(&cases[index])
}

fn fixture_headers(case: &Value) -> HeaderMap {
    assert!(case["source"].as_str().is_some_and(|s| !s.is_empty()));
    let mut headers = HeaderMap::new();
    for pair in case["headers"].as_array().unwrap() {
        let name = HeaderName::from_bytes(pair[0].as_str().unwrap().as_bytes()).unwrap();
        headers.append(name, pair[1].as_str().unwrap().parse().unwrap());
    }
    headers
}

pub(crate) fn codex() -> HeaderMap {
    fixture("codex/0.172.0.json", 0)
}

fn agents() -> Vec<Option<AgentKey>> {
    [
        (codex(), Some(Codex), false),
        (fixture("opencode/1.19.6.json", 1), Some(OpenCode), false),
        (
            fixture("claude-code/2.1.329.json", 0),
            Some(ClaudeCode),
            false,
        ),
        (fixture("negative/2026-11-30.json", 1), None, false),
        (fixture("negative/2026-11-30.json", 3), None, true),
    ]
    .into_iter()
    .map(|(headers, agent, conflict)| {
        let d = agent_detect::detect_agent(Some("codex"), PATH, &headers);
        assert_eq!((d.agent, d.conflict), (agent, conflict));
        d.agent
    })
    .collect()
}

fn local(status: u16, code: &str, stop: bool, delay: Option<&str>) -> Response {
    let mut r = axum::http::Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .header(header::CONTENT_LENGTH, RAW.len())
        .header("x-share-router-error", "true")
        .header("x-tokenswitch-error-code", code)
        .header("x-tokenswitch-request-id", "id")
        .header("x-tokenswitch-error-scope", "share")
        .header(header::CACHE_CONTROL, "no-store");
    if stop {
        r = r.header("x-should-retry", "false");
    }
    if let Some(delay) = delay {
        r = r.header(header::RETRY_AFTER, delay);
    }
    let mut r = r.body(Body::from(RAW)).unwrap();
    r.extensions_mut().insert(refusals::RouterRefusal);
    r
}

async fn check(r: Response, mut h: HeaderMap, status: u16, expected: Option<Rewrite>) {
    if expected.is_some() {
        h.remove(header::RETRY_AFTER);
        h.remove(header::CONTENT_LENGTH);
        if expected == Some(Rewrite::Text) {
            h.insert(
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".parse().unwrap(),
            );
        }
    }
    assert_eq!(r.status(), if expected.is_some() { 400 } else { status });
    assert_eq!(r.headers(), &h);
    let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
    match expected {
        None => assert_eq!(raw, RAW),
        Some(Rewrite::Text) => assert_eq!(raw, TEXT),
        Some(Rewrite::Json) => {
            let mut original: Value = serde_json::from_str(RAW).unwrap();
            original["error"]["type"] = json!("invalid_request_error");
            assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), original);
        }
        Some(Rewrite::Event | Rewrite::Forbidden) => unreachable!(),
    }
}

#[tokio::test]
async fn only_unique_claude_fingerprints_change_local_messages_404s() {
    let mut files = vec![std::path::PathBuf::from(FIXTURES)];
    let mut changed = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
            continue;
        }
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for case in cases {
            let headers = fixture_headers(&case);
            let claude = case["expected"]["agent"] == "claude-code";
            for enabled in [true, false] {
                let d =
                    agent_detect::detect_agent_with(Some("claude"), MESSAGES, &headers, enabled);
                assert_eq!(d.agent == Some(ClaudeCode), enabled && claude, "{path:?}");
                for router in [true, false] {
                    let mut r = local(404, "share_address_unknown", true, None);
                    if !router {
                        // An upstream can send all the same public headers.
                        r.extensions_mut().clear();
                    }
                    let h = r.headers().clone();
                    let status = if router && enabled && claude {
                        changed += 1;
                        403
                    } else {
                        404
                    };
                    check(
                        http(tag(r, d.agent, &Method::POST, MESSAGES)).await,
                        h,
                        status,
                        None,
                    )
                    .await;
                }
            }
        }
    }
    assert!(changed > 0);
}

#[tokio::test]
async fn claude_messages_only_changes_final_non_retryable_404_without_polling() {
    for (method, path) in [
        (Method::POST, "/v1/messages/count_tokens"),
        (Method::POST, "/v1/unsupported"),
        (Method::GET, MESSAGES),
        (Method::GET, "/v1/models"),
    ] {
        let r = local(404, "share_address_unknown", true, None);
        let h = r.headers().clone();
        check(
            http(tag(r, Some(ClaudeCode), &method, path)).await,
            h,
            404,
            None,
        )
        .await;
    }
    let send = |r| http(tag(r, Some(ClaudeCode), &Method::POST, MESSAGES));
    for name in ["x-should-retry", "x-share-router-error"] {
        let mut r = local(404, "missing", true, None);
        r.headers_mut().append(name, "true".parse().unwrap());
        let h = r.headers().clone();
        check(send(r).await, h, 404, None).await;
    }
    for (status, stop, delay, code) in [
        (404, false, None, "missing"),
        (404, true, Some("60"), "missing"),
        (404, true, Some("oops"), "missing"),
        (404, true, None, overflow::OFFLINE),
        (400, true, None, "invalid"),
        (401, true, None, "key"),
        (402, true, None, "payment"),
        (403, true, None, "denied"),
        (429, true, None, "limit"),
        (503, true, Some("120"), "unavailable"),
    ] {
        let r = local(status, code, stop, delay);
        let h = r.headers().clone();
        check(send(r).await, h, status, None).await;
    }
    let mut r = local(404, "user_model_route_not_configured", true, Some("61"));
    let h = r.headers().clone();
    *r.body_mut() = Body::from_stream(futures_util::stream::poll_fn(
        |_| -> std::task::Poll<Option<std::io::Result<Bytes>>> { panic!("polled refusal") },
    ));
    let r = send(r).await;
    assert_eq!(r.status(), 403);
    assert_eq!(r.headers(), &h);
}

#[tokio::test]
async fn each_rule_on_all_fingerprints_changes_only_the_wire_contract() {
    let date = (Utc::now() + chrono::Duration::hours(4))
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    for agent in agents() {
        for (status, code, stop, delay) in [
            (401, "api_key_revoked", true, None),
            (402, "payment_required", true, None),
            (403, overflow::CODE, true, None),
            (404, "share_address_unknown", true, None),
            (429, "api_key_daily_limit", true, None),
            (429, overflow::ACCOUNT, true, Some("14400")),
            (429, overflow::ACCOUNT, true, Some(date.as_str())),
            (
                503,
                "user_model_route_target_unavailable",
                true,
                Some(date.as_str()),
            ),
            (
                503,
                "user_model_route_target_unavailable",
                true,
                Some("14400"),
            ),
            (429, overflow::ACCOUNT, false, None),
            (400, "secret_detected", true, None),
            (
                400,
                crate::request_moderation::hook::BLOCKED_CODE,
                true,
                None,
            ),
        ] {
            let r = tag(local(status, code, stop, delay), agent, &Method::POST, PATH);
            let h = r.headers().clone();
            let expected = match agent {
                Some(Codex) => Some(Rewrite::Text),
                Some(OpenCode) if stop && matches!(status, 429 | 503) => Some(Rewrite::Json),
                _ => None,
            };
            let (parts, body) = r.into_parts();
            let detail: Value = serde_json::from_str(RAW).unwrap();
            let mut event = json!({"type":"error","status":status,"error":detail["error"]});
            let mut original = event.clone();
            socket(&parts, &detail, &mut event);
            if agent == Some(Codex) {
                original["status"] = 400.into();
            }
            assert_eq!(event, original);
            check(
                http(Response::from_parts(parts, body)).await,
                h,
                status,
                expected,
            )
            .await;
        }
    }
}

#[test]
fn delay_must_be_unambiguous_valid_and_longer_than_one_minute() {
    let date = |s| {
        (Utc::now() + chrono::Duration::seconds(s))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string()
    };
    for status in [429, 503] {
        for agent in [Codex, OpenCode] {
            let client = Client(agent, Endpoint::Responses);
            for (delay, change) in [
                ("0", false),
                ("5", false),
                ("60", false),
                ("61", true),
                ("14400", true),
                (&date(-1), false),
                (&date(60), false),
                (&date(3600), true),
                ("", false),
                ("-1", false),
                ("+120", false),
                ("1.5", false),
                ("tomorrow", false),
                ("5, 70", false),
            ] {
                let r = local(status, "limit", true, Some(delay));
                assert_eq!(
                    rewrite(r.status(), advice(r.headers()), client).is_some(),
                    change,
                    "{status} {delay}"
                );
            }
            let mut r = local(status, "limit", true, Some("3600"));
            r.headers_mut()
                .append(header::RETRY_AFTER, "5".parse().unwrap());
            assert_eq!(rewrite(r.status(), advice(r.headers()), client), None);
        }
    }
}

#[tokio::test]
async fn transient_failures_and_passthroughs_keep_every_header_and_byte() {
    for agent in [Codex, OpenCode, ClaudeCode] {
        for (status, code, stop, delay) in [
            (503, overflow::OFFLINE, false, Some("5")),
            (503, "share-tunnel-connection-lost", false, None),
            (503, "tunnel-reconnecting", false, Some("1")),
            (504, "share_response_timeout", false, None),
            (504, "tokenswitch_timeout", true, None),
            (503, overflow::ACCOUNT_UNAVAILABLE, false, Some("5")),
            (503, overflow::ACCOUNT_UNAVAILABLE, true, None),
            (503, overflow::ACCOUNT_UNAVAILABLE, true, Some("14400")),
            (
                409,
                "tokenswitch_share_concurrency_limit_exceeded",
                true,
                None,
            ),
            (
                429,
                "tokenswitch_share_concurrency_limit_exceeded",
                false,
                Some("5"),
            ),
            (429, "value_quota_busy", false, Some("10")),
            (429, overflow::ACCOUNT, true, Some("5")),
            (429, overflow::ACCOUNT, false, Some("60")),
            (429, overflow::ACCOUNT, true, Some("60")),
            (503, "user_model_route_target_unavailable", false, Some("5")),
            (
                503,
                "user_model_route_target_unavailable",
                false,
                Some("1800"),
            ),
            (503, "user_model_route_target_unavailable", true, Some("60")),
            (503, "user_model_route_target_unavailable", true, None),
            (429, overflow::ACCOUNT, true, Some("bad")),
            (429, overflow::ACCOUNT, false, Some("bad")),
            (503, overflow::ACCOUNT, true, Some("bad")),
            (429, "api_key_attempts_limited", false, Some("600")),
            (
                400,
                crate::request_moderation::hook::BLOCKED_CODE,
                false,
                None,
            ),
        ] {
            let r = local(status, code, stop, delay);
            let h = r.headers().clone();
            check(
                http(tag(r, Some(agent), &Method::POST, PATH)).await,
                h,
                status,
                None,
            )
            .await;
        }
        for status in [400, 401, 403, 404, 429, 503] {
            for marker in [false, true] {
                let mut r = local(status, overflow::ACCOUNT, true, Some("14400"));
                if !marker {
                    r.headers_mut().remove("x-share-router-error");
                }
                r.extensions_mut().remove::<refusals::RouterRefusal>();
                let h = r.headers().clone();
                check(
                    http(tag(r, Some(agent), &Method::POST, PATH)).await,
                    h,
                    status,
                    None,
                )
                .await;
            }
        }
    }
}

#[tokio::test]
async fn codex_probe_leaves_non_auth_statuses_and_retryable_errors_alone() {
    let (mut parts, _) = Request::builder()
        .uri(PATH)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    parts.extensions.insert(responses_ws::Probe);
    for (status, code, stop, delay) in [
        (400, "secret_detected", true, None),
        (402, "payment_required", true, None),
        (404, "share_address_unknown", true, None),
        (409, share_queue::FULL, true, None),
        (429, share_queue::FULL, false, Some("5")),
        (429, overflow::ACCOUNT, true, Some("60")),
        (429, "api_key_attempts_limited", false, Some("120")),
        (
            503,
            "user_model_route_target_unavailable",
            true,
            Some("14400"),
        ),
        (503, overflow::OFFLINE, false, Some("5")),
        (503, overflow::ACCOUNT_UNAVAILABLE, true, None),
    ] {
        let r = local(status, code, stop, delay);
        let h = r.headers().clone();
        check(
            http(tag_request(r, Some(Codex), &parts)).await,
            h,
            status,
            None,
        )
        .await;
    }
    let mut r = local(403, overflow::CODE, true, None);
    r.extensions_mut().remove::<refusals::RouterRefusal>();
    let h = r.headers().clone();
    check(
        http(tag_request(r, Some(Codex), &parts)).await,
        h,
        403,
        None,
    )
    .await;
}

#[tokio::test]
async fn endpoint_and_method_restrict_the_change() {
    for (method, path, text, open) in [
        (Method::POST, PATH, true, true),
        (Method::POST, "/v1/responses/compact", true, true),
        (Method::POST, "/v1/chat/completions", false, true),
        (Method::POST, "/v1/messages", false, true),
        (
            Method::POST,
            "/v1beta/models/test:generateContent",
            false,
            true,
        ),
        (Method::GET, PATH, false, false),
        (Method::GET, "/v1/models", false, false),
        (Method::POST, "/v1/messages/count_tokens", false, false),
    ] {
        let index = match path {
            "/v1/messages" => 0,
            "/v1/chat/completions" => 3,
            p if p.starts_with("/v1beta/") => 2,
            _ => 1,
        };
        for (headers, expected) in [
            (codex(), text.then_some(Rewrite::Text)),
            (fixture("claude-code/2.1.329.json", 0), None),
            (
                fixture("opencode/1.19.6.json", index),
                open.then_some(Rewrite::Json),
            ),
        ] {
            let agent = agent_detect::detect_agent(
                infer_model_api_app(path).as_deref(),
                &agent_detect::path_template(path),
                &headers,
            )
            .agent;
            let r = local(429, overflow::ACCOUNT, true, Some("300"));
            let h = r.headers().clone();
            check(http(tag(r, agent, &method, path)).await, h, 429, expected).await;
        }
    }
}

#[tokio::test]
async fn opencode_reclassifies_only_the_protocol_error_and_claude_keeps_every_byte() {
    let cfg = crate::proxy::tests::proxy_test_config("tool-protocols");
    for (path, app, index) in [
        (PATH, "codex", 1),
        ("/v1/chat/completions", "codex", 3),
        ("/v1/messages", "claude", 0),
        ("/v1beta/models/m-test:streamGenerateContent", "gemini", 2),
    ] {
        let headers = fixture("opencode/1.19.6.json", index);
        let agent =
            agent_detect::detect_agent(Some(app), &agent_detect::path_template(path), &headers)
                .agent;
        assert_eq!(agent, Some(OpenCode));
        let limit = |status: StatusCode, code| {
            let mut r = refusals::response(
                status.into_response(),
                app,
                code,
                TEXT.into(),
                json!({"resetsAt":1_800_000_000_000_i64,"retryAfterSeconds":14400,"extra":[1,null]}),
            );
            r.headers_mut()
                .insert("x-should-retry", "false".parse().unwrap());
            r.headers_mut()
                .insert(header::RETRY_AFTER, "14400".parse().unwrap());
            r
        };
        let replies = || {
            [
                KeyError::DailyLimit(1_800_000_000_000).response(&cfg, KeySite::Gateway, path),
                limit(StatusCode::TOO_MANY_REQUESTS, overflow::ACCOUNT),
                limit(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "user_model_route_target_unavailable",
                ),
            ]
        };
        for (mut r, claude) in replies().into_iter().zip(replies()) {
            let status = r.status();
            let raw = axum::body::to_bytes(std::mem::take(r.body_mut()), 4096)
                .await
                .unwrap();
            let mut expected: Value = serde_json::from_slice(&raw).unwrap();
            if app == "gemini" {
                assert_eq!(expected["error"]["code"], status.as_u16());
                assert_eq!(
                    expected["error"]["status"],
                    if status == 429 {
                        "RESOURCE_EXHAUSTED"
                    } else {
                        "UNAVAILABLE"
                    }
                );
                expected["error"]["status"] = json!("INVALID_ARGUMENT");
                expected["error"]["code"] = json!(400);
            } else {
                let old = match (status.as_u16(), app) {
                    (429, _) => "rate_limit_error",
                    (_, "claude") => "overloaded_error",
                    _ => "api_error",
                };
                assert_eq!(expected["error"]["type"], old);
                expected["error"]["type"] = json!("invalid_request_error");
            }
            let mut h = r.headers().clone();
            let claude = http(tag(claude, Some(ClaudeCode), &Method::POST, path)).await;
            assert_eq!(claude.status(), status);
            assert_eq!(claude.headers(), &h);
            assert_eq!(
                axum::body::to_bytes(claude.into_body(), 4096)
                    .await
                    .unwrap(),
                raw
            );

            r.headers_mut()
                .insert(header::CONTENT_LENGTH, raw.len().into());
            *r.body_mut() = Body::from(raw);
            let r = http(tag(r, agent, &Method::POST, path)).await;
            assert_eq!(r.status(), 400, "{path} {status}");
            h.remove(header::RETRY_AFTER);
            h.remove(header::CONTENT_LENGTH);
            assert_eq!(r.headers(), &h);
            let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), expected);
        }
    }
}

#[tokio::test]
async fn opencode_invalid_error_envelopes_keep_status_headers_and_original_bytes() {
    for path in [
        PATH,
        "/v1/chat/completions",
        "/v1/messages",
        "/v1beta/models/test:generateContent",
    ] {
        for status in [429, 503] {
            for raw in [
                r#" { "message": "limit" } "#,
                r#" {"message":"limit","error":null} "#,
                r#" {"error":{"message":"limit","code":"quota"}} "#,
                r#" {"error":{"message":"limit","type":null}} "#,
                r#" {"error":{"message":"limit","type":429}} "#,
                r#" {"error":{"message":"limit","status":"RESOURCE_EXHAUSTED","code":"429"}} "#,
                r#" {"error":{"message":"limit","status":429,"code":429}} "#,
                r#" {"error":{"message":"limit","type":false,"status":"RESOURCE_EXHAUSTED","code":429}} "#,
            ] {
                let mut r = local(status, overflow::ACCOUNT, true, Some("14400"));
                r.headers_mut()
                    .insert(header::CONTENT_LENGTH, raw.len().into());
                *r.body_mut() = Body::from(raw);
                let h = r.headers().clone();
                let r = http(tag(r, Some(OpenCode), &Method::POST, path)).await;
                assert_eq!(r.status(), status);
                assert_eq!(r.headers(), &h);
                assert_eq!(
                    axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
                    raw
                );
            }
        }
    }
}

#[tokio::test]
async fn bad_compressed_or_oversize_bodies_are_replayed_even_for_json_clients() {
    for agent in [Codex, OpenCode] {
        let large = json!({"message":"a".repeat(64*1024)}).to_string();
        for (raw, extra) in [
            ("[]", None),
            ("{", None),
            ("{}", None),
            (r#"{"message":3}"#, None),
            (r#"{"message":"wrong","error":{"message":"other"}}"#, None),
            (r#"{"message":"wrong","error":[]}"#, None),
            (r#"{"error":{"message":"  "}}"#, None),
            (large.as_str(), None),
            (RAW, Some((header::CONTENT_ENCODING, "gzip"))),
            (RAW, Some((header::CONTENT_TYPE, "text/plain"))),
        ] {
            let mut r = local(429, overflow::ACCOUNT, true, Some("120"));
            if let Some((k, v)) = extra {
                r.headers_mut().insert(k, v.parse().unwrap());
            }
            r.headers_mut()
                .insert(header::CONTENT_LENGTH, raw.len().into());
            *r.body_mut() = Body::from(raw.to_owned());
            let h = r.headers().clone();
            let r = http(tag(r, Some(agent), &Method::POST, PATH)).await;
            assert_eq!(r.status(), 429);
            assert_eq!(r.headers(), &h);
            assert_eq!(
                axum::body::to_bytes(r.into_body(), raw.len())
                    .await
                    .unwrap(),
                raw
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_keeps_the_late_suffix_even_after_a_valid_json_prefix() {
    let mut r = local(403, overflow::CODE, true, None);
    r.headers_mut().remove(header::CONTENT_LENGTH);
    let h = r.headers().clone();
    *r.body_mut() = Body::from_stream(async_stream::stream! {
        yield Ok::<_,std::io::Error>(RAW);
        tokio::time::sleep(Duration::from_secs(2)).await;
        yield Ok("tail");
    });
    let r = http(tag(r, Some(Codex), &Method::POST, PATH)).await;
    assert_eq!(r.status(), 403);
    assert_eq!(r.headers(), &h);
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
        format!("{RAW}tail")
    );
}

#[tokio::test]
async fn a_read_failure_preserves_the_prefix_and_the_error() {
    let mut r = local(403, overflow::CODE, true, None);
    let h = r.headers().clone();
    *r.body_mut() = Body::from_stream(futures_util::stream::iter([
        Ok(Bytes::from_static(b"prefix")),
        Err(std::io::Error::other("failed")),
    ]));
    let r = http(tag(r, Some(Codex), &Method::POST, PATH)).await;
    assert_eq!(r.status(), 403);
    assert_eq!(r.headers(), &h);
    let mut data = r.into_body().into_data_stream();
    assert_eq!(data.next().await.unwrap().unwrap(), "prefix");
    assert!(data.next().await.unwrap().is_err());
}

#[tokio::test]
async fn success_returns_without_polling_the_stream() {
    let mut r = local(200, overflow::CODE, true, None);
    let h = r.headers().clone();
    *r.body_mut() = Body::from_stream(futures_util::stream::poll_fn(
        |_| -> std::task::Poll<Option<std::io::Result<Bytes>>> { panic!("polled success") },
    ));
    let r = http(tag(r, Some(Codex), &Method::POST, PATH)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers(), &h);
}

#[tokio::test]
async fn key_verdicts_stop_except_the_abuse_limiter() {
    use KeyError::*;
    let cfg = crate::proxy::tests::proxy_test_config("tool-keys");
    for key in [
        Missing,
        Ambiguous,
        WrongType,
        Revoked,
        Expired,
        ShareRestricted,
        DailyLimit(1_800_000_000_000),
        Invalid,
        Inactive,
        Limited(Duration::from_secs(120)),
    ] {
        let r = key.response(&cfg, KeySite::Gateway, PATH);
        let h = r.headers().clone();
        let original = key.response(&cfg, KeySite::Gateway, PATH);
        let raw = axum::body::to_bytes(original.into_body(), 4096)
            .await
            .unwrap();
        let r = http(tag(r, Some(Codex), &Method::POST, PATH)).await;
        if matches!(key, Limited(_)) {
            assert!(!h.contains_key("x-should-retry"));
            assert_eq!(r.status(), 429);
            assert_eq!(r.headers(), &h);
            assert_eq!(
                axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
                raw
            );
        } else {
            assert_eq!(h["x-should-retry"], "false");
            assert_eq!(r.status(), 400);
            let doc: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(
                axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
                doc["message"].as_str().unwrap()
            );
        }
    }
}

#[tokio::test]
async fn market_only_changes_codex_payment_key_and_permission_refusals() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    let state = proxy_test_state(&proxy_test_config("market-tools"), Arc::default());
    let (mut parts, _) = Request::post(MESSAGES)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    parts.headers = fixture("claude-code/2.1.329.json", 0);
    let r = local(404, "share_address_unknown", true, None);
    let h = r.headers().clone();
    check(market(r, &state, &parts).await, h, 404, None).await;
    for (headers, codex) in [
        (codex(), true),
        (fixture("opencode/1.19.6.json", 1), false),
        (fixture("claude-code/2.1.329.json", 0), false),
        (fixture("negative/2026-11-30.json", 1), false),
        (fixture("negative/2026-11-30.json", 3), false),
    ] {
        let (mut parts, _) = Request::builder()
            .method("POST")
            .uri(PATH)
            .body(Body::empty())
            .unwrap()
            .into_parts();
        parts.headers = headers;
        for status in [400, 401, 402, 403, 404, 429, 500, 502, 503, 504] {
            let server_error = status >= 500;
            let mut r = local(
                status,
                "market",
                server_error,
                server_error.then_some("14400"),
            );
            r.extensions_mut().clear();
            r.headers_mut().remove("x-share-router-error");
            let h = r.headers().clone();
            let text = codex && (401..=403).contains(&status);
            check(
                market(r, &state, &parts).await,
                h,
                status,
                text.then_some(Rewrite::Text),
            )
            .await;
        }
    }
}

#[tokio::test]
async fn buyer_entry_covers_early_auth_and_an_unfunded_purchase() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use crate::token_market::inference;
    let state = proxy_test_state(&proxy_test_config("market-codex"), Arc::default());
    let (id, key) = inference::tests::issue(&state).await;
    {
        let c = state.store.conn.lock().await;
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        c.execute(
            "UPDATE token_market_keys SET allow_web_search=0 WHERE id=?1",
            crate::db::params![id],
        )
        .unwrap();
    }
    for auth in [false, true] {
        let mut request = Request::builder().method("POST").uri(PATH);
        *request.headers_mut().unwrap() = codex();
        if auth {
            request = request.header("x-api-key", &key);
        }
        let r = inference::handle(
            state.clone(),
            request
                .header(header::ACCEPT_LANGUAGE, "zh-CN")
                .body(Body::from(
                    r#"{"model":"m","input":"find it","tools":[{"type":"web_search"}]}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(r.status(), 400);
        assert_eq!(
            r.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        let text = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        if auth {
            assert_eq!(text, "免费试用不含联网搜索。充值 $0.10 以上就能继续用。");
        } else {
            assert!(text.starts_with(b"No API key was sent."));
            assert!(text.ends_with(b"/token-market/"));
        }
    }
}
