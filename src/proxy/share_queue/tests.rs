use super::*;

fn grant(daily: i64, limit: usize) -> DailyGrant {
    DailyGrant {
        entitlement: "test".into(),
        daily,
        limit,
    }
}

fn attempt<'a>(
    registry: &'a Arc<ShareRequestRegistry>,
    email: &'a str,
    grant: &'a DailyGrant,
) -> Attempt<'a> {
    Attempt {
        registry,
        share: "test-fairness",
        email,
        grant,
        request_id: email,
        started: Clock::now(),
        dispatch: None,
        ticket: None,
        personal: false,
        missed: false,
    }
}

#[tokio::test(start_paused = true)]
async fn a_first_request_beats_both_heavy_buyers_and_a_later_request_from_the_same_buyer() {
    let registry = Arc::new(ShareRequestRegistry::default());
    let big = grant(90, 9);
    let small = grant(30, 5);
    let mut running: Vec<_> = (0..3)
        .map(|_| attempt(&registry, "a", &big).take("codex", 4).unwrap())
        .collect();
    let _b = attempt(&registry, "b", &big).take("claude", 4).unwrap();
    let mut a = attempt(&registry, "a", &big);
    let mut b = attempt(&registry, "b", &big);
    let mut c = attempt(&registry, "c", &small);
    let mut later = attempt(&registry, "c", &small);
    for t in [&mut a, &mut b, &mut c, &mut later] {
        assert!(t.take("codex", 4).is_err());
    }
    // Release before the receiver is first polled. No additional wake is needed.
    drop(running.pop());
    assert!(c.ticket.as_mut().unwrap().changed.has_changed().unwrap());
    assert!(a.take("codex", 4).is_err());
    assert!(b.take("claude", 4).is_err());
    assert!(later.take("gemini", 4).is_err());
    assert!(
        registry
            .try_acquire("market", "test-fairness", None, 4, None, None)
            .is_err()
    );
    let _first = c.take("codex", 4).unwrap();
    drop(c);
    assert_eq!(registry.snapshot().await.active_requests, 4);
}

