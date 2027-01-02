use super::*;
use crate::models::ModelRouteAttempt;
use crate::share_daily::usage::{Account, AccountReason};
use refusals::Cause;
use serde_json::json;

const PATH: &str = "/v1/responses";
const RAW: &str = r#" { "error": {"code":"rate_limit_exceeded","message":"slow down"} } "#;
const ID: &str = "queue-0";
const OWNER: &str = "owner@example.com";

pub(super) fn promo(r: &Response) -> &str {
    assert_eq!(r.status(), 429);
    assert!(!r.headers().contains_key(header::RETRY_AFTER));
    let text = r.headers()[limit_reply::PROMO].to_str().unwrap();
    assert!(text.bytes().all(|c| (32..127).contains(&c)));
    assert!(
        text.len() <= 300 && !text.ends_with('.') && text.contains("://"),
        "{text}"
    );
    text
}

pub(super) async fn payload(r: Response) -> Value {
    serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 16384).await.unwrap()).unwrap()
}

async fn market_retrying(r: Response) {
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()[header::RETRY_AFTER], "5");
    assert!(!r.headers().contains_key("x-should-retry"));
    assert!(!r.headers().contains_key(limit_reply::PROMO));
    let v = payload(r).await;
    let message = v["error"]["message"].as_str().unwrap();
    assert!(message.contains("按量续用没有接上"), "{message}");
}

async fn fixture(raw: impl Into<Bytes>, headers: HeaderMap) -> QueueFixture {
    QueueFixture::with_replies(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        (headers, raw),
        (HeaderMap::new(), ""),
    )
    .await
}

async fn rule(f: &QueueFixture, size: usize) -> UserModelRouteResolution {
    f.quota_profile().await;
    let store = &f.state.store;
    let user = store.ensure_user_by_email(OWNER).await.unwrap();
    let mut route = store
        .resolve_user_model_route(&user.id, OWNER, "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    route.candidates.truncate(size - 1);
    route
}

fn offline(id: &str) -> ModelRouteAttempt {
    ModelRouteAttempt {
        target_share_id: id.into(),
        answer_model: None,
        position: 0,
        outcome: "offline",
        reason: None,
        status_code: None,
        retries: None,
        duration_ms: 0,
    }
}

async fn gateway(
    f: &QueueFixture,
    rule: &UserModelRouteResolution,
    path: &str,
    cause: Cause,
    trace: &[ModelRouteAttempt],
) -> Response {
    let (parts, _) = Request::post(path)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let r = match cause {
        Cause::Offline(paid) => {
            overflow::offline(path, paid, "", None, StatusCode::SERVICE_UNAVAILABLE)
        }
        Cause::Account(_) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        Cause::Quota => (
            StatusCode::FORBIDDEN,
            [("x-tokenswitch-error-code", overflow::CODE)],
        )
            .into_response(),
        _ => unreachable!(),
    };
    let mut r = refusals::tag(r, &parts, (ID, &rule.user_id, OWNER), cause);
    let mut reasons = HashMap::new();
    refusals::note(&mut reasons, ID, &r);
    refusals::summarize(&mut r, trace, &reasons, Some(rule));
    let r = refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r).await;
    limit_reply::finish(r, path, None).await
}

fn no_alternative(v: &Value) {
    assert!(v["details"].get("alternative").is_none(), "{v}");
    assert!(v["details"].get("alternativeUrl").is_none(), "{v}");
    assert!(!v.to_string().contains("add="), "{v}");
}

#[tokio::test]
async fn offline_suggestions_keep_each_protocols_error_and_retry_advice() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let mut route = rule(&f, 1).await;
    long_answers::protocols(&f).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET app_type='claude',enabled_claude=1,bindings_json='{"claude":"fixture-provider"}' WHERE share_id='queue-1';
        UPDATE shares SET app_type='gemini',enabled_gemini=1,bindings_json='{"gemini":"fixture-provider"}' WHERE share_id='queue-2';
        INSERT INTO share_bindings(share_id,app_type,provider_id) VALUES('queue-1','claude','fixture-provider');
        INSERT INTO share_bindings(share_id,app_type,provider_id,gemini_profile_id,gemini_driver_id)
          VALUES('queue-2','gemini','fixture-provider','gemini.google_api_key','http.gemini_native');
    "#).unwrap();
    for (app, path, tool) in [
        ("claude", "/v1/messages", ""),
        ("gemini", "/v1beta/models/fixture-model:generateContent", ""),
        ("codex", PATH, ""),
        ("codex", PATH, "&tool=codex"),
    ] {
        route.agent_key = crate::agent_detect::AgentKey::parse(tool.trim_start_matches("&tool="));
        let r = gateway(&f, &route, path, Cause::Offline(false), &[]).await;
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()[header::RETRY_AFTER], "5");
        assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::OFFLINE);
        assert!(!r.headers().contains_key("x-should-retry"));
        assert!(!r.headers().contains_key(limit_reply::PROMO));
        let v = payload(r).await;
        let other = v["details"]["alternative"].as_str().unwrap();
        let url = format!(
            "{}/gateway/?protocol={app}{tool}&add={other}",
            f.config.web_origin()
        );
        assert_eq!(v["details"]["url"], url);
        assert_eq!(v["code"], overflow::OFFLINE);
        assert_eq!(v["error"]["message"], v["message"]);
        let msg = v["message"].as_str().unwrap();
        assert!(
            msg.ends_with(&format!(
                "你自己的设备断线了，这份 Share 连不上。你的 {other} 现在可用，打开链接加到规则里：{url}"
            )),
            "{msg}"
        );
        match app {
            "claude" => {
                assert_eq!(v["type"], "error");
                assert_eq!(v["error"]["type"], "overloaded_error");
            }
            "gemini" => {
                assert_eq!(v["error"]["code"], 503);
                assert_eq!(v["error"]["status"], "UNAVAILABLE");
            }
            _ => {
                assert_eq!(v["error"]["code"], overflow::OFFLINE);
                assert_eq!(v["error"]["type"], "api_error");
            }
        }
    }
}

#[tokio::test]
async fn paid_refusals_keep_refunds_and_only_append_after_an_existing_action() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let route = rule(&f, 1).await;
    enable_outage(&f).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET enabled_codex=0 WHERE share_id NOT IN ('queue-0','queue-1');
            UPDATE shares SET owner_email='seller@example.org' WHERE share_id='queue-0'",
        )
        .unwrap();
    let origin = f.config.web_origin();
    let add = format!("{origin}/gateway/?protocol=codex&add=queue-1");
    let daily = format!("{origin}/share-market/?view=mine&daily=sub");
    let next = format!("你的 queue-1 现在可用，打开链接加到规则里：{add}");
    let account = |offer| {
        Cause::Account(Account {
            reason: AccountReason::Limit,
            reset: None,
            interrupted: false,
            offer,
        })
    };
    for (cause, status, code, action, keep) in [
        (
            Cause::Offline(true),
            StatusCode::SERVICE_UNAVAILABLE,
            overflow::OFFLINE,
            "卖家的设备断线了，断线期间按分钟退款",
            None,
        ),
        (
            account(false),
            StatusCode::TOO_MANY_REQUESTS,
            overflow::ACCOUNT,
            "卖家账号官方限额用完。上游没说什么时候恢复。停用期间按时长退款",
            None,
        ),
        (
            account(true),
            StatusCode::TOO_MANY_REQUESTS,
            overflow::ACCOUNT,
            "停用期间按时长退款。打开「按量继续」，程序就不会停",
            Some(format!("{daily}&adjust=overflow")),
        ),
        (
            Cause::Quota,
            StatusCode::FORBIDDEN,
            overflow::CODE,
            "立即扩容",
            Some(daily.clone()),
        ),
    ] {
        let r = gateway(&f, &route, PATH, cause, &[]).await;
        assert_eq!(r.status(), status);
        assert_eq!(r.headers()["x-tokenswitch-error-code"], code);
        assert_eq!(
            r.headers().contains_key("x-should-retry"),
            code == overflow::CODE
        );
        if code == overflow::ACCOUNT {
            let text = promo(&r);
            assert!(text.ends_with(keep.as_ref().unwrap_or(&add)));
            assert_eq!(
                text.contains("Your Share queue-1 is available now."),
                keep.is_none()
            );
            assert_eq!(text.matches("://").count(), 1);
        }
        let v = payload(r).await;
        let msg = v["message"].as_str().unwrap();
        assert_eq!(v["code"], code);
        assert_eq!(v["details"]["alternative"], "queue-1");
        assert_eq!(v["message"], v["error"]["message"]);
        if let Some(keep) = keep {
            assert_eq!(v["details"]["url"], keep);
            assert_eq!(v["details"]["alternativeUrl"], add);
            assert!(msg.ends_with(&format!("{action}：{keep}\nYour Share queue-1 is available now. Add it to the rule: {next}")), "{msg}");
        } else {
            assert_eq!(v["details"]["url"], add);
            assert!(v["details"].get("alternativeUrl").is_none());
            assert!(msg.ends_with(&format!("{action}。{next}")), "{msg}");
        }
    }
}

