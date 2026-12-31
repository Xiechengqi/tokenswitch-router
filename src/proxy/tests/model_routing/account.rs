use super::*;
use crate::db::params;
use serde_json::json;

const ID: &str = "queue-0";
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345);
const RAW: &str = "private-account-id";

async fn run(f: &QueueFixture, sql: &str) {
    f.state.store.conn.lock().await.execute_batch(sql).unwrap();
}

async fn block(f: &QueueFixture, wait: Option<i64>) {
    let until = wait.map(|ms| (Utc::now() + chrono::Duration::milliseconds(ms)).to_rfc3339());
    let runtime = json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true,
        "quota":{"status":"ok","blockedUntil":until}}});
    f.state.store.conn.lock().await.execute(
        "UPDATE shares SET bindings_json='{\"codex\":\"fixture-provider\"}',app_runtimes_json=?1 WHERE share_id='queue-0'",
        params![runtime.to_string()],
    ).unwrap();
}

pub(super) async fn fixture() -> QueueFixture {
    fixture_with_backup(StatusCode::OK).await
}

async fn fixture_with_backup(backup: StatusCode) -> QueueFixture {
    let mut h = HeaderMap::new();
    for (name, val) in [
        ("x-tokenswitch-error-code", "tokenswitch_rate_limited"),
        ("x-tokenswitch-upstream-sent", "1"),
        ("x-should-retry", "true"),
        ("retry-after", "12"),
    ] {
        h.insert(name, HeaderValue::from_static(val));
    }
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::TOO_MANY_REQUESTS;
    statuses[1] = backup;
    let f = QueueFixture::with_responses([true; 6], statuses, h, RAW, None).await;
    enable_outage(&f).await;
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_account=1;
        INSERT INTO share_daily_outages VALUES('queue-0',1,NULL,'share_offline')",
    )
    .await;
    block(&f, Some(3_600_000)).await;
    f
}

pub(super) async fn orders(f: &QueueFixture) -> i64 {
    f.state
        .store
        .conn
        .lock()
        .await
        .query_row("SELECT count(*) FROM token_market_orders", [], |r| r.get(0))
        .unwrap()
}

async fn fund(f: &QueueFixture) {
    let c = f.state.store.conn.lock().await;
    let ts = Utc::now().to_rfc3339();
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES('s','seller@example.org',?1,?1,?1)",
        params![ts],
    )
    .unwrap();
    crate::market_provider_identity::ensure_market_provider_identity_tx(
        &c,
        Some("s"),
        "seller@example.org",
        &ts,
    )
    .unwrap();
    let buyer: String = c
        .query_row(
            "SELECT buyer_user_id FROM share_daily_subscriptions",
            [],
            |r| r.get(0),
        )
        .unwrap();
    crate::market_wallet::credit_verified_topup_tx(&c, &buyer, "topup", 1000, "proof", &ts)
        .unwrap();
}

async fn finish(f: &QueueFixture, mut r: Response) -> Response {
    assert!(r.extensions().get::<overflow::Pending>().is_some());
    r.extensions_mut().insert(overflow::TestOffer);
    refusals::finish(&f.state, PEER, r).await
}

async fn error(r: Response) -> Value {
    assert_eq!(r.status(), 429);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::ACCOUNT);
    let raw = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
    let v: Value = serde_json::from_slice(&raw).unwrap();
    assert!(!v.to_string().contains(RAW));
    assert_eq!(v["code"], overflow::ACCOUNT);
    v
}

async fn credit_outage(f: &QueueFixture, available: Option<bool>) {
    let mut apps = crate::account_credits::spent(Utc::now().timestamp_millis());
    apps.codex.as_mut().unwrap().available = available;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET app_runtimes_json=?1 WHERE share_id=?2",
            params![serde_json::to_string(&apps).unwrap(), ID],
        )
        .unwrap();
    run(f, "UPDATE share_daily_outages SET reason='quota_blocked'").await;
}