#[tokio::test(start_paused = true)]
async fn quiet_buyers_can_borrow_up_to_n_but_leave_the_last_slot_for_ten_minutes() {
    let registry = Arc::new(ShareRequestRegistry::default());
    let g = grant(15, 4);
    let mut running: Vec<_> = (0..4)
        .map(|_| attempt(&registry, "a", &g).take("codex", 4).unwrap())
        .collect();
    let mut over = attempt(&registry, "a", &g);
    assert!(over.take("codex", 4).is_err() && over.personal);
    drop(over);
    drop(running.pop());
    drop(attempt(&registry, "b", &g).take("codex", 4).unwrap());
    tokio::time::advance(RECENT - Duration::from_secs(1)).await;
    let mut last = attempt(&registry, "a", &g);
    assert!(last.take("codex", 4).is_err() && !last.personal);
    assert_eq!(
        last.ticket.as_ref().unwrap().reconsider,
        Some(Clock::now() + Duration::from_secs(1))
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(last.take("codex", 4).is_ok());
}

#[tokio::test(start_paused = true)]
async fn weights_take_priority_over_arrival_then_cancellation_unblocks_the_next_ticket() {
    let registry = Arc::new(ShareRequestRegistry::default());
    let big = grant(105, 10);
    let small = grant(15, 4);
    let _large: Vec<_> = (0..7)
        .map(|_| attempt(&registry, "a", &big).take("codex", 10).unwrap())
        .collect();
    let _small = attempt(&registry, "b", &small).take("codex", 10).unwrap();
    let other = registry
        .try_acquire("free", "test-fairness", None, 10, None, None)
        .unwrap();
    let mut first = attempt(&registry, "b", &small);
    let mut second = attempt(&registry, "a", &big);
    assert!(first.take("codex", 10).is_err());
    assert!(second.take("codex", 10).is_err());
    drop(other);
    assert!(first.take("codex", 10).is_err()); // b has its 1, a is below 8
    drop(second);
    assert!(first.take("codex", 10).is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_ticket_returns_both_queue_slots_and_never_starts_a_watchdog() {
    let registry = Arc::new(ShareRequestRegistry::default());
    let g = grant(30, 5);
    let _running = registry
        .try_acquire("other", "test-fairness", None, 1, None, None)
        .unwrap();
    let mut waiting = Vec::new();
    for email in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        for _ in 0..8 {
            let mut t = attempt(&registry, email, &g);
            assert!(t.take("codex", 1).is_err() && t.ticket.is_some());
            waiting.push(t);
        }
        let mut extra = attempt(&registry, email, &g);
        assert!(extra.take("codex", 1).is_err() && extra.ticket.is_none());
    }
    let mut ninth = attempt(&registry, "i", &g);
    assert!(ninth.take("codex", 1).is_err() && ninth.ticket.is_none());
    drop(waiting.pop());
    assert!(ninth.take("codex", 1).is_err() && ninth.ticket.is_some());
    assert_eq!(registry.snapshot().await.active_requests, 1);
    drop(waiting);
    drop(ninth);
    assert!(registry.lock().lines["test-fairness"].waiting.is_empty());
}

#[tokio::test(start_paused = true)]
async fn unlimited_and_exclusive_leases_do_not_create_lines() {
    let registry = Arc::new(ShareRequestRegistry::default());
    let _first = registry
        .try_acquire("whole", "s", None, 1, Some("a"), None)
        .unwrap();
    let err = registry
        .try_acquire("second", "s", None, 1, Some("a"), None)
        .unwrap_err();
    assert_eq!(
        err,
        ConcurrencyLimitExceeded {
            current: 1,
            limit: 1
        }
    );
    let _more = registry
        .try_acquire("unlimited", "s", None, -1, Some("a"), None)
        .unwrap();
    assert!(registry.lock().lines.is_empty());
}

#[tokio::test(start_paused = true)]
async fn daily_busy_is_retryable_in_all_protocols_and_cannot_buy_overflow() {
    for app in ["codex", "claude", "gemini"] {
        for personal in [false, true] {
            let r = busy_response(
                app,
                "r",
                ConcurrencyLimitExceeded {
                    current: 4,
                    limit: 4,
                },
                personal,
                !personal,
                None,
            );
            assert_eq!(r.status(), 429);
            assert_eq!(r.headers()[header::RETRY_AFTER], "5");
            assert!(!overflow::refused(r.status(), r.headers()));
            assert!(r.extensions().get::<overflow::Pending>().is_none());
            assert_eq!(
                llm_error_kind(r.status(), r.headers()).as_deref(),
                Some("concurrency_limited")
            );
            let code = if personal {
                "tokenswitch_user_concurrency_limit_exceeded"
            } else {
                "tokenswitch_share_concurrency_limit_exceeded"
            };
            assert_eq!(r.headers()["x-tokenswitch-error-code"], code);
            if app == "claude" {
                assert_eq!(r.headers()["x-should-retry"], "true");
            }
            let raw = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
            let body: Value = serde_json::from_slice(&raw).unwrap();
            let error = &body["error"];
            assert!(error["message"].as_str().unwrap().contains(if personal {
                "your concurrent"
            } else {
                "这个 Share 现在很忙"
            }));
            if app == "gemini" {
                assert_eq!(error["status"], "RESOURCE_EXHAUSTED");
                assert_eq!(error["code"], 429);
                assert_eq!(error["details"][0]["metadata"]["retryable"], "true");
            } else {
                assert_eq!(error["code"], code);
                assert_eq!(error["details"]["retryable"], true);
            }
        }
    }
}

#[test]
fn a_buyers_own_full_slots_are_counted_apart_from_the_success_rate() {
    let c = crate::test_support::database().unwrap();
    let share = "own-limit-count";
    let parts = |path: &str| {
        let request = axum::http::Request::post(path).body(()).unwrap();
        request.into_parts().0
    };
    count_own_limit(&parts("/v1/responses"), share, "Ann@example.org");
    count_own_limit(
        &parts("/v1/messages/count_tokens"),
        share,
        "Ann@example.org",
    );
    crate::share_daily::service_counts::flush(&c, chrono::Utc::now().timestamp_millis());
    let rows: Vec<(String, [i64; 4])> = c
        .prepare("SELECT caller,served,limited,failed,skipped FROM share_service_hours WHERE share_id=?1")
        .unwrap()
        .query_map(crate::db::params![share], |r| {
            Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?]))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, [("ann@example.org".to_owned(), [0, 0, 0, 1])]);
}