#[tokio::test]
async fn invited_quota_keeps_the_owner_contact_and_limits_link() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let route = rule(&f, 1).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            r#"
        UPDATE shares SET owner_email='seller@example.org',
            user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}'
            WHERE share_id='queue-0';
    "#,
        )
        .unwrap();
    let r = gateway(&f, &route, PATH, Cause::Quota, &[]).await;
    assert_eq!(r.headers()["x-should-retry"], "false");
    let v = payload(r).await;
    let url = format!("{}/?limits=queue-0", f.config.web_origin());
    let msg = v["message"].as_str().unwrap();
    assert_eq!(v["details"]["url"], url);
    assert!(
        msg.contains(&format!("需要更多额度，请联系主人：\n{url}\nYour Share ")),
        "{msg}"
    );
    assert!(msg.ends_with(v["details"]["alternativeUrl"].as_str().unwrap()));
}

#[tokio::test]
async fn upstream_limit_and_offline_match_official_identities_on_custom_http_profiles() {
    for (status, reason) in [(429, "已达到上游限额"), (503, "你自己的设备断线了")] {
        let f = fixture(RAW, HeaderMap::new()).await;
        f.save_rules(1, vec![quota::rule("*", false)]).await;
        f.state.store.conn.lock().await.execute_batch(r#"
            UPDATE shares SET market_source_json='{"profile":"codex.custom_http","driver":"http.openai_responses",
                "protocol":"open_ai_responses","provider":"fixture-provider","binding":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}',
                app_providers_json='{"codex":[{"id":"fixture-provider","app":"codex","name":"OpenAI","enabled":true,"providerType":"codex_oauth",
                "providerIdentity":{"schemaVersion":1,"familyId":"family.openai_oauth","category":"openai",
                "displayName":"OpenAI","catalogVersion":"1","revision":1}}]}' WHERE share_id IN ('queue-0','queue-1');
        "#).unwrap();
        let profile = f.quota_profile().await;
        for id in [ID, "queue-1"] {
            let share = profile
                .eligible_shares
                .iter()
                .find(|s| s.share_id == id)
                .unwrap();
            assert_eq!(
                share.provider_identity.family_id.as_deref(),
                Some("family.openai_oauth")
            );
        }
        if status == 503 {
            f.state.proxy.remove_route(ID).await;
        }
        let r = f.request().await;
        assert_eq!(r.status(), status);
        let v = payload(r).await;
        let url = format!(
            "{}/gateway/?protocol=codex&add=queue-1",
            f.config.web_origin()
        );
        assert_eq!(v["details"]["alternative"], "queue-1");
        assert_eq!(v["details"]["url"], url);
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains(reason), "{msg}");
        assert!(
            msg.ends_with(&format!("你的 queue-1 现在可用，打开链接加到规则里：{url}")),
            "{msg}"
        );
    }
}

#[tokio::test]
async fn mixed_failures_match_the_failed_backups_supplier_and_cache_across_retries() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let mut route = rule(&f, 3).await;
    let spare = route.candidates.pop().unwrap();
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET subdomain='newbie-plus',
            app_providers_json='{"codex":[{"id":"fixture-provider","app":"codex","name":"Custom","enabled":true,"providerType":"custom_http",
            "providerIdentity":{"schemaVersion":1,"familyId":"family.custom_http","category":"custom",
            "displayName":"Custom","catalogVersion":"1","revision":1}}]}' WHERE share_id='queue-0';
        UPDATE shares SET app_providers_json='{"codex":[{"id":"fixture-provider","app":"codex","name":"Grok","enabled":true,"providerType":"grok_oauth",
            "providerIdentity":{"schemaVersion":1,"familyId":"family.grok_oauth","category":"xai",
            "displayName":"Grok","catalogVersion":"1","revision":1}}]}' WHERE share_id IN ('queue-1','queue-2');
        UPDATE shares SET subdomain='grok-heavy' WHERE share_id='queue-1';
        UPDATE shares SET subdomain='grok-spare' WHERE share_id='queue-2';
    "#).unwrap();
    {
        let mut routes = f.state.proxy.routes.write().await;
        let mut spare = routes.remove("queue-2").unwrap();
        spare.active.as_mut().unwrap().subdomain = "grok-spare".into();
        routes.insert("grok-spare".into(), spare);
    }
    let mut trace = [
        offline(ID),
        ModelRouteAttempt {
            outcome: "breaker_open",
            reason: Some("rate_limited"),
            ..offline("queue-1")
        },
    ];
    let send = async |route: &UserModelRouteResolution, trace: &[ModelRouteAttempt]| {
        let r = gateway(&f, route, PATH, Cause::Offline(false), trace).await;
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()[header::RETRY_AFTER], "5");
        assert!(!r.headers().contains_key("x-should-retry"));
        payload(r).await
    };
    let url = format!(
        "{}/gateway/?protocol=codex&add=grok-spare",
        f.config.web_origin()
    );
    tokio::time::pause();
    for i in 0..8 {
        if i > 0 {
            tokio::time::advance(Duration::from_secs(4)).await;
        }
        let v = send(&route, &trace).await;
        assert_eq!(v["code"], overflow::OFFLINE);
        assert_eq!(v["details"]["alternative"], "grok-spare");
        assert_eq!(v["details"]["url"], url);
        assert!(v["details"].get("alternativeUrl").is_none());
        let (en, zh) = if i % 2 == 0 {
            (
                "newbie-plus offline, grok-heavy upstream limit reached",
                "newbie-plus 断线；grok-heavy 达到上游限额",
            )
        } else {
            (
                "grok-heavy upstream limit reached, newbie-plus offline",
                "grok-heavy 达到上游限额；newbie-plus 断线",
            )
        };
        assert_eq!(
            v["error"]["message"],
            format!(
                "{en}. Your Share grok-spare is available now. Add it to the rule: {zh}。你的 grok-spare 现在可用，打开链接加到规则里：{url}"
            )
        );
        trace.reverse();
    }
    let reads = &f.state.store.model_route_runtime.limit_hints.reads;
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 1);
    // An untried backup can't supply a family for a failed custom source.
    no_alternative(&send(&route, &trace[..1]).await);
    // Try the same failures with the spare already in the rule, within the TTL.
    route.candidates.push(spare);
    no_alternative(&send(&route, &trace).await);
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 3);
}

#[tokio::test]
async fn the_fourth_failure_can_veto_a_suggestion_without_changing_the_summary() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let route = rule(&f, 4).await;
    let mut trace = [ID, "queue-1", "queue-2", "queue-3"].map(offline);
    let send = async |trace: &[ModelRouteAttempt]| {
        payload(gateway(&f, &route, PATH, Cause::Offline(false), trace).await).await
    };
    let v = send(&trace).await;
    assert!(matches!(
        v["details"]["alternative"].as_str(),
        Some("queue-4" | "queue-5")
    ));
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("queue-2 断线等 4 份。你的 ")
    );
    trace[3].outcome = "response";
    trace[3].status_code = Some(500);
    let v = send(&trace).await;
    no_alternative(&v);
    assert_eq!(
        v["message"],
        format!(
            "queue-0 offline, queue-1 offline, queue-2 offline (4 Shares in total). Check your Shares. queue-0 断线；queue-1 断线；queue-2 断线等 4 份。查看你的 Share：{}/",
            f.config.web_origin()
        )
    );
    assert_eq!(
        f.state
            .store
            .model_route_runtime
            .limit_hints
            .reads
            .load(AtomicOrdering::Relaxed),
        1
    );
}

#[tokio::test]
async fn offline_and_quota_wait_for_facts_after_the_suggestion_times_out() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let route = rule(&f, 1).await;
    enable_outage(&f).await;
    let store = &f.state.store;
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET owner_email='seller@example.org' WHERE share_id='queue-0'",
        )
        .unwrap();
    tokio::time::pause();
    let held = store.conn.lock().await;
    let offline = gateway(&f, &route, PATH, Cause::Offline(false), &[]);
    let quota = gateway(&f, &route, PATH, Cause::Quota, &[]);
    tokio::pin!(offline, quota);
    // Both requests share the 100 ms lookup, then wait for their own facts.
    tokio::select! {
        biased;
        _ = &mut offline => panic!("offline reply skipped facts"),
        _ = &mut quota => panic!("quota reply skipped facts"),
        _ = tokio::time::sleep(Duration::from_millis(101)) => {}
    }
    drop(held);
    let (offline, quota) = tokio::time::timeout(Duration::from_millis(10), async {
        tokio::join!(offline, quota)
    })
    .await
    .expect("only facts should be waiting for the connection");
    assert_eq!(offline.status(), 503);
    assert_eq!(offline.headers()[header::RETRY_AFTER], "5");
    assert_eq!(quota.status(), 403);
    let url = format!(
        "{}/share-market/?view=mine&daily=sub",
        f.config.web_origin()
    );
    let message = format!(
        "The seller's device is offline. You'll be refunded by the minute during the outage. Choose another Share or check its status. 卖家的设备断线了，断线期间按分钟退款。换一份或查看状态：{url}"
    );
    let expected = crate::key_errors::protocol_body(
        PATH,
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"code":overflow::OFFLINE,"message":message,"details":{"shareName":ID,"url":url}}),
    );
    assert_eq!(
        axum::body::to_bytes(offline.into_body(), 8192)
            .await
            .unwrap(),
        expected.to_string()
    );
    let quota = payload(quota).await;
    no_alternative(&quota);
    assert_eq!(quota["details"]["shareName"], ID);
    assert_eq!(quota["details"]["url"], url);
    assert!(
        quota["message"]
            .as_str()
            .unwrap()
            .ends_with(&format!("立即扩容：{url}"))
    );
    assert_eq!(
        store
            .model_route_runtime
            .limit_hints
            .reads
            .load(AtomicOrdering::Relaxed),
        0
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    let r = gateway(&f, &route, PATH, Cause::Offline(false), &[]).await;
    assert!(payload(r).await["details"]["alternative"].is_string());
}

