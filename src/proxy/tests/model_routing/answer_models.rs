use super::*;

impl QueueFixture {
    pub(super) async fn fix_answer_models(&self) {
        self.state.store.conn.lock().await.execute_batch(
            "UPDATE shares SET provider_model_policies_json = json_object(
                'codex', json_object('providerId','fixture-provider','supportedApps',json_array('codex'),
                                     'policy', json_object('mode','single','upstreamModel','codex-' || share_id)),
                'claude', json_object('providerId','fixture-provider','supportedApps',json_array('claude'),
                                      'policy', json_object('mode','single','upstreamModel','claude-' || share_id))
            )",
        ).unwrap();
    }

    async fn codex_resolution(&self) -> UserModelRouteResolution {
        self.state
            .store
            .dry_run_agent_model_route("owner@example.com", "codex", "fixture-model", None)
            .await
            .unwrap()
            .0
            .unwrap()
    }
}

#[tokio::test]
async fn only_accessible_targets_have_a_fixed_model() {
    use crate::store::ModelRoutePrimaryUnavailable::{AppUnavailable, Missing, Unauthorized};
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.fix_answer_models().await;
    let route = f.codex_resolution().await;
    assert_eq!(route.fixed_model.as_deref(), Some("codex-queue-0"));
    assert_eq!(
        route.candidates[0].fixed_model.as_deref(),
        Some("codex-queue-1")
    );

    for (change, reason) in [
        (
            "UPDATE shares SET owner_email='other@example.com'",
            Unauthorized,
        ),
        ("UPDATE shares SET enabled_codex=0", AppUnavailable),
        ("DELETE FROM shares", Missing),
    ] {
        f.state
            .store
            .conn
            .lock()
            .await
            .execute(
                &format!("{change} WHERE share_id IN ('queue-0','queue-1')"),
                [],
            )
            .unwrap();
        let route = f.codex_resolution().await;
        assert_eq!(route.primary_unavailable, Some(reason));
        assert_eq!(route.candidates[0].unavailable, Some(reason));
        assert!(route.fixed_model.is_none() && route.candidates[0].fixed_model.is_none());
    }
    assert_eq!(f.request().await.status(), 200);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts[0].outcome, "missing");
    assert!(attempts[..2].iter().all(|a| a.answer_model.is_none()));
    assert_eq!(attempts[2].answer_model.as_deref(), Some("codex-queue-2"));
}

#[tokio::test]
async fn a_restricted_key_carries_only_the_permitted_backups_model() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.fix_answer_models().await;
    let store = &f.state.store;
    let mut key = store
        .resolve_user_api_token(&f.token, "share:invoke")
        .await
        .unwrap()
        .unwrap();
    key.share_ids = vec!["queue-1".into()];
    let route = store
        .resolve_agent_model_route(
            &key.user_id,
            &key.email,
            "codex",
            "fixture-model",
            None,
            None,
            Some(&key),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(route.fixed_model.is_none());
    assert_eq!(
        route.candidates[0].fixed_model.as_deref(),
        Some("codex-queue-1")
    );
    assert!(
        route.candidates[1..]
            .iter()
            .all(|c| c.fixed_model.is_none())
    );
}

#[tokio::test]
async fn absent_invalid_or_matching_models_never_stop_forwarding_or_add_a_field() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for raw in [
        None,
        Some(""),
        Some("{broken"),
        Some(r#"{"claude":{"policy":{"mode":"single","upstreamModel":"other"}}}"#),
        Some(r#"{"codex":{"policy":{"mode":"single"}}}"#),
        Some(r#"{"codex":{"policy":{"mode":"single","upstreamModel":" \t "}}}"#),
        Some(r#"{"codex":{"policy":{"mode":"single","upstreamModel":{}}}}"#),
        Some(r#"{"codex":{"policy":{"mode":"single","upstreamModel":"\ud800"}}}"#),
        Some(r#"{"codex":{"policy":{"mode":"passthrough","upstreamModel":"ignored"}}}"#),
        Some(r#"{"codex":{"policy":{"mode":"single","upstreamModel":" fixture-model\t"}}}"#),
    ] {
        f.state
            .store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE shares SET provider_model_policies_json=?1",
                crate::db::params![raw],
            )
            .unwrap();
        assert_eq!(f.request().await.status(), 200, "{raw:?}");
        assert_eq!(f.take_seen(), [(0, "/v1/responses".into(), false)]);
        let trace = serde_json::to_value(f.quota_attempts().await).unwrap();
        assert_eq!(trace[0]["statusCode"], 200);
        assert!(trace[0].get("answerModel").is_none(), "{raw:?}");
    }
}

#[tokio::test]
async fn failover_keeps_each_model_from_dispatch_and_omits_the_skipped_target() {
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::BAD_GATEWAY;
    let f = QueueFixture::new([true, false, true, true, true, true], statuses).await;
    f.fix_answer_models().await;
    let hold = f.backup_headers_gate.write().await;
    let call = f.at_target(2, f.request()).await;
    let live = serde_json::to_value(f.quota_attempts().await).unwrap();
    assert_eq!(live[0]["statusCode"], 502);
    assert_eq!(live[0]["answerModel"], "codex-queue-0");
    assert_eq!(live[1]["outcome"], "offline");
    assert!(live[1].get("answerModel").is_none());
    assert_eq!(live[2]["outcome"], "waiting");
    assert_eq!(live[2]["answerModel"], "codex-queue-2");
    f.state
        .store
        .conn
        .lock()
        .await
        .execute("UPDATE shares SET provider_model_policies_json=NULL", [])
        .unwrap();
    drop(hold);
    assert_eq!(call.await.status(), 200);
    let done = serde_json::to_value(f.quota_attempts().await).unwrap();
    assert_eq!(done[2]["statusCode"], 200);
    for i in 0..3 {
        assert_eq!(done[i]["answerModel"], live[i]["answerModel"]);
    }
}

#[tokio::test]
async fn bad_request_keeps_the_trimmed_case_sensitive_model() {
    let f = QueueFixture::new([true; 6], [StatusCode::BAD_REQUEST; 6]).await;
    f.state.store.conn.lock().await.execute(
        r#"UPDATE shares SET provider_model_policies_json='{"codex":{"policy":{"mode":"single","upstreamModel":" Fixture-model\t"}}}'"#, [],
    ).unwrap();
    assert_eq!(f.request().await.status(), 400);
    let trace = serde_json::to_value(f.quota_attempts().await).unwrap();
    assert_eq!(trace[0]["statusCode"], 400);
    assert_eq!(trace[0]["answerModel"], "Fixture-model");
}

#[tokio::test]
async fn token_counts_record_the_claude_policy() {
    let f = token_counts::fixture(500).await;
    f.fix_answer_models().await;
    assert_eq!(
        f.reached("/v1/messages/count_tokens?beta=true", "count")
            .await,
        [0, 1]
    );
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts[0].answer_model.as_deref(), Some("claude-queue-0"));
    assert_eq!(attempts[1].answer_model.as_deref(), Some("claude-queue-1"));
}

#[tokio::test]
async fn unified_websocket_turn_records_its_model() {
    let mut f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    f.fix_answer_models().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(responses::endpoint(&mut f, true).await)
        .await
        .unwrap();
    responses::complete(&mut ws).await;
    assert_eq!(
        f.quota_attempts().await[0].answer_model.as_deref(),
        Some("codex-queue-0")
    );
}
