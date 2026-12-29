use super::*;

const COUNT: &str = "/v1/messages/count_tokens?beta=true";
const TALK: &str = "/v1/messages?beta=true";
const OWNER: &str = "owner@example.com";

/// `queue-0` first, `queue-1` as the backup, for Claude requests.
async fn fixture(primary: u16) -> QueueFixture {
    let mut headers = HeaderMap::new();
    if primary == 429 {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
    }
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::from_u16(primary).unwrap();
    let mut f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET enabled_claude=1 WHERE share_id IN ('queue-0','queue-1');
            INSERT INTO share_bindings(share_id,app_type,provider_id)
            VALUES('queue-0','claude','fixture-provider'),('queue-1','claude','fixture-provider');",
        )
        .unwrap();
    let route = UserModelRouteInput {
        strategy: Default::default(),
        app_type: "claude".into(),
        requested_model: "*".into(),
        target_share_id: "queue-0".into(),
        candidates: vec!["queue-1".into()],
    };
    let profile = f
        .state
        .store
        .replace_user_model_routing(&f.config, OWNER, 1, vec![route], &HashSet::new())
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
    f
}

impl QueueFixture {
    /// Sends one request and returns the Shares it reached, in order.
    async fn reached(&self, path: &str, session: &str) -> Vec<usize> {
        self.seen.lock().unwrap().clear();
        let response = self
            .send_with_headers(path, &[("x-claude-code-session-id", session)])
            .await;
        axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|(index, ..)| *index).collect()
    }
}

#[tokio::test]
async fn a_failed_token_count_does_not_move_the_conversation() {
    let f = fixture(200).await;
    assert_eq!(f.reached(TALK, "s").await, [0]);
    f.primary_status.store(500, AtomicOrdering::SeqCst);
    assert_eq!(f.reached(COUNT, "s").await, [0, 1]);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.reached(TALK, "s").await, [0], "same conversation");
    assert_eq!(f.reached(TALK, "new").await, [0], "new conversation");
}

#[tokio::test]
async fn failed_token_counts_do_not_pause_the_share_for_conversations() {
    let mut moved = Vec::new();
    for (status, counts) in [(429, 1), (500, 3), (403, 3)] {
        let f = fixture(status).await;
        for n in 0..counts {
            assert_eq!(f.reached(COUNT, &format!("c{n}")).await, [0, 1]);
        }
        f.primary_status.store(200, AtomicOrdering::SeqCst);
        if f.reached(TALK, "new").await != [0] {
            moved.push(status);
        }
    }
    assert!(moved.is_empty(), "moved after {moved:?}");
}

#[tokio::test]
async fn an_answered_token_count_does_not_hide_failing_answers() {
    let f = fixture(500).await;
    for n in 0..3 {
        assert_eq!(f.reached(TALK, &format!("t{n}")).await, [0, 1]);
        f.primary_status.store(200, AtomicOrdering::SeqCst);
        assert_eq!(f.reached(COUNT, "count").await, [0]);
        f.primary_status.store(500, AtomicOrdering::SeqCst);
    }
    assert_eq!(
        f.reached(TALK, "after").await,
        [1],
        "three failures pause it"
    );
}