#[tokio::test]
async fn a_cached_suggestion_survives_waiting_for_quota_facts() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let route = rule(&f, 1).await;
    let store = &f.state.store;
    let reads = &store.model_route_runtime.limit_hints.reads;
    let request = || gateway(&f, &route, PATH, Cause::Quota, &[]);
    tokio::time::pause();
    let first = payload(request().await).await;
    let other = first["details"]["alternative"].as_str().unwrap();
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 1);

    let held = store.conn.lock().await;
    let mut reply = Box::pin(request());
    assert!(futures_util::poll!(&mut reply).is_pending());
    drop(held);
    let r = tokio::time::timeout(Duration::from_millis(10), reply)
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let v = payload(r).await;
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 1);
    assert_eq!(v, first);
    let origin = f.config.web_origin();
    let url = format!("{origin}/?limits={ID}");
    let add = format!("{origin}/gateway/?protocol=codex&add={other}");
    assert_eq!(v["details"]["shareName"], ID);
    assert_eq!(v["details"]["url"], url);
    assert_eq!(v["details"]["alternativeUrl"], add);
    let msg = v["message"].as_str().unwrap();
    assert!(
        msg.contains(&format!("可以调高：\n{url}\nYour Share {other} ")),
        "{msg}"
    );
    assert!(msg.ends_with(&add), "{msg}");
}

#[tokio::test]
async fn paid_share_unknown_reset_links_to_the_only_usable_personal_alternative() {
    let f = fixture(RAW, HeaderMap::new()).await;
    enable_outage(&f).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}';
        UPDATE shares SET owner_email='someone@example.org',free_access=1 WHERE share_id='queue-1';
        UPDATE shares SET enabled_codex=0 WHERE share_id='queue-2';
        UPDATE shares SET app_runtimes_json='{"codex":{"app":"codex","kind":"official","quotaBlocked":true}}' WHERE share_id='queue-3';
        UPDATE shares SET app_runtimes_json='{"codex":{"app":"codex","kind":"official",
            "health":{"healthy":false,"requests":1,"successes":0,"failures":1,"lastStatusCode":401}}}' WHERE share_id='queue-4';
    "#).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    let text = promo(&r);
    let url = format!("{}/share-market/?view=mine", f.config.web_origin());
    assert!(text.contains(ID) && !text.contains("rule") && !text.contains("add="));
    assert!(text.ends_with(&format!(
        "Your Share queue-5 is available now. You can switch to its address. Check your Shares: {url}"
    )));
    let body = payload(r).await;
    assert_eq!(body["details"]["url"], url);
    assert_eq!(body["details"]["alternative"], "queue-5");
    assert!(body["details"].get("alternativeUrl").is_none());
    let e = &body["error"];
    assert_eq!(e["code"], "rate_limit_exceeded");
    assert_eq!(e["type"], "usage_limit_reached");
    assert!(e.get("resets_at").is_none());
    assert_eq!(body["details"]["upstreamMessage"], "slow down");
    let message = e["message"].as_str().unwrap();
    assert!(message.contains("上游没说什么时候恢复") && message.contains("你的 queue-5 现在可用"));
    assert!(message.ends_with(&format!(
        "你的 queue-5 现在可用，可以改用它的地址。查看你的 Share：{url}"
    )));
    assert!(!message.contains("规则") && !message.contains("rule") && !message.contains("add="));
    assert_eq!(message.matches("://").count(), 1);
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(account::orders(&f).await, 0);
}

#[tokio::test]
async fn another_supplier_is_never_offered_as_the_alternative() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let route = rule(&f, 1).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}';
        UPDATE shares SET app_providers_json='{"codex":[{"id":"fixture-provider","app":"codex","name":"Grok","enabled":true,"providerType":"grok_oauth",
            "providerIdentity":{"schemaVersion":1,"familyId":"family.grok_oauth","category":"xai",
            "displayName":"Grok","catalogVersion":"1","revision":1}}]}' WHERE share_id!='queue-0';
    "#).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    assert!(promo(&r).contains("focusId=queue-0"));
    let body = payload(r).await;
    assert!(!body.to_string().contains("queue-1"));
    no_alternative(&body);

    let r = gateway(&f, &route, PATH, Cause::Offline(false), &[]).await;
    let url = format!("{}/?focusKind=share&focusId={ID}", f.config.web_origin());
    let message = format!(
        "Your own device running this Share is offline. Start TokenSwitch Client on it, or check its status. 你自己的设备断线了，这份 Share 连不上。请在那台机器上启动 TokenSwitch Client，或查看状态：{url}"
    );
    let expected = crate::key_errors::protocol_body(
        PATH,
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"code":"share_offline","message":message,"details":{"shareName":ID,"url":url}}),
    );
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
        expected.to_string()
    );
}

#[tokio::test]
async fn only_the_owner_is_told_their_own_device_is_offline() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let user = f.state.store.ensure_user_by_email(OWNER).await.unwrap();
    enable_outage(&f).await;
    let own = (
        "Your own device running this Share is offline. Start TokenSwitch Client on it, or check its status.",
        "你自己的设备断线了，这份 Share 连不上。请在那台机器上启动 TokenSwitch Client，或查看状态",
    );
    let paid = (
        "The seller's device is offline. You'll be refunded by the minute during the outage. Choose another Share or check its status.",
        "卖家的设备断线了，断线期间按分钟退款。换一份或查看状态",
    );
    let invited = (
        "The seller's device is offline. Choose another Share or check its status.",
        "卖家的设备断线了。换一份或查看状态",
    );
    let seller = "UPDATE shares SET owner_email='seller@example.org' WHERE share_id='queue-0';";
    for (sql, email, paid, (en, zh), link) in [
        // A subscription in the same name never turns the owner into a buyer.
        (
            "UPDATE shares SET owner_email='Owner@Example.com' WHERE share_id='queue-0';",
            OWNER,
            true,
            own,
            "share-market/?view=mine",
        ),
        (
            seller,
            OWNER,
            true,
            paid,
            "share-market/?view=mine&daily=sub",
        ),
        (
            r#"UPDATE share_daily_subscriptions SET status='ended',ended_ms=1,overflow_key_id=NULL;
                UPDATE shares SET user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}'
                WHERE share_id='queue-0';"#,
            OWNER,
            false,
            invited,
            "share-market/",
        ),
        (
            "UPDATE shares SET owner_email='' WHERE share_id='queue-0';",
            "",
            false,
            invited,
            "share-market/",
        ),
        (
            "UPDATE shares SET owner_email='owner@example.com' WHERE share_id='queue-0';",
            "OWNER@example.com",
            false,
            own,
            "?focusKind=share&focusId=queue-0",
        ),
    ] {
        f.state.store.conn.lock().await.execute_batch(sql).unwrap();
        for (lang, text) in [("en", en), ("zh-CN", zh)] {
            let (parts, _) = Request::post(PATH)
                .header(header::ACCEPT_LANGUAGE, lang)
                .body(Body::empty())
                .unwrap()
                .into_parts();
            let r = overflow::offline(PATH, paid, "", None, StatusCode::SERVICE_UNAVAILABLE);
            let r = refusals::tag(r, &parts, (ID, &user.id, email), Cause::Offline(paid));
            let r = refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r).await;
            let r = limit_reply::finish(r, PATH, None).await;
            assert_eq!(r.status(), 503);
            assert_eq!(r.headers()[header::RETRY_AFTER], "5");
            assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::OFFLINE);
            assert!(!r.headers().contains_key("x-should-retry"));
            let v = payload(r).await;
            assert_eq!(v["code"], overflow::OFFLINE);
            assert_eq!(v["error"]["message"], v["message"]);
            let msg = v["message"].as_str().unwrap();
            assert!(msg.starts_with(text), "{msg}");
            assert!(
                msg.ends_with(v["details"]["url"].as_str().unwrap()),
                "{msg}"
            );
            assert_eq!(
                v["details"]["url"],
                format!("{}/{link}", f.config.web_origin())
            );
        }
    }
}

