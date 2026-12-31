use super::*;
use crate::ingress_context::{
    INTERNAL_INGRESS_ERROR_HEADER as ERROR, INTERNAL_INGRESS_SERVER_TIME_MS_HEADER as TIME,
};

#[test]
fn public_internal_headers_are_never_forwarded_even_on_probe_paths() {
    for name in [
        ERROR,
        TIME,
        crate::ingress_context::INTERNAL_INGRESS_AGE_MS_HEADER,
        "x-tokenswitch-internal-other",
    ] {
        assert!(is_internal_share_context_header(name));
        assert!(should_strip_direct_proxy_internal_header(name, true));
        assert!(should_strip_direct_proxy_internal_header(name, false));
    }
}

#[tokio::test]
async fn only_freshness_rejections_can_reset_the_originating_clock() {
    let state = proxy_test_state(&proxy_test_config("clock-replies"), Arc::default());
    let clock = &state.store.client_clock;
    let now = || Utc::now().timestamp_millis();
    let reply = |status: u16, reason: &str, time: &str| {
        let response = axum::http::Response::builder()
            .status(status)
            .header(ERROR, reason)
            .header(TIME, time)
            .body(Vec::<u8>::new())
            .unwrap();
        clock.observe_response("a", &response.into());
    };
    for (status, reason, time) in [
        (200, "expired", now().to_string()),
        (401, "invalid_signature", now().to_string()),
        (401, "expired", "invalid".into()),
        (401, "future_timestamp", (now() - 61_000).to_string()),
    ] {
        reply(status, reason, &time);
        assert_eq!(clock.offset("a", now()), None);
    }
    reply(401, "expired", &(now() + 40_000).to_string());
    assert!(clock.offset("a", now()).unwrap() > 35_000);
    reply(401, "future_timestamp", &(now() - 11_200).to_string());
    assert!(clock.offset("a", now()).unwrap() <= -11_200);
    assert_eq!(clock.offset("b", now()), None);
}

#[test]
fn every_ingress_signer_including_ws_interrupt_uses_the_installation_clock() {
    for (source, count) in [
        (include_str!("../../proxy.rs"), 2),
        (include_str!("../../api.rs"), 1),
        (include_str!("../client_connection.rs"), 1),
        (include_str!("../responses_ws.rs"), 1),
    ] {
        let writes: Vec<_> = source
            .lines()
            .filter(|line| line.contains("issued_at_ms:") || line.contains(".issued_at_ms ="))
            .collect();
        assert_eq!(writes.len(), count);
        assert!(
            writes
                .iter()
                .all(|line| line.contains("client_clock.issued_at_ms("))
        );
    }
}

// In-process Client. Read the actual signed wire payload and respond once.
async fn fake_client(state: &ServerState, route: &RouteEntry, offset: i64) -> StatusCode {
    use crate::ingress_context::{INGRESS_CONTEXT_HEADER, IngressContext};
    let req = with_signed_ingress_context(
        state,
        state.proxy_http.post("http://127.0.0.1:1/v1/messages"),
        route,
        "share-a.router.test".into(),
        &Uuid::new_v4().to_string(),
        None,
        None,
        &axum::http::Method::POST,
        b"{}",
        None,
    )
    .await
    .unwrap()
    .build()
    .unwrap();
    let encoded = req.headers()[INGRESS_CONTEXT_HEADER].as_bytes();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .unwrap();
    let ctx: IngressContext = serde_json::from_slice(&bytes).unwrap();
    let server_ms = Utc::now().timestamp_millis() + offset;
    let reason = match server_ms - ctx.issued_at_ms {
        ..=-5001 => "future_timestamp",
        30001.. => "expired",
        _ => return StatusCode::OK,
    };
    let mut headers = HeaderMap::new();
    headers.insert(ERROR, HeaderValue::from_static(reason));
    headers.insert(TIME, server_ms.to_string().parse().unwrap());
    let response = ingress_rejection_response(
        state,
        StatusCode::UNAUTHORIZED,
        &headers,
        route,
        "/v1/messages",
        None,
    )
    .unwrap();
    assert_eq!(response.headers()[header::RETRY_AFTER], "5");
    response.status()
}

#[tokio::test]
async fn client_time_window_handles_skew_cold_start_and_clock_corrections() {
    let mut state = proxy_test_state(&proxy_test_config("client-clock-window"), Arc::default());
    let key = ed25519_dalek::SigningKey::from_bytes(&[13; 32]);
    let id = state
        .store
        .register_installation(
            signed_registration_request(&key, "nonce-client-clock-window"),
            crate::models::ClientMetadata {
                ip: None,
                country_code: None,
            },
        )
        .await
        .unwrap()
        .installation_id;
    state
        .proxy
        .set_route_with_kind(
            "share-a".into(),
            "127.0.0.1:1".into(),
            RouteKind::Share,
            Some(id.clone()),
            None,
            Some("share-a".into()),
            Some("Share A".into()),
            false,
            -1,
            None,
        )
        .await;
    let route = state.proxy.route_by_share_id("share-a").await.unwrap();
    assert_eq!(
        fake_client(&state, &route, -11_200).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fake_client(&state, &route, -11_200).await, StatusCode::OK);
    for offset in [
        -55_000, -11_200, -5_100, -2_000, 0, 31_000, 55_000, -11_000, 40_000,
    ] {
        state.store.client_clock = Default::default();
        let now = Utc::now().timestamp_millis();
        state
            .store
            .client_clock
            .record_tunnel(&id, now + offset, now);
        assert_eq!(
            fake_client(&state, &route, offset).await,
            StatusCode::OK,
            "{offset}"
        );
        if matches!(offset, -11_000 | 40_000) {
            let _first = fake_client(&state, &route, 0).await;
            assert_eq!(fake_client(&state, &route, 0).await, StatusCode::OK);
        }
    }
}
