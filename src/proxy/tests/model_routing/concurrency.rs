use super::*;

const CODE: &str = "x-tokenswitch-error-code";
const FULL: &str = "tokenswitch_share_concurrency_limit_exceeded";
const BODY: &str = " { \"error\": {\"code\": \"tokenswitch_share_concurrency_limit_exceeded\"} }\n";

impl QueueFixture {
    pub(super) async fn occupy_share(&self, share: &str, email: &str) -> ShareConcurrencyPermit {
        let proxy = &self.state.proxy;
        let route = proxy.route_by_share_id(share).await.unwrap();
        proxy
            .set_route_with_kind(
                share.into(),
                route.backend,
                RouteKind::Share,
                route.installation_id,
                None,
                Some(share.into()),
                None,
                false,
                1,
                None,
            )
            .await;
        proxy
            .try_acquire_share_permit("running", share, Some("codex"), 1, Some(email))
            .await
            .unwrap()
    }
}

fn json_headers(code: Option<&'static str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(code) = code {
        headers.insert(CODE, HeaderValue::from_static(code));
    }
    headers
}

async fn full_with_backup(status: u16, headers: HeaderMap, body: &'static str) -> QueueFixture {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::CONFLICT;
    statuses[1] = StatusCode::from_u16(status).unwrap();
    let f = QueueFixture::with_replies(
        [true; 6],
        statuses,
        (json_headers(Some(FULL)), BODY),
        (headers, body),
    )
    .await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f
}

async fn assert_full(r: Response) {
    assert_eq!(r.status(), 409);
    assert_eq!(r.headers()[CODE], FULL);
    assert!(!r.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
        BODY
    );
}

#[tokio::test]
async fn router_refusal_never_reaches_the_full_share_and_the_session_stays_on_the_backup() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let permit = f.occupy_share("queue-0", "other@example.com").await;
    assert_eq!(f.request_in_session(Some("keep")).await.status(), 200);
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
    let first = &f.quota_attempts().await[0];
    assert_eq!(
        (first.outcome, first.status_code, first.reason),
        ("response", Some(409), Some("busy"))
    );
    drop(permit);
    assert_eq!(f.request_in_session(Some("keep")).await.status(), 200);
    assert_eq!(f.counts(), [0, 2, 0, 0, 0, 0]);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 2, 0, 0, 0, 0]);
}

#[tokio::test]
async fn retryable_failures_keep_the_original_409_but_a_request_error_wins() {
    for (status, body, reason) in [
        (502, "bad gateway", None),
        (429, "slow down", None),
        (
            400,
            r#"{"error":{"code":"invalid_encrypted_content"}}"#,
            Some("history"),
        ),
        (
            404,
            r#"{"error":{"code":"model_not_found"}}"#,
            Some("no_model"),
        ),
        (400, r#"{"error":{"code":"bad_input"}}"#, None),
    ] {
        let mut headers = json_headers(None);
        if status == 429 {
            headers.insert(header::RETRY_AFTER, HeaderValue::from_static("17"));
        }
        let f = full_with_backup(status, headers, body).await;
        let r = f.request().await;
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
        let last = &f.quota_attempts().await[1];
        assert_eq!((last.status_code, last.reason), (Some(status), reason));
        if status == 400 && reason.is_none() {
            assert_eq!(r.status(), 400);
            assert_eq!(
                axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
                body
            );
        } else {
            assert_full(r).await;
        }
    }
}

#[tokio::test]
async fn the_last_full_share_supplies_the_entire_refusal() {
    let code = "tokenswitch_user_concurrency_limit_exceeded";
    let f = full_with_backup(409, json_headers(Some(code)), "second").await;
    let r = f.request().await;
    assert_eq!(r.status(), 409);
    assert_eq!(r.headers()[CODE], code);
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
        "second"
    );
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
}

#[tokio::test]
async fn unrelated_conflicts_stay_on_the_first_share_even_if_the_body_says_full() {
    for code in [
        None,
        Some("previous_response_not_found"),
        Some("response_in_progress"),
        Some("cursor_continuation_in_progress"),
        Some("value_quota_busy"),
        Some(FULL),
    ] {
        let mut headers = json_headers(code);
        if code == Some(FULL) {
            headers.append(CODE, HeaderValue::from_static("response_in_progress"));
        }
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = StatusCode::CONFLICT;
        let f = QueueFixture::with_responses([true; 6], statuses, headers, BODY, None).await;
        let r = f.request().await;
        assert_eq!(r.status(), 409, "{code:?}");
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096).await.unwrap(),
            BODY
        );
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn a_cooling_backup_gets_one_attempt_after_a_full_share() {
    for status in [200, 502] {
        let f = full_with_backup(status, HeaderMap::new(), "").await;
        f.open(1);
        let r = f.request().await;
        if status == 200 {
            assert_eq!(r.status(), 200);
        } else {
            assert_full(r).await;
        }
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
        let attempts = f.quota_attempts().await;
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[1].status_code, Some(status));
    }
}

#[tokio::test]
async fn a_single_share_preserves_the_direct_conflict() {
    let mut headers = json_headers(Some(FULL));
    headers.insert(
        header::DATE,
        HeaderValue::from_static("Tue, 29 Dec 2026 10:00:00 GMT"),
    );
    headers.insert("x-request-id", HeaderValue::from_static("client-id"));
    let f = QueueFixture::with_responses([true; 6], [StatusCode::CONFLICT; 6], headers, BODY, None)
        .await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let call = |host| call_with_key(&f, host, "/v1/responses", Some(&f.token));
    // Compare the same fixed Client response under the gateway's usual CORS
    // policy. Only the Router's per-request ingress ID differs between calls.
    let mut direct = with_unified_api_cors(call("queue-0").await);
    let mut routed = call("api").await;
    for r in [&mut direct, &mut routed] {
        assert!(
            r.headers_mut()
                .remove("x-tokenswitch-ingress-request-id")
                .is_some()
        );
    }
    assert_eq!(routed.headers(), direct.headers());
    assert_full(direct).await;
    assert_full(routed).await;
    assert_eq!(f.counts(), [2, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn image_submissions_switch_before_returning_headers() {
    for stream in [false, true] {
        let mut headers = json_headers(None);
        let body = if stream {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            "event: image_generation.completed\ndata: {\"data\":[{\"b64_json\":\"iVBORw0KGgo=\"}]}\n\n"
        } else {
            r#"{"data":[{"b64_json":"iVBORw0KGgo="}]}"#
        };
        let f = QueueFixture::with_replies(
            [true; 6],
            [StatusCode::OK; 6],
            (HeaderMap::new(), ""),
            (headers, body),
        )
        .await;
        // An active image holds an image slot and a Share slot. Only streaming
        // submissions check the image slot. Fill the Share for the JSON path.
        let _image = f
            .state
            .proxy
            .try_acquire_image_permit("queue-0", 1)
            .await
            .unwrap();
        let _share = if stream {
            None
        } else {
            Some(f.occupy_share("queue-0", "other@example.com").await)
        };
        let r = image_request(&f, stream).await;
        assert_eq!(r.status(), 200);
        assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
        let attempts = f.quota_attempts().await;
        assert_eq!(
            (attempts[0].status_code, attempts[0].reason),
            (Some(409), Some("busy"))
        );
        assert_eq!(attempts[1].status_code, Some(200));
        let bytes = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("iVBORw0KGgo="));
    }
}