#[tokio::test]
async fn upstream_reset_wins_and_the_official_ad_is_replaced() {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("14400"));
    headers.insert(
        limit_reply::PROMO,
        HeaderValue::from_static("Upgrade your plan"),
    );
    let at = Utc::now().timestamp() + 7200;
    let v = json!({"error":{"code":"original","type":"usage_limit_reached","resets_at":at,
        "resets_in_seconds":10000,"plan_type":"plus","message":format!("secret-label seller@example.org {}", "慢".repeat(400))},
        "details":{"kept":42}});
    let f = fixture(v.to_string(), headers).await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET owner_email='seller@example.org' WHERE share_id!='queue-0';
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',
            app_runtimes_json='{"codex":{"app":"codex","kind":"official","accountLabel":"secret-label"}}'
            WHERE share_id='queue-0';"#).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    let text = promo(&r);
    assert!(text.contains("focusId=queue-0") && !text.contains("Upgrade"));
    let body = payload(r).await;
    assert_eq!(body["error"]["code"], "original");
    assert_eq!(body["error"]["resets_at"], at);
    assert_eq!(body["error"]["resets_in_seconds"], 10000);
    assert_eq!(body["error"]["plan_type"], "plus");
    assert_eq!(body["details"]["kept"], 42);
    assert_eq!(
        body["details"]["upstreamMessage"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        300
    );
    for forbidden in ["secret-label", "seller@example.org", "queue-1", "现在可用"] {
        assert!(!body.to_string().contains(forbidden), "{body}");
    }
}

async fn finish(f: &QueueFixture, path: &str, buyer: &str, r: Response) -> Response {
    let (parts, _) = Request::builder()
        .method("POST")
        .uri(path)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let r = refusals::client(r, &parts, Some(ID), Some(buyer), Some(OWNER));
    let r = refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r).await;
    limit_reply::finish(r, path, None).await
}

#[tokio::test]
async fn messages_chat_and_gemini_keep_upstream_envelopes() {
    let f = fixture(RAW, HeaderMap::new()).await;
    // No other Share of the caller's, so the link stays on this one.
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET owner_email='seller@example.org' WHERE share_id!='queue-0';",
        )
        .unwrap();
    for (path, body) in [
        (
            "/v1/messages",
            json!({"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}),
        ),
        (
            "/v1/chat/completions",
            json!({"error":{"code":"tpm","type":"rate_limit_error","message":"slow down"}}),
        ),
        (
            "/v1beta/models/gemini:generateContent",
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"slow down"}}),
        ),
    ] {
        let r = (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "7200")],
            axum::Json(&body),
        )
            .into_response();
        let r = finish(&f, path, "buyer", r).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()[header::RETRY_AFTER], "7200");
        assert!(!r.headers().contains_key(limit_reply::PROMO));
        let mut actual = payload(r).await;
        assert!(actual["error"]["message"].as_str().unwrap().contains("UTC"));
        assert_eq!(actual["details"]["upstreamMessage"], "slow down");
        assert!(
            actual["details"]["url"]
                .as_str()
                .unwrap()
                .contains("focusId=queue-0")
        );
        actual.as_object_mut().unwrap().remove("details");
        actual["error"]["message"] = body["error"]["message"].clone();
        assert_eq!(actual, body);
    }
}

#[tokio::test]
async fn short_busy_and_unsent_replies_are_byte_identical_even_with_router_headers() {
    let f = fixture(RAW, HeaderMap::new()).await;
    for (name, value) in [
        ("retry-after", "60"),
        ("retry-after", "1"),
        (
            "x-tokenswitch-error-code",
            "tokenswitch_user_concurrency_limit_exceeded",
        ),
        (
            "x-tokenswitch-error-code",
            "tokenswitch_provider_account_concurrency_limit_exceeded",
        ),
        ("x-tokenswitch-error-code", "value_quota_busy"),
        ("x-tokenswitch-upstream-sent", "0"),
    ] {
        let r = (
            StatusCode::TOO_MANY_REQUESTS,
            [(name, value), ("x-should-retry", "true")],
            RAW,
        )
            .into_response();
        let headers = r.headers().clone();
        let r = finish(&f, PATH, "buyer", r).await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers(), &headers);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
            RAW
        );
    }
    assert_eq!(
        f.state
            .store
            .model_route_runtime
            .limit_hints
            .reads
            .load(AtomicOrdering::Relaxed),
        0
    );
}

#[tokio::test]
async fn gateway_limit_and_cooldown_share_one_timeout_then_recover_after_a_second() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.quota_profile().await;
    let store = &f.state.store;
    store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET subdomain='east' WHERE share_id='queue-0';
             UPDATE shares SET enabled_codex=0 WHERE share_id NOT IN ('queue-0','queue-1');",
        )
        .unwrap();
    let buyer = store.ensure_user_by_email(OWNER).await.unwrap();
    let route = store
        .resolve_user_model_route(&buyer.id, OWNER, "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    let (parts, _) = Request::post(PATH)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let at = Utc::now().timestamp() + 7200;
    let request = async |cooldown: bool| {
        let mut r = if cooldown {
            refusals::tag(
                (StatusCode::SERVICE_UNAVAILABLE, wait(45)).into_response(),
                &parts,
                (ID, &buyer.id, OWNER),
                refusals::Cause::Upstream(None),
            )
        } else {
            let r = (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({
                    "message":"private top-level message",
                    "error":{"message":"slow down","code":"provider_limit","resets_at":at},
                    "details":{"upstreamMessage":"private account","kept":42}
                })),
            )
                .into_response();
            refusals::client(r, &parts, Some(ID), Some(&buyer.id), Some(OWNER))
        };
        refusals::summarize(&mut r, &[], &HashMap::new(), Some(&route));
        let r = refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r).await;
        limit_reply::finish(r, PATH, None).await
    };

    tokio::time::pause();
    let held = store.conn.lock().await;
    let start = tokio::time::Instant::now();
    let (actual, cooldown) = tokio::time::timeout(Duration::from_millis(150), async {
        tokio::join!(request(false), request(true))
    })
    .await
    .expect("concurrent refusals must share the 100 ms wait");
    assert!(start.elapsed() >= Duration::from_millis(100));
    drop(held);
    assert!(promo(&actual).contains("east"));
    assert_eq!(cooldown.status(), 503);
    let actual = payload(actual).await;
    let cooldown = payload(cooldown).await;
    assert_eq!(actual["error"]["resets_at"], at);
    assert_eq!(actual["error"]["code"], "provider_limit");
    assert_eq!(actual["details"]["kept"], 42);
    assert!(actual["message"].as_str().unwrap().contains("UTC 恢复"));
    assert!(
        cooldown["message"]
            .as_str()
            .unwrap()
            .contains("上游没说什么时候恢复")
    );
    for v in [actual, cooldown] {
        assert_eq!(v["message"], v["error"]["message"]);
        let msg = v["message"].as_str().unwrap();
        assert!(msg.contains("east 已达到上游限额"), "{msg}");
        assert_eq!(
            v["details"]["url"],
            format!("{}/share-market/?view=mine", f.config.web_origin())
        );
        assert!(v["details"].get("upstreamMessage").is_none());
        for text in ["slow down", "private", "现在可用"] {
            assert!(!v.to_string().contains(text), "{v}");
        }
    }

    // The same cached miss must leave a direct Share response untouched.
    let reads = &store.model_route_runtime.limit_hints.reads;
    tokio::time::advance(Duration::from_millis(999)).await;
    let direct = (StatusCode::TOO_MANY_REQUESTS, RAW).into_response();
    let direct = finish(&f, PATH, &buyer.id, direct).await;
    assert_eq!(
        axum::body::to_bytes(direct.into_body(), 8192)
            .await
            .unwrap(),
        RAW
    );
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 0);
    tokio::time::advance(Duration::from_millis(1)).await;
    for cooldown in [false, true] {
        if cooldown {
            tokio::time::advance(Duration::from_secs(29)).await;
        }
        let v = payload(request(cooldown).await).await;
        let msg = v["message"].as_str().unwrap();
        assert!(msg.contains("你的 queue-1 现在可用"), "{msg}");
        if !cooldown {
            assert_eq!(v["details"]["upstreamMessage"], "slow down");
        }
        assert_eq!(reads.load(AtomicOrdering::Relaxed), 1);
    }
}