#[tokio::test]
async fn a_gateway_request_still_tries_the_share_after_it_runs_out_of_credits() {
    let f = fixture().await;
    // Without a Client availability signal the Share remains a candidate.
    credit_outage(&f, None).await;
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), vec![1, 0, 0, 0, 0, 0]);
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn spent_credits_still_reach_the_share_and_only_opted_in_buyers_pay() {
    for consent in [false, true] {
        let f = fixture().await;
        fund(&f).await;
        credit_outage(&f, Some(false)).await;
        if !consent {
            run(
                &f,
                "UPDATE share_daily_subscriptions SET overflow_account=0",
            )
            .await;
        }
        let r = direct_attempt(&f, &f.token).await;
        assert_eq!(f.counts()[0], 1);
        assert_eq!(r.status(), 429);
        assert_eq!(orders(&f).await, 0);
        if consent {
            let r = finish(&f, r).await;
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()["x-tokenswitch-billing"], "token-market");
        } else {
            assert!(r.extensions().get::<overflow::Pending>().is_none());
            error(refusals::finish(&f.state, PEER, r).await).await;
        }
        assert_eq!(orders(&f).await, i64::from(consent));
    }
}

#[tokio::test]
async fn one_order_survives_recovery_then_share_wins_again() {
    let f = fixture().await;
    fund(&f).await;
    let r = direct_attempt(&f, &f.token).await;
    assert_eq!(r.status(), 429);
    assert_eq!(orders(&f).await, 0);
    run(
        &f,
        "UPDATE shares SET app_runtimes_json='{}'; UPDATE share_daily_outages SET ended_ms=2",
    )
    .await;
    let r = finish(&f, r).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-tokenswitch-billing"], "token-market");
    assert_eq!(overflow::finish(&f.state, PEER, r).await.status(), 200);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    let share = call_with_key(&f, ID, "/v1/responses", Some(&f.token)).await;
    assert_eq!(share.status(), 200);
    assert!(!share.headers().contains_key("x-tokenswitch-billing"));
    assert_eq!(f.counts()[0], 2);
    assert_eq!(orders(&f).await, 1);
    let c = f.state.store.conn.lock().await;
    assert!(crate::token_market::overflow::spent_tx(&c, "sub", 0, None).unwrap() > 0);
    assert_eq!(
        c.query_row("SELECT count(*) FROM share_daily_usage", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn a_full_share_prevents_a_quota_purchase_in_either_order() {
    for full_first in [true, false] {
        let f = quota::fixture(StatusCode::OK, true).await;
        fund(&f).await;
        let _running = f.occupy_share("queue-1", "other@example.com").await;
        let mut rule = quota::rule("*", true);
        if full_first {
            std::mem::swap(&mut rule.target_share_id, &mut rule.candidates[0]);
        }
        f.save_rules(1, vec![rule]).await;
        let r = f.request().await;
        assert_eq!(r.status(), 409);
        assert_eq!(
            r.headers()["x-tokenswitch-error-code"],
            "tokenswitch_share_concurrency_limit_exceeded"
        );
        assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
        let attempts = f.quota_attempts().await;
        let quota = usize::from(full_first);
        assert_eq!(attempts[quota].reason, Some("quota"));
        assert_eq!(attempts[1 - quota].reason, Some("busy"));
        assert_eq!(orders(&f).await, 0);
        // The same exhausted Share alone really does offer a purchase.
        let direct = direct_attempt(&f, &f.token).await;
        assert!(direct.extensions().get::<overflow::Pending>().is_some());
    }
}

#[tokio::test]
async fn a_cooling_share_gets_its_turn_before_a_purchase() {
    let f = fixture().await;
    fund(&f).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.open(1);
    // The first Share has a grant. Its cooling backup still gets to answer.
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert_eq!(orders(&f).await, 0);
    // Even a reported future reset cannot stand in for a fresh refusal
    // when the subscription itself is reachable in a failure cooldown.
    f.save_rules(2, vec![quota::rule("*", false)]).await;
    f.open(0);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    let answer = f.request().await;
    assert_eq!(answer.status(), 200);
    assert!(!answer.headers().contains_key("x-tokenswitch-billing"));
    assert_eq!(f.counts()[0], 2);
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn a_failed_last_resort_still_leaves_the_limited_share_its_purchase() {
    let f = fixture_with_backup(StatusCode::BAD_GATEWAY).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.rate_limit(0, 60).await;
    f.open(1);
    let v = error(f.request().await).await;
    assert!(v["message"].as_str().unwrap().contains("Token Market"));
    assert_eq!(f.counts(), [0, 1, 0, 0, 0, 0]);
    // With no purchase to offer, the real answer reaches the tool.
    run(&f, "UPDATE share_daily_subscriptions SET status='ended'").await;
    assert_eq!(f.request().await.status(), 502);
    assert_eq!(f.counts(), [0, 2, 0, 0, 0, 0]);
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn gateway_prefers_a_backup_and_only_known_future_resets_cover_cooldown() {
    let mut f = fixture().await;
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts(), vec![1, 1, 0, 0, 0, 0]);
    assert_eq!(orders(&f).await, 0);
    let scope = f.target_scope().await;
    assert!(!f.state.store.route_breakers.is_open(&scope, ID));
    let profile = f
        .state
        .store
        .replace_user_model_routing(
            &f.config,
            "owner@example.com",
            1,
            vec![UserModelRouteInput {
                strategy: Default::default(),
                app_type: "codex".into(),
                requested_model: "*".into(),
                target_share_id: ID.into(),
                candidates: vec![],
            }],
            &HashSet::new(),
        )
        .await
        .unwrap();
    f.route_id = profile.routes[0].id.clone();
    // A seller limit can cover a skipped Share only while dispatch is blocked.
    f.rate_limit(0, 60).await;
    let v = error(f.request().await).await;
    assert!(v["message"].as_str().unwrap().contains("Token Market"));
    // Before the outage opens, and for a whole rental, explain it but never buy.
    run(&f, "UPDATE share_daily_subscriptions SET whole=1").await;
    let v = error(f.request().await).await;
    let msg = v["message"].as_str().unwrap();
    assert!(msg.contains("UTC 恢复") && !msg.contains("退款") && !msg.contains("Token Market"));
    run(
        &f,
        "UPDATE share_daily_subscriptions SET whole=0; UPDATE share_daily_outages SET ended_ms=2",
    )
    .await;
    let v = error(f.request().await).await;
    assert!(!v["message"].as_str().unwrap().contains("Token Market"));
    block(&f, None).await;
    assert_eq!(f.request().await.status(), 503);
    block(&f, Some(-1000)).await;
    assert_eq!(f.request().await.status(), 503);
    assert_eq!(f.counts()[0], 1);
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn refusal_only_for_current_buyers_and_preserves_short_retry_advice() {
    let f = fixture().await;
    run(&f, "DELETE FROM share_daily_outages").await;
    for wait in [None, Some(30_000)] {
        block(&f, wait).await;
        let r = direct_attempt(&f, &f.token).await;
        assert!(r.extensions().get::<overflow::Pending>().is_none());
        let r = refusals::finish(&f.state, PEER, r).await;
        assert_eq!(r.headers()[header::RETRY_AFTER], "12");
        assert_eq!(r.headers()["x-should-retry"], "true");
        let v = error(r).await;
        assert_eq!(
            v["message"].as_str().unwrap().contains("预计"),
            wait.is_some()
        );
    }
    run(&f, "UPDATE share_daily_subscriptions SET status='ended'").await;
    let r = call_with_key(&f, ID, "/v1/responses", Some(&f.token)).await;
    assert_eq!(r.status(), 429);
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 1024)
            .await
            .unwrap()
            .as_ref(),
        RAW.as_bytes()
    );
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn opted_out_capped_whole_trial_and_non_text_never_purchase() {
    let f = fixture().await;
    let capped = subscription_key(&f, true).await;
    let r = direct_attempt(&f, &capped).await;
    assert_eq!(r.status(), 429);
    assert!(r.extensions().get::<overflow::Pending>().is_none());
    // Turning it on would not help a capped key, so do not suggest it.
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_account=0",
    )
    .await;
    let r = direct_attempt(&f, &capped).await;
    let v = error(refusals::finish(&f.state, PEER, r).await).await;
    let msg = v["message"].as_str().unwrap();
    assert!(msg.contains("退款") && !msg.contains("按量继续"), "{msg}");
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_account=1",
    )
    .await;
    for path in [
        "/v1/images/generations",
        "/v1/messages/count_tokens",
        "/v1/responses",
    ] {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::empty())
            .unwrap();
        BodyContext::attach(&mut req, PEER);
        if path == "/v1/responses" {
            req.extensions_mut().insert(responses_ws::Turn::first());
        }
        let (parts, _) = req.into_parts();
        let id: String = f
            .state
            .store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT buyer_user_id FROM share_daily_subscriptions",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let r = overflow::client(
            &f.state,
            &parts,
            StatusCode::TOO_MANY_REQUESTS.into_response(),
            (Some(ID), Some(&id), Some("owner@example.com")),
            true,
        )
        .await;
        assert!(r.extensions().get::<overflow::Pending>().is_none());
        error(refusals::finish(&f.state, PEER, r).await).await;
    }
    for (update, paid) in [
        ("overflow_account=0", true),
        ("whole=1,overflow_account=1", false),
        (
            "whole=0,kind='trial',trial_ends_ms=unixepoch()*1000+60000",
            false,
        ),
    ] {
        run(
            &f,
            &format!("UPDATE share_daily_subscriptions SET {update}"),
        )
        .await;
        let r = direct_attempt(&f, &f.token).await;
        assert!(r.extensions().get::<overflow::Pending>().is_none());
        let v = error(refusals::finish(&f.state, PEER, r).await).await;
        let msg = v["message"].as_str().unwrap();
        assert_eq!(msg.contains("退款"), paid);
        assert_eq!(msg.contains("按量继续"), paid);
        assert_eq!(msg.contains("?view=mine&daily=sub&adjust=overflow"), paid);
    }
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn only_pre_output_account_refusals_can_buy() {
    use crate::route_breaker::claude::Limit;
    let f = fixture().await;
    f.primary_status.store(402, AtomicOrdering::SeqCst);
    let r = direct_attempt(&f, &f.token).await;
    assert!(r.extensions().get::<overflow::Pending>().is_some());
    let buyer: String = f
        .state
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT buyer_user_id FROM share_daily_subscriptions",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .body(Body::empty())
        .unwrap();
    BodyContext::attach(&mut req, PEER);
    let (parts, _) = req.into_parts();
    for (code, limit) in [
        (
            "tokenswitch_provider_account_concurrency_limit_exceeded",
            None,
        ),
        ("tokenswitch_user_rate_limited", None),
        ("share_tokens_exhausted", None),
        ("tokenswitch_rate_limited", Some(Limit::Model)),
        ("tokenswitch_rate_limited", Some(Limit::Request)),
    ] {
        let mut r = (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-tokenswitch-error-code", code)],
            RAW,
        )
            .into_response();
        if let Some(limit) = limit {
            r.extensions_mut().insert(limit);
        }
        let r = overflow::client(
            &f.state,
            &parts,
            r,
            (Some(ID), Some(&buyer), Some("owner@example.com")),
            true,
        )
        .await;
        assert!(r.extensions().get::<overflow::Pending>().is_none());
        let r = refusals::finish(&f.state, PEER, r).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()["x-tokenswitch-error-code"], code);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 1024)
                .await
                .unwrap()
                .as_ref(),
            RAW.as_bytes()
        );
    }
    // Requests the account just refused can hold the rest of the quota. That
    // is the account's limit only while the limit is on record.
    for limited in [true, false] {
        if !limited {
            run(
                &f,
                "UPDATE shares SET app_runtimes_json='{}'; UPDATE share_daily_outages SET ended_ms=2",
            )
            .await;
        }
        let r = (
            StatusCode::TOO_MANY_REQUESTS,
            [("x-tokenswitch-error-code", "value_quota_busy")],
            RAW,
        )
            .into_response();
        let r = overflow::client(
            &f.state,
            &parts,
            r,
            (Some(ID), Some(&buyer), Some("owner@example.com")),
            true,
        )
        .await;
        assert_eq!(r.extensions().get::<overflow::Pending>().is_some(), limited);
        if !limited {
            let r = refusals::finish(&f.state, PEER, r).await;
            assert_eq!(r.headers()["x-tokenswitch-error-code"], "value_quota_busy");
        }
    }
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn account_refusal_speaks_each_protocol_and_links_to_the_setting() {
    let f = fixture().await;
    let buyer: String = f
        .state
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT buyer_user_id FROM share_daily_subscriptions",
            [],
            |r| r.get(0),
        )
        .unwrap();
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_account=0",
    )
    .await;
    for path in [
        "/v1/responses",
        "/v1/messages",
        "/v1beta/models/gemini:generateContent",
    ] {
        let (parts, _) = Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::empty())
            .unwrap()
            .into_parts();
        let r = overflow::client(
            &f.state,
            &parts,
            (StatusCode::PAYMENT_REQUIRED, RAW).into_response(),
            (Some(ID), Some(&buyer), Some("owner@example.com")),
            true,
        )
        .await;
        let v = error(refusals::finish(&f.state, PEER, r).await).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("official limit") && msg.contains("UTC 恢复") && msg.contains("按量继续")
        );
        assert!(msg.contains("?view=mine&daily=sub&adjust=overflow"));
        match path {
            "/v1/responses" => assert_eq!(v["error"]["code"], overflow::ACCOUNT),
            "/v1/messages" => assert_eq!(v["error"]["type"], "rate_limit_error"),
            _ => assert_eq!(v["error"]["status"], "RESOURCE_EXHAUSTED"),
        }
    }
    run(&f, "UPDATE share_daily_subscriptions SET overflow_account=1;
        INSERT INTO token_market_products VALUES('fixture-model','gpt-6.3-astra',1,'{\"codex_oauth\":100000}',1)").await;
    let v = error(refusals::finish(&f.state, PEER, direct_attempt(&f, &f.token).await).await).await;
    let msg = v["message"].as_str().unwrap();
    assert!(
        msg.contains("没有可用的供应")
            && msg.contains("UTC 恢复")
            && msg.contains("adjust=overflow"),
        "{v}"
    );
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn balance_and_the_shared_key_ceiling_keep_the_account_error() {
    let f = fixture().await;
    for reason in ["余额不足", "每日上限"] {
        if reason == "每日上限" {
            fund(&f).await;
            run(&f,"INSERT INTO token_market_daily SELECT 'key',id,'source','test',unixepoch()/86400,unixepoch()/86400,
                1,1,0,0,0,1,0,0,0,limit_units,0,0,0,0 FROM token_market_keys").await;
        }
        let r = finish(&f, direct_attempt(&f, &f.token).await).await;
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert!(
            r.headers()[header::RETRY_AFTER]
                .to_str()
                .unwrap()
                .parse::<i64>()
                .unwrap()
                > 3500
        );
        let v = error(r).await;
        let msg = v["message"].as_str().unwrap();
        assert!(
            msg.contains(reason) && msg.contains("UTC 恢复") && msg.contains("adjust=overflow"),
            "{v}"
        );
    }
    assert_eq!(orders(&f).await, 0);
}

mod login;

#[tokio::test]
async fn a_short_breaker_wait_cannot_hide_the_sellers_five_hour_limit() {
    let mut quota = HeaderMap::new();
    quota.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static(overflow::CODE),
    );
    let f = QueueFixture::with_replies(
        [true; 6],
        [StatusCode::FORBIDDEN; 6],
        (HeaderMap::new(), ""),
        (quota, ""),
    )
    .await;
    enable_outage(&f).await;
    run(
        &f,
        "UPDATE share_daily_subscriptions SET overflow_key_id=NULL",
    )
    .await;
    block(&f, Some(18_000_000)).await;
    let mut rule = quota::rule("*", true);
    std::mem::swap(&mut rule.target_share_id, &mut rule.candidates[0]);
    f.save_rules(1, vec![rule]).await;
    f.rate_limit(0, 20).await;
    // First the cooldown is checked after the loop. Once quota is known the
    // order reverses and the final 403 returns directly.
    for _ in 0..2 {
        let r = f.request().await;
        assert_eq!(r.status(), 403);
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert!(!r.headers().contains_key(header::RETRY_AFTER));
    }
    assert_eq!(&f.counts()[..2], &[0, 2]);
    assert_eq!(orders(&f).await, 0);
}

fn before_purchase(f: &QueueFixture) -> futures_util::future::BoxFuture<'_, (Response, String)> {
    Box::pin(async move {
        let path = "/v1/responses";
        let mut req = Request::post(path)
            .header("x-api-key", &f.token)
            .header("content-type", "application/json")
            .header("idempotency-key", "caller")
            .body(Body::empty())
            .unwrap();
        let context = BodyContext::attach(&mut req, PEER);
        let identity =
            authenticate_user_model_request(&f.state, req.headers(), "127.0.0.1", path, false)
                .await
                .unwrap();
        let actor = &identity.actor;
        let route = f
            .state
            .store
            .resolve_user_model_route(&actor.user_id, &actor.email, "codex", "fixture-model")
            .await
            .unwrap()
            .unwrap();
        req.extensions_mut().insert(identity);
        let execution = Box::pin(execute_resolved_model_route(
            &f.state,
            PEER,
            req.into_parts().0,
            Bytes::from_static(br#"{"model":"fixture-model","input":"fixture"}"#),
            &route,
            "codex",
            "fixture-model",
        ))
        .await;
        (execution.response, context.request_id.clone())
    })
}

#[tokio::test]
async fn a_quota_purchase_keeps_one_ingress_key_even_after_a_retryable_failure() {
    let f = quota::fixture(StatusCode::BAD_GATEWAY, true).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    fund(&f).await;
    let (r, ingress) = before_purchase(&f).await;
    assert_eq!(orders(&f).await, 0);
    assert_eq!(&f.counts()[..2], &[1, 1]);
    let r = finish(&f, r).await;
    assert_eq!(r.status(), 200);
    assert_eq!(overflow::finish(&f.state, PEER, r).await.status(), 200);
    assert_eq!(orders(&f).await, 1);
    let idem: String = f
        .state
        .store
        .conn
        .lock()
        .await
        .query_row("SELECT idem FROM token_market_orders", [], |r| r.get(0))
        .unwrap();
    assert_eq!(idem, ingress);

    let f = quota::fixture(StatusCode::BAD_GATEWAY, true).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let r = f.request().await;
    assert_eq!(r.status(), 403);
    assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::CODE);
    assert_eq!(orders(&f).await, 0);
}

#[tokio::test]
async fn a_final_failure_never_starts_an_offline_purchase() {
    let f = QueueFixture::new(
        [false, true, true, true, true, true],
        [StatusCode::BAD_GATEWAY; 6],
    )
    .await;
    enable_outage(&f).await;
    fund(&f).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let (r, _) = before_purchase(&f).await;
    assert_eq!(r.status(), 502);
    assert!(r.extensions().get::<overflow::Pending>().is_none());
    assert_eq!(&f.counts()[..2], &[0, 1]);
    assert_eq!(orders(&f).await, 0);
    // The same offline Share really can offer a purchase when the queue runs out.
    f.save_rules(2, vec![quota::rule("*", false)]).await;
    let (r, _) = before_purchase(&f).await;
    assert!(r.extensions().get::<overflow::Pending>().is_some());
}