#[tokio::test]
async fn limit_summary_uses_only_safe_resolved_names_without_waiting_for_a_second_lookup() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let store = &f.state.store;
    let buyer = store.ensure_user_by_email(OWNER).await.unwrap();
    let mut route = store
        .resolve_user_model_route(&buyer.id, OWNER, "codex", "fixture-model")
        .await
        .unwrap()
        .unwrap();
    route.subdomain = "private@example.org".into();
    route.candidates[0].subdomain = "west".into();
    let (parts, _) = Request::post(PATH)
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let r = (StatusCode::TOO_MANY_REQUESTS, wait(7200), RAW).into_response();
    let mut r = refusals::client(r, &parts, Some("queue-1"), Some(&buyer.id), Some(OWNER));
    let mut reasons = HashMap::new();
    let trace = [ID, "queue-1"].map(|id| {
        refusals::note(&mut reasons, id, &r);
        crate::models::ModelRouteAttempt {
            target_share_id: id.into(),
            answer_model: None,
            position: 0,
            outcome: "response",
            reason: None,
            status_code: Some(429),
            retries: None,
            duration_ms: 0,
        }
    });
    refusals::summarize(&mut r, &trace, &reasons, Some(&route));
    tokio::time::pause();
    let _held = store.conn.lock().await;
    let r = tokio::time::timeout(
        Duration::from_millis(150),
        refusals::finish(&f.state, "127.0.0.1:12345".parse().unwrap(), r),
    )
    .await
    .unwrap();
    let v = payload(r).await;
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("Share 达到上游限额；west 达到上游限额。west 预计"),
        "{msg}"
    );
    assert!(!msg.contains('@') && !v.to_string().contains("slow down"));
}

#[tokio::test]
async fn a_thousand_refusals_share_one_lookup_but_never_the_upstream_body() {
    let f = fixture(RAW, HeaderMap::new()).await;
    let at = Utc::now().timestamp() + 7200;
    let request = |i, path, buyer| {
        finish(
            &f,
            path,
            buyer,
            (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({"error":{"message":"slow down","code":i,"resets_at":at+i}})),
            )
                .into_response(),
        )
    };
    tokio::time::pause();
    for i in 0..1000 {
        let r = request(i, PATH, "buyer").await;
        promo(&r);
        let body = payload(r).await;
        assert_eq!(body["error"]["code"], i);
        assert_eq!(body["error"]["resets_at"], at + i);
    }
    let cache = &f.state.store.model_route_runtime.limit_hints;
    assert_eq!(cache.reads.load(AtomicOrdering::Relaxed), 1);
    request(0, PATH, "second").await;
    request(0, "/v1/chat/completions", "buyer").await;
    assert_eq!(cache.reads.load(AtomicOrdering::Relaxed), 3);
    tokio::time::advance(Duration::from_secs(31)).await;
    cache.sweep();
    request(0, PATH, "buyer").await;
    assert_eq!(cache.reads.load(AtomicOrdering::Relaxed), 4);
}

#[tokio::test]
async fn key_daily_limits_are_protocol_specific_and_use_unix_seconds() {
    let config = proxy_test_config("daily-limit");
    let at = (Utc::now().timestamp() + 7200) * 1000;
    for path in [
        PATH,
        "/responses",
        "/v1/responses/compact",
        "/responses/compact",
    ] {
        let r = KeyError::DailyLimit(at).response(&config, KeySite::Gateway, path);
        let r = limit_reply::finish(r, path, None).await;
        assert!(promo(&r).contains("/account/security/"));
        let body = payload(r).await;
        assert_eq!(body["error"]["code"], "api_key_daily_limit");
        assert_eq!(body["error"]["type"], "usage_limit_reached");
        assert_eq!(body["error"]["resets_at"], at / 1000);
        assert_eq!(body["details"]["resetAtMs"], at);
    }
}

#[tokio::test]
async fn seller_limit_keeps_the_providers_more_precise_reset_after_the_account_check() {
    let at = Utc::now().timestamp() + 7200;
    let f = fixture(
        json!({"error":{"code":"account_cap","type":"usage_limit_reached",
        "message":"slow down","resets_at":at,"plan_type":"plus"}})
        .to_string(),
        HeaderMap::new(),
    )
    .await;
    enable_outage(&f).await;
    let later = DateTime::from_timestamp(at + 900, 0).unwrap().to_rfc3339();
    f.state.store.conn.lock().await.execute(
        r#"UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',app_runtimes_json=?1 WHERE share_id='queue-0'"#,
        crate::db::params![json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true,
            "quota":{"status":"ok","blockedUntil":later}}}).to_string()]).unwrap();
    let r = call_with_key(&f, ID, PATH, Some(&f.token)).await;
    assert!(promo(&r).contains(ID));
    let body = payload(r).await;
    assert_eq!(body["code"], overflow::ACCOUNT);
    assert_eq!(body["error"]["code"], "account_cap");
    assert_eq!(body["error"]["type"], "usage_limit_reached");
    assert_eq!(body["error"]["plan_type"], "plus");
    assert_eq!(body["error"]["resets_at"], at);
    assert_eq!(body["details"]["resetsAt"], at * 1000);
    assert_eq!(body["details"]["upstreamMessage"], "slow down");
    assert_eq!(account::orders(&f).await, 0);
}

#[test]
fn reset_formats_and_first_socket_event_preserve_short_retries() {
    let config = proxy_test_config("limit-event");
    let now = Utc::now().timestamp() * 1000;
    let at = now + 7_200_000;
    for body in [
        json!({"error":{"resetsAt":at}}),
        json!({"details":{"resetsAt":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339()}}),
        json!({"error":{"resets_in_seconds":7200}}),
    ] {
        assert_eq!(limit_reply::reset_ms(&body, now), Some(at));
    }
    let mut event = json!({"type":"error", "status":429, "error":{"message":"slow down"},
        "headers":{"Retry-After":"60","x-codex-promo-message":"Upgrade now"}});
    assert!(limit_reply::first_event(&event.to_string(), &config).is_none());
    event["headers"]["Retry-After"] = json!("7200");
    let updated = limit_reply::first_event(&event.to_string(), &config).unwrap();
    let v: Value = serde_json::from_str(&updated).unwrap();
    assert_eq!(v["error"]["type"], "usage_limit_reached");
    assert!(v["error"]["resets_at"].as_i64().unwrap() >= at / 1000);
    assert!(
        v["headers"][limit_reply::PROMO]
            .as_str()
            .unwrap()
            .contains("://")
    );
    assert!(!updated.contains("Upgrade now"));
    for at in [
        json!(at),
        json!(DateTime::from_timestamp_millis(at).unwrap().to_rfc3339()),
    ] {
        event["error"]["resets_at"] = at;
        let text = limit_reply::first_event(&event.to_string(), &config).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["error"]["resets_at"], now / 1000 + 7200);
    }
}

fn wait(seconds: u64) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    headers
}

#[tokio::test]
async fn ten_requests_explain_one_limit_but_only_three_reach_the_share() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.quota_profile().await; // Install the bindings needed to suggest another Share.
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET enabled_codex=0 WHERE share_id NOT IN ('queue-0','queue-1');",
        )
        .unwrap();
    for n in 1..=10 {
        let r = f.request().await;
        assert!(!r.headers().contains_key("x-should-retry"));
        if n <= 3 {
            assert!(promo(&r).ends_with("/gateway/?protocol=codex&add=queue-1"));
        } else {
            assert_eq!(r.status(), 503);
            assert!(retry_after_duration(r.headers()).unwrap() <= Duration::from_secs(60));
        }
        let v = payload(r).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.ends_with("/gateway/?protocol=codex&add=queue-1"),
            "{msg}"
        );
        for text in [
            "queue-0 已达到上游限额",
            "上游没说什么时候恢复",
            "你的 queue-1 现在可用",
            "/gateway/?protocol=codex",
        ] {
            assert!(msg.contains(text), "{msg}");
        }
        assert!(!msg.contains("暂时不可用") && !msg.contains("UTC"));
        assert_eq!(f.counts(), [n.min(3), 0, 0, 0, 0, 0]);
        if n > 3 {
            assert_eq!(v["code"], "user_model_route_target_unavailable");
            assert_eq!(v["details"]["cause"], "rate_limited");
            assert!(v["details"].get("resumesAt").is_none());
        }
    }
    let a = &f.quota_attempts().await[0];
    assert_eq!(
        (a.outcome, a.reason, a.status_code),
        ("breaker_open", Some("rate_limited"), None)
    );
    assert_eq!(
        f.state
            .store
            .model_route_runtime
            .limit_hints
            .reads
            .load(AtomicOrdering::Relaxed),
        1
    );
    assert_eq!(account::orders(&f).await, 0);
    let scope = f.target_scope().await;
    let breakers = &f.state.store.route_breakers;
    let wait = breakers.scoped_cooldown(&f.route_id, &scope, ID).unwrap();
    assert!(wait.resets_at_ms.is_none() && wait.remaining_secs <= 60);
    breakers.end_cooldown(&scope, ID);
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert_eq!(f.counts()[0], 4);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 1);
    assert_eq!(
        (attempts[0].outcome, attempts[0].reason),
        ("response", None)
    );
    assert!(breakers.scoped_cooldown(&f.route_id, &scope, ID).is_none());
}

#[tokio::test]
async fn upstream_deadline_is_separate_from_the_next_probe_and_survives_a_failed_probe() {
    let f = fixture(RAW, wait(14_400)).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    let scope = f.target_scope().await;
    for round in 1..=2 {
        let r = f.request().await;
        promo(&r);
        let first = payload(r).await;
        let at = first["error"]["resets_at"].as_i64().unwrap();
        let held = &f.quota_profile().await.route_cooldowns[0];
        assert!((1790..=1800).contains(&held.remaining_secs));
        let reset = json!(held)["resetsAtMs"].as_i64().unwrap();
        assert!((reset / 1000 - at).abs() <= 60);
        for _ in 0..2 {
            let r = f.request().await;
            promo(&r);
            assert_eq!(r.headers()["x-should-retry"], "false");
            let v = payload(r).await;
            assert_eq!(v["code"], "user_model_route_target_unavailable");
            assert_eq!(v["details"]["resumesAt"], reset);
            assert_eq!(v["error"]["resets_at"], reset / 1000);
            assert!(
                (14_340..=14_400).contains(&v["details"]["retryAfterSeconds"].as_i64().unwrap())
            );
            let msg = v["message"].as_str().unwrap();
            assert!(msg.contains("queue-0 已达到上游限额。预计") && msg.contains("UTC 恢复"));
        }
        assert_eq!(f.counts(), [round, 0, 0, 0, 0, 0]);
        f.state.store.route_breakers.end_cooldown(&scope, ID);
    }
    f.primary_status.store(200, AtomicOrdering::SeqCst);
    assert_eq!(f.request().await.status(), 200);
    assert!(f.quota_profile().await.route_cooldowns.is_empty());
    assert_eq!(f.counts()[0], 3);
}

#[tokio::test]
async fn a_probe_without_a_new_wait_keeps_the_callers_previous_reset() {
    let f = fixture(RAW, HeaderMap::new()).await;
    f.save_rules(1, vec![quota::rule("*", false)]).await;
    f.rate_limit(0, 14_400).await;
    let scope = f.target_scope().await;
    let breakers = &f.state.store.route_breakers;
    let at = breakers
        .scoped_cooldown(&f.route_id, &scope, ID)
        .unwrap()
        .resets_at_ms
        .unwrap();
    breakers.end_cooldown(&scope, ID);
    for _ in 0..2 {
        let r = f.request().await;
        promo(&r);
        let v = payload(r).await;
        assert_eq!(v["error"]["resets_at"], at / 1000);
        assert!(v["error"]["message"].as_str().unwrap().contains("UTC 恢复"));
    }
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
    let held = breakers.scoped_cooldown(&f.route_id, &scope, ID).unwrap();
    assert!((110..=120).contains(&held.remaining_secs));
    assert_eq!(held.resets_at_ms, Some(at));
}

#[tokio::test]
async fn two_unknown_limits_keep_their_names_and_a_deferred_probe_keeps_only_its_result() {
    let f = QueueFixture::with_replies(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        (HeaderMap::new(), RAW),
        (HeaderMap::new(), RAW),
    )
    .await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    for n in 1..=4 {
        let r = f.request().await;
        assert_eq!(r.status(), if n <= 3 { 429 } else { 503 });
        let v = payload(r).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("queue-0 达到上游限额；queue-1 达到上游限额"),
            "{msg}"
        );
        assert!(!msg.contains("UTC"));
        if n <= 3 {
            assert_eq!(v["details"]["upstreamMessage"], "slow down");
        }
        assert_eq!(f.counts(), [n.min(3), n.min(3), 0, 0, 0, 0]);
    }
    let scope = f.target_scope().await;
    for id in [ID, "queue-1"] {
        f.state.store.route_breakers.end_cooldown(&scope, id);
    }
    let r = f.request().await;
    promo(&r);
    let attempts = f.quota_attempts().await;
    assert_eq!(attempts.len(), 2);
    for a in attempts {
        assert_eq!(
            (a.outcome, a.status_code, a.reason),
            ("response", Some(429), None)
        );
    }
    assert_eq!(f.counts(), [4, 4, 0, 0, 0, 0]);
}

#[tokio::test]
async fn both_limited_shares_are_named_before_and_during_cooldown() {
    let f = QueueFixture::with_replies(
        [true; 6], [StatusCode::TOO_MANY_REQUESTS; 6],
        (wait(7200), RAW),
        (wait(900), r#"{"error":{"message":"slow down secret-label","code":"provider_limit","type":"rate_limit_error"},"details":{"kept":42}}"#),
    ).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.quota_profile().await;
    f.state.store.conn.lock().await.execute_batch(r#"
        UPDATE shares SET bindings_json='{"codex":"fixture-provider"}',
            app_runtimes_json='{"codex":{"app":"codex","kind":"official","accountLabel":"secret-label"}}'
            WHERE share_id='queue-1';"#).unwrap();
    for turn in 1..=2 {
        let r = f.request().await;
        let text = promo(&r).to_owned();
        assert!(text.contains("queue-0") && text.contains("queue-1"));
        let v = payload(r).await;
        let other = v["details"]["alternative"].as_str().unwrap();
        assert!(!matches!(other, "queue-0" | "queue-1"));
        let url = format!(
            "{}/gateway/?protocol=codex&add={other}",
            f.config.web_origin()
        );
        assert_eq!(v["details"]["url"], url);
        assert!(text.ends_with(&format!(
            "Your Share {other} is available now. Add it to the rule: {url}"
        )));
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("queue-0 达到上游限额；queue-1 达到上游限额"),
            "{msg}"
        );
        assert!(msg.contains("queue-1 预计") && !msg.contains("queue-0 预计"));
        assert!(!msg.contains("返回 429") && !v.to_string().contains("secret-label"));
        assert_eq!(v["error"]["type"], "usage_limit_reached");
        if turn == 1 {
            assert_eq!(v["error"]["code"], "provider_limit");
            assert_eq!(v["details"]["kept"], 42);
            assert!(
                v["details"]["upstreamMessage"]
                    .as_str()
                    .unwrap()
                    .contains("slow down")
            );
        } else {
            assert_eq!(v["details"]["targetShareId"], "queue-1");
            assert!(v["details"].get("upstreamMessage").is_none());
        }
    }
    assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    assert!(
        f.quota_attempts()
            .await
            .iter()
            .all(|a| a.outcome == "breaker_open" && a.reason == Some("rate_limited"))
    );
}

#[tokio::test]
async fn mixed_limit_and_offline_cooldowns_have_distinct_reasons() {
    let f = fixture(RAW, wait(7200)).await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    f.state.proxy.remove_route("queue-1").await;
    for _ in 0..3 {
        f.state.store.route_breakers.record(
            &f.target_scope().await,
            "queue-1",
            None,
            crate::route_breaker::BreakerOutcome::Offline,
        );
    }
    for _ in 0..2 {
        let v = payload(f.request().await).await;
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains("queue-0 达到上游限额；queue-1 断线"), "{msg}");
        assert!(!msg.contains("暂时不可用"));
    }
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}

#[tokio::test]
async fn codex_stops_only_once_a_limited_rule_has_had_no_tunnel_for_two_minutes() {
    use crate::proxy::tool_refusal::tests::{codex, fixture as fingerprint};
    // A limit whose end is unknown, or close, always keeps the retries.
    // Without any reset time, only the third refusal starts a wait.
    for (headers, settles, limits) in [
        (wait(7200), true, 1),
        (wait(50), false, 1),
        (HeaderMap::new(), false, 3),
    ] {
        let f = QueueFixture::with_replies(
            [true; 6],
            [
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::OK,
            ],
            (headers, RAW),
            (HeaderMap::new(), ""),
        )
        .await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        f.quota_profile().await;
        // The same slot as after a dropped SSH connection.
        let tunnel = f
            .state
            .proxy
            .routes
            .write()
            .await
            .get_mut("queue-1")
            .unwrap()
            .active
            .take()
            .unwrap();
        let down = async |seconds| {
            let mut routes = f.state.proxy.routes.write().await;
            routes.get_mut("queue-1").unwrap().reconnecting_since =
                Instant::now() - Duration::from_secs(seconds);
        };
        let send = async |headers: HeaderMap| {
            let headers: Vec<_> = headers
                .iter()
                .filter(|(k, _)| *k != header::CONTENT_TYPE)
                .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
                .collect();
            f.send_with_headers(PATH, &headers).await
        };
        let retries = async |headers: HeaderMap| {
            let r = send(headers).await;
            assert_eq!(r.status(), 503);
            // A known short limit sends its own wait, as it always has.
            let wait = r.headers()[header::RETRY_AFTER].to_str().unwrap();
            let wait: u64 = wait.parse().unwrap();
            assert!(wait == 5 || !settles && wait <= 60, "{wait}");
            assert!(!r.headers().contains_key(limit_reply::PROMO));
            payload(r).await["error"].take()
        };
        down(0).await;
        for _ in 0..limits {
            assert_eq!(send(codex()).await.status(), 429); // The real limit.
        }
        let scope = f.target_scope().await;
        let wait = |id| {
            let breakers = &f.state.store.route_breakers;
            breakers
                .scoped_cooldown(&f.route_id, &scope, id)
                .map(|c| (c.reason, c.opened_at_ms, c.resets_at_ms))
        };
        let limit = wait("queue-0");
        let before = retries(codex()).await;
        down(100).await;
        assert_eq!(retries(codex()).await["code"], before["code"]);
        down(121).await;
        for other in [
            HeaderMap::new(),
            fingerprint("claude-code/2.1.329.json", 0),
            fingerprint("negative/2026-11-30.json", 1),
            fingerprint("negative/2026-11-30.json", 3),
        ] {
            assert_eq!(retries(other).await["type"], before["type"]);
        }
        if !settles {
            assert_eq!(retries(codex()).await["code"], before["code"]);
            assert_eq!(f.counts(), [limits, 0, 0, 0, 0, 0]);
            continue;
        }
        let r = send(codex()).await;
        let text = promo(&r).to_owned();
        assert!(
            text.contains("queue-0 upstream limit reached, queue-1 offline"),
            "{text}"
        );
        assert_eq!(r.headers()["x-tokenswitch-error-code"], overflow::OFFLINE);
        let v = payload(r).await;
        assert_eq!(v["error"]["type"], "usage_limit_reached");
        assert_eq!(v["error"]["code"], before["code"]);
        assert_eq!(v["error"]["message"], before["message"]);
        // The offline Share may be back sooner, so no time is promised.
        assert!(v["error"].get("resets_at").is_none());
        // Only the wire reply is a 429: records and waits keep what happened.
        let seen = f
            .state
            .store
            .get_user_model_routing_traffic(OWNER, None, None);
        let seen = seen.await.unwrap().events.pop().unwrap();
        assert_eq!(seen.status_code, Some(503));
        assert_eq!(wait("queue-0"), limit);
        assert!(wait("queue-1").is_none_or(|w| w.0 == "offline"));
        // A Router that does not know this tunnel can't tell how long it was gone.
        let slot = f
            .state
            .proxy
            .routes
            .write()
            .await
            .remove("queue-1")
            .unwrap();
        retries(codex()).await;
        let mut routes = f.state.proxy.routes.write().await;
        routes.insert("queue-1".into(), slot);
        // Dropped again after a short return: the two minutes start over.
        routes.get_mut("queue-1").unwrap().mark_reconnecting();
        drop(routes);
        retries(codex()).await;
        let mut routes = f.state.proxy.routes.write().await;
        routes.get_mut("queue-1").unwrap().active = Some(tunnel);
        drop(routes);
        assert_eq!(send(codex()).await.status(), 200);
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn claude_and_opencode_stop_once_the_whole_rule_is_gone() {
    use crate::proxy::tool_refusal::tests::fixture as fingerprint;

    const MESSAGES: &str = "/v1/messages";
    for lone in [false, true] {
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = StatusCode::TOO_MANY_REQUESTS;
        let f = QueueFixture::with_replies(
            [true; 6],
            statuses,
            (wait(7200), RAW),
            (HeaderMap::new(), ""),
        )
        .await;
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
        let mut input = UserModelRouteInput {
            app_type: "claude".into(),
            ..quota::rule("*", true)
        };
        if lone {
            input.target_share_id = "queue-1".into();
            input.candidates.clear();
        }
        f.save_rules(1, vec![input]).await;
        f.quota_profile().await;
        let tunnel = f
            .state
            .proxy
            .routes
            .write()
            .await
            .get_mut("queue-1")
            .unwrap()
            .active
            .take()
            .unwrap();
        let down = async |seconds| {
            let mut routes = f.state.proxy.routes.write().await;
            routes.get_mut("queue-1").unwrap().reconnecting_since =
                Instant::now() - Duration::from_secs(seconds);
        };
        let send = async |path: &str, headers: HeaderMap| {
            let headers: Vec<_> = headers
                .iter()
                .filter(|(k, _)| *k != header::CONTENT_TYPE)
                .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
                .collect();
            f.send_with_headers(path, &headers).await
        };
        down(0).await;
        if !lone {
            let r = send(MESSAGES, fingerprint("claude-code/2.1.329.json", 0)).await;
            assert_eq!(r.status(), 429);
        }
        down(100).await;
        let r = send(MESSAGES, fingerprint("claude-code/2.1.329.json", 0)).await;
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()[header::RETRY_AFTER], "5");
        assert!(!r.headers().contains_key("x-should-retry"));
        let code = r.headers()["x-tokenswitch-error-code"]
            .to_str()
            .unwrap()
            .to_owned();
        let before = payload(r).await;
        assert_eq!(before["error"]["type"], "overloaded_error");
        let message = before["error"]["message"].as_str().unwrap().to_owned();

        down(121).await;
        let r = send(MESSAGES, fingerprint("claude-code/2.1.329.json", 0)).await;
        assert_eq!(r.status(), 503);
        assert!(!r.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(r.headers()["x-should-retry"], "false");
        assert_eq!(r.headers()["x-tokenswitch-error-code"], code);
        let v = payload(r).await;
        assert_eq!(v["error"]["type"], "overloaded_error");
        assert_eq!(v["error"]["message"].as_str(), Some(message.as_str()));

        let r = send(MESSAGES, fingerprint("opencode/1.19.6.json", 0)).await;
        assert_eq!(r.status(), 400);
        assert!(!r.headers().contains_key(header::RETRY_AFTER));
        let v = payload(r).await;
        assert_eq!(v["error"]["type"], "invalid_request_error");
        assert_eq!(v["error"]["message"].as_str(), Some(message.as_str()));
        let seen = f
            .state
            .store
            .get_user_model_routing_traffic(OWNER, None, None)
            .await
            .unwrap()
            .events
            .pop()
            .unwrap();
        assert_eq!(seen.status_code, Some(503));

        for headers in [
            HeaderMap::new(),
            fingerprint("negative/2026-11-30.json", 1),
            fingerprint("negative/2026-11-30.json", 3),
        ] {
            let r = send(MESSAGES, headers).await;
            assert_eq!(r.status(), 503);
            assert_eq!(r.headers()[header::RETRY_AFTER], "5");
            assert!(!r.headers().contains_key("x-should-retry"));
        }
        let r = send(
            "/v1/messages/count_tokens",
            fingerprint("claude-code/2.1.329.json", 0),
        )
        .await;
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()[header::RETRY_AFTER], "5");
        assert!(!r.headers().contains_key("x-should-retry"));

        let mut routes = f.state.proxy.routes.write().await;
        routes.get_mut("queue-1").unwrap().active = Some(tunnel);
        drop(routes);
        let r = send(MESSAGES, fingerprint("claude-code/2.1.329.json", 0)).await;
        assert_eq!(r.status(), 200);
    }
}

#[tokio::test]
async fn codex_keeps_retrying_a_rule_that_is_only_offline() {
    use crate::proxy::tool_refusal::tests::{codex, fixture as fingerprint};

    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let mut input = quota::rule("*", false);
    input.target_share_id = "queue-1".into();
    f.save_rules(1, vec![input]).await;
    f.quota_profile().await;
    let mut routes = f.state.proxy.routes.write().await;
    let slot = routes.get_mut("queue-1").unwrap();
    slot.active = None;
    slot.reconnecting_since = Instant::now() - Duration::from_secs(600);
    drop(routes);
    let send = async |path: &str, headers: HeaderMap| {
        let headers: Vec<_> = headers
            .iter()
            .filter(|(k, _)| *k != header::CONTENT_TYPE)
            .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
            .collect();
        f.send_with_headers(path, &headers).await
    };

    let r = send(PATH, codex()).await;
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()[header::RETRY_AFTER], "5");
    assert!(!r.headers().contains_key(limit_reply::PROMO));
    for (path, sample) in [(PATH, 1), ("/v1/chat/completions", 3)] {
        let r = send(path, fingerprint("opencode/1.19.6.json", sample)).await;
        assert_eq!(r.status(), 400);
        assert!(!r.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(payload(r).await["error"]["type"], "invalid_request_error");
    }
}

#[tokio::test]
async fn a_failed_market_purchase_keeps_every_tool_retrying() {
    use crate::proxy::tool_refusal::tests::{codex, fixture as fingerprint};

    const MESSAGES: &str = "/v1/messages";
    const CHAT: &str = "/v1/chat/completions";
    let mut statuses = [StatusCode::OK; 6];
    statuses[1] = StatusCode::TOO_MANY_REQUESTS;
    let f = QueueFixture::with_replies(
        [true; 6],
        statuses,
        (HeaderMap::new(), ""),
        (wait(7200), RAW),
    )
    .await;
    enable_outage(&f).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE shares SET enabled_claude=1 WHERE share_id='queue-0';
            INSERT INTO share_bindings(share_id,app_type,provider_id)
            VALUES('queue-0','claude','fixture-provider');",
        )
        .unwrap();
    let mut codex_rule = quota::rule("*", false);
    codex_rule.target_share_id = "queue-1".into();
    codex_rule.candidates = vec!["queue-0".into()];
    let claude_rule = UserModelRouteInput {
        app_type: "claude".into(),
        ..quota::rule("*", false)
    };
    f.save_rules(1, vec![codex_rule, claude_rule]).await;
    f.quota_profile().await;
    {
        let mut routes = f.state.proxy.routes.write().await;
        let slot = routes.get_mut("queue-0").unwrap();
        slot.active = None;
        slot.reconnecting_since = Instant::now() - Duration::from_secs(600);
    }
    let send = async |path: &str, headers: HeaderMap| {
        let headers: Vec<_> = headers
            .iter()
            .filter(|(k, _)| *k != header::CONTENT_TYPE)
            .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
            .collect();
        f.send_with_headers(path, &headers).await
    };
    send(PATH, codex()).await;

    market_retrying(send(PATH, codex()).await).await;
    market_retrying(send(MESSAGES, fingerprint("claude-code/2.1.329.json", 0)).await).await;
    market_retrying(send(MESSAGES, fingerprint("opencode/1.19.6.json", 0)).await).await;
    market_retrying(send(CHAT, fingerprint("opencode/1.19.6.json", 3)).await).await;

    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE share_daily_subscriptions SET overflow_key_id=NULL",
            [],
        )
        .unwrap();
    let r = send(PATH, codex()).await;
    promo(&r);
    let r = send(MESSAGES, fingerprint("claude-code/2.1.329.json", 0)).await;
    assert_eq!(r.status(), 503);
    assert_eq!(r.headers()["x-should-retry"], "false");
    assert!(!r.headers().contains_key(header::RETRY_AFTER));
    for (path, sample) in [(MESSAGES, 0), (CHAT, 3)] {
        let r = send(path, fingerprint("opencode/1.19.6.json", sample)).await;
        assert_eq!(r.status(), 400);
        assert_eq!(payload(r).await["error"]["type"], "invalid_request_error");
    }
}

#[tokio::test]
async fn another_kind_of_failure_in_the_rule_keeps_codex_retrying() {
    use crate::route_breaker::BreakerOutcome::Failure;
    let f = fixture(RAW, wait(7200)).await;
    let mut rule = quota::rule("*", true);
    rule.candidates.push("queue-2".into());
    f.save_rules(1, vec![rule]).await;
    f.quota_profile().await;
    for id in ["queue-1", "queue-2"] {
        let mut routes = f.state.proxy.routes.write().await;
        let slot = routes.get_mut(id).unwrap();
        slot.active = None;
        slot.reconnecting_since = Instant::now() - Duration::from_secs(600);
    }
    let fingerprint = tool_refusal::tests::codex();
    let headers: Vec<_> = fingerprint
        .iter()
        .filter(|(k, _)| *k != header::CONTENT_TYPE)
        .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
        .collect();
    let send = async || f.send_with_headers(PATH, &headers).await.status();
    assert_eq!(send().await, 429);
    assert_eq!(send().await, 429);
    // One of the two comes back, but only to a wait after failures.
    let active = f.state.proxy.routes.read().await["queue-3"].active.clone();
    let mut routes = f.state.proxy.routes.write().await;
    let slot = routes.get_mut("queue-2").unwrap();
    slot.active = active.map(|mut r| {
        r.subdomain = "queue-2".into();
        r
    });
    drop(routes);
    f.state.store.route_breakers.record(
        &f.target_scope().await,
        "queue-2",
        None,
        Failure {
            retry_after: Some(Duration::from_secs(600)),
        },
    );
    assert_eq!(send().await, 503);
}

#[tokio::test]
async fn gateway_limits_keep_each_protocol_and_counts_never_open_a_wait() {
    for (app, path, count) in [
        ("claude", "/v1/messages", Some("/v1/messages/count_tokens")),
        (
            "gemini",
            "/v1beta/models/fixture-model:generateContent",
            Some("/v1beta/models/fixture-model:countTokens"),
        ),
        ("codex", "/v1/chat/completions", None),
        ("codex", PATH, None),
    ] {
        let f = fixture(RAW, wait(14_400)).await;
        long_answers::protocols(&f).await;
        f.save_rules(
            1,
            vec![UserModelRouteInput {
                app_type: app.into(),
                ..quota::rule("*", false)
            }],
        )
        .await;
        let send = async |path: &str| {
            f.send_with_headers(path, &[("accept-language", "zh-CN")])
                .await
        };
        if let Some(count) = count {
            let first = payload(send(count).await).await;
            assert!(
                first["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("已达到上游限额")
            );
            let user = f.state.store.ensure_user_by_email(OWNER).await.unwrap();
            assert!(
                !f.state
                    .store
                    .route_breakers
                    .has_cooldowns_for(&user.id, Some(ID))
            );
        }
        let first = send(path).await;
        assert_eq!(first.status(), 429);
        let body = payload(first).await;
        assert_eq!(body["details"]["upstreamMessage"], "slow down");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("queue-0 已达到上游限额")
        );
        for entry in [Some(path), count].into_iter().flatten() {
            let r = send(entry).await;
            assert_eq!(r.headers()["x-should-retry"], "false");
            if entry == PATH {
                promo(&r);
            } else {
                assert_eq!(r.status(), 503);
                assert!(
                    (14_340..=14_400)
                        .contains(&retry_after_duration(r.headers()).unwrap().as_secs())
                );
            }
            let v = payload(r).await;
            assert_eq!(v["code"], "user_model_route_target_unavailable");
            assert_eq!(v["message"], v["error"]["message"]);
            assert!(
                v["message"]
                    .as_str()
                    .unwrap()
                    .contains("queue-0 已达到上游限额。预计")
            );
            match app {
                "claude" => assert_eq!(v["error"]["type"], "overloaded_error"),
                "gemini" => assert_eq!(v["error"]["status"], "UNAVAILABLE"),
                _ if entry == PATH => assert_eq!(v["error"]["type"], "usage_limit_reached"),
                _ => assert_eq!(v["error"]["type"], "api_error"),
            }
        }
        assert_eq!(f.counts()[0], 1 + usize::from(count.is_some()));
    }
}

#[tokio::test]
async fn multi_share_short_busy_non_json_and_streaming_errors_stay_byte_identical() {
    for (raw, name, value) in [
        (RAW, "retry-after", "60"),
        (
            r#" {"error":{"resets_in_seconds":20}} "#,
            "content-type",
            "application/json",
        ),
        (RAW, "x-tokenswitch-error-code", "value_quota_busy"),
        (
            r#" {"error":{"type":"timeout_error","message":"late"}} "#,
            "content-type",
            "application/json",
        ),
        (
            r#" {"error":{"code":"model_at_capacity"}} "#,
            "content-type",
            "application/json",
        ),
        ("  Not JSON\n", "content-type", "text/plain"),
        (
            "data: {\"error\":{\"message\":\"slow down\"}}\n\n",
            "content-type",
            "text/event-stream",
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(name, HeaderValue::from_static(value));
        let f = QueueFixture::with_replies(
            [true; 6],
            [StatusCode::TOO_MANY_REQUESTS; 6],
            (wait(300), RAW),
            (headers, raw),
        )
        .await;
        f.save_rules(1, vec![quota::rule("*", true)]).await;
        let r = f.request().await;
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()[name], value);
        assert!(!r.headers().contains_key(limit_reply::PROMO));
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 8192).await.unwrap(),
            raw
        );
        assert_eq!(f.counts(), [1, 1, 0, 0, 0, 0]);
    }
}

#[tokio::test]
async fn a_busy_first_share_is_not_called_rate_limited_in_the_summary() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static("value_quota_busy"),
    );
    let f = QueueFixture::with_replies(
        [true; 6],
        [StatusCode::TOO_MANY_REQUESTS; 6],
        (headers, RAW),
        (HeaderMap::new(), RAW),
    )
    .await;
    f.save_rules(1, vec![quota::rule("*", true)]).await;
    let v = payload(f.request().await).await;
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("queue-0 繁忙；queue-1 达到上游限额"), "{msg}");
    no_alternative(&v);
    assert_eq!(f.quota_attempts().await[0].reason, Some("busy"));
}

#[tokio::test]
async fn alternative_link_uses_only_the_layer_that_served_the_request() {
    let f = fixture(RAW, wait(3600)).await;
    f.quota_profile().await;
    f.state
        .store
        .replace_user_model_routing_layers(
            &f.config,
            OWNER,
            1,
            vec![quota::rule("*", false)],
            Some(vec![crate::models::UserModelRoutingAgentLayerInput {
                agent_key: "codex".into(),
                routes: vec![quota::rule("*", false)],
            }]),
            &HashSet::new(),
        )
        .await
        .unwrap();
    let fingerprint = tool_refusal::tests::codex();
    let headers: Vec<_> = fingerprint
        .iter()
        .filter(|(k, _)| *k != header::CONTENT_TYPE)
        .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
        .collect();
    let check = |r: &Response, tool: &str| {
        let text = promo(r);
        let (page, name) = text.rsplit_once("&add=").unwrap();
        assert!(
            page.ends_with(&format!("/gateway/?protocol=codex{tool}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Your Share {name} is available now.")),
            "{text}"
        );
    };
    for _ in 0..2 {
        let r = f.send_with_headers(PATH, &headers).await;
        check(&r, "&tool=codex");
    }
    let r = f.request().await;
    check(&r, "");
    assert_eq!(f.counts(), [1, 0, 0, 0, 0, 0]);
}
