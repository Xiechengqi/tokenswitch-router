use super::*;
use crate::db::params;
use serde_json::json;

mod market;

const ID: &str = "queue-0";
const RESET: &str = "2030-01-01T08:23:00+08:00";
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345);

#[test]
fn service_counts_only_accept_text_inference_and_exclude_diagnostics() {
    let parts = |path: &str| {
        Request::post(path)
            .body(Body::empty())
            .unwrap()
            .into_parts()
            .0
    };
    for path in [
        "/v1/images/generations",
        "/v1/audio/transcriptions",
        "/v1/videos",
        "/v1/messages/count_tokens",
        "/v1/responses/input_tokens",
        "/v1beta/models/gemini:countTokens",
        "/_share-router/health",
        "/v1/models",
    ] {
        assert!(!service_request(&parts(path)), "{path}");
    }
    let mut p = parts("/v1/responses");
    assert!(service_request(&p));
    p.extensions
        .insert(DashboardProbe("test@example.org".into()));
    assert!(!service_request(&p));
    p.extensions.remove::<DashboardProbe>();
    p.headers
        .insert(header::AUTHORIZATION, "Bearer tsdiag_test".parse().unwrap());
    assert!(!service_request(&p));
}

#[tokio::test]
async fn each_share_records_one_result_even_when_a_disconnected_request_fails_over() {
    use crate::share_daily::{outage, service_counts};
    let proxy = Arc::new(ProxyRegistry::default());
    let state = proxy_test_state(&proxy_test_config("service-counts"), proxy.clone());
    let parts = Request::post("/v1/responses")
        .body(Body::empty())
        .unwrap()
        .into_parts()
        .0;
    let email = "Buyer@Example.Org";
    for share in ["service-first", "service-next"] {
        proxy
            .set_route(
                share.into(),
                "127.0.0.1:1".into(),
                None,
                Some(share.into()),
                None,
                false,
                -1,
                None,
            )
            .await;
        let route = proxy.route_by_share_id(share).await.unwrap();
        let mut guard =
            share_llm_proxy_metrics_guard(&state, &route, Some("one-call"), None, None, true, None)
                .unwrap();
        guard.caller_email = Some(email.into());
        guard.count_service = service_request(&parts);
        if share == "service-first" {
            guard.status = 503;
            guard.terminal = Some("transport_error");
            overflow::observe_offline(&state, Some(&mut guard), &parts, share, email);
        } else {
            guard.response_headers(StatusCode::OK, &HeaderMap::new());
        }
    }
    overflow::observe_offline(&state, None, &parts, "service-missing", email);
    let observe = |status, terminal, code| {
        outage::observe("service-limits", Some(email), status, terminal, code, true)
    };
    for _ in 0..97 {
        observe(429, None, Some("VaLuE_QuOtA_BuSy"));
    }
    observe(429, None, Some("RATE_LIMITED"));
    observe(502, None, None);
    observe(200, Some("client_cancelled"), None);
    observe(499, Some("interrupted"), Some("value_quota_busy"));
    observe(400, None, None);
    for code in [
        "SHARE_CAPABILITY_DISABLED",
        "share_capability_disabled",
        "CONTENT_POLICY_VIOLATION",
        "unsupported_feature",
        "model_REJECTED",
        "tokenswitch_invalid_request",
        "tokenswitch_user_auth_failed",
        "tokenswitch_share_concurrency_limit_exceeded",
    ] {
        observe(429, None, Some(code));
    }
    outage::observe("service-limits", None, 200, None, None, true);
    outage::observe("service-limits", Some(email), 200, None, None, false);
    let c = state.store.conn.lock().await;
    let ts = Utc::now().timestamp_millis();
    service_counts::flush(&c, ts);
    let shares = json!({"service-first":email,"service-next":email,"service-missing":email,"service-limits":email});
    let rows = service_counts::batch(&c, &shares.to_string(), true, ts, 86_400_000).unwrap();
    for share in ["service-first", "service-missing"] {
        assert_eq!((rows[share].samples(), rows[share].failed), (1, 1));
    }
    assert_eq!(
        (rows["service-next"].samples(), rows["service-next"].served),
        (1, 1)
    );
    assert_eq!(
        rows["service-limits"],
        service_counts::Counts {
            served: 0,
            limited: 1,
            failed: 1,
            skipped: 97
        }
    );
}

async fn payload(r: Response) -> Value {
    let raw = axum::body::to_bytes(r.into_body(), 8192).await.unwrap();
    serde_json::from_slice(&raw).unwrap()
}

async fn setup(f: &QueueFixture) -> String {
    enable_outage(f).await;
    let c = f.state.store.conn.lock().await;
    c.execute_batch(
        "UPDATE share_daily_policy SET sales_enabled=1;
        UPDATE shares SET owner_email='seller@example.org',share_name='seller@example.org';
        UPDATE share_daily_subscriptions SET overflow_key_id=NULL WHERE id='sub'",
    )
    .unwrap();
    c.query_row(
        "SELECT buyer_user_id FROM share_daily_subscriptions WHERE id='sub'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

const TOOLS: &str = "SHARE_CAPABILITY_DISABLED";

fn request(f: &QueueFixture, path: &str, host: &str, language: &str) -> Request {
    Request::builder()
        .uri(path)
        .method("POST")
        .header(header::HOST, format!("{host}.{}", f.config.tunnel_domain))
        .header(header::ACCEPT_LANGUAGE, language)
        .header(header::AUTHORIZATION, format!("Bearer {}", f.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"model":"test","input":"hi"}"#))
        .unwrap()
}

async fn refused(f: &QueueFixture, buyer: &str, req: Request, code: &'static str) -> Response {
    let (parts, _) = req.into_parts();
    let r = (
        StatusCode::FORBIDDEN,
        [("x-tokenswitch-error-code", code)],
        axum::Json(json!({"error":{"message":"old","details":{"resetsAt":RESET}}})),
    )
        .into_response();
    let r = refusals::client(r, &parts, Some(ID), Some(buyer), Some("owner@example.com"));
    refusals::finish(&f.state, PEER, r).await
}

// A past timestamp with an offset tests UTC conversion and keeps the daily
// countdown at zero, independent of when this test runs.
const PAST: &str = "2020-01-06T09:39:00+08:00";

async fn check_quota(
    f: &QueueFixture,
    buyer: &str,
    reset: Option<&str>,
    en: &str,
    zh: &str,
    link: &str,
) {
    let url = format!("{}{link}", f.config.web_origin());
    let (space, colon) = if link.starts_with("/?limits=") {
        ("\n", "：\n")
    } else {
        (" ", "：")
    };
    for path in [
        "/v1/responses",
        "/v1/messages",
        "/v1beta/models/test:generateContent",
    ] {
        for (lang, expected) in [
            ("en", format!("{en}{space}{url}")),
            ("zh", format!("{zh}{colon}{url}")),
            ("", format!("{en} {zh}{colon}{url}")),
        ] {
            let (mut parts, _) = request(f, path, ID, lang).into_parts();
            if lang.is_empty() {
                parts.headers.remove(header::ACCEPT_LANGUAGE);
            }
            let body = reset.map_or_else(|| json!({}), |at| json!({"details":{"resetsAt":at}}));
            let r = (
                StatusCode::FORBIDDEN,
                [("x-tokenswitch-error-code", overflow::CODE)],
                axum::Json(body),
            )
                .into_response();
            let r = refusals::client(r, &parts, Some(ID), Some(buyer), Some("owner@example.com"));
            let r = refusals::finish(&f.state, PEER, r).await;
            assert_eq!(r.status(), 403);
            assert_eq!(r.headers()["x-should-retry"], "false");
            let v = payload(r).await;
            assert_eq!(v["code"], overflow::CODE);
            assert_eq!(v["message"], expected, "{path} {lang}");
            assert_eq!(v["error"]["message"], expected);
            assert_eq!(v["details"]["url"], url);
            assert_eq!(
                v["details"].get("resetsAt"),
                reset.map(Value::from).as_ref()
            );
            match path {
                "/v1/messages" => assert_eq!(v["type"], "error"),
                "/v1/responses" => assert_eq!(v["error"]["code"], overflow::CODE),
                _ => assert_eq!(v["error"]["code"], 403),
            }
        }
    }
}

#[tokio::test]
async fn quota_limits_are_specific_to_owners_and_invitees() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            "UPDATE share_daily_subscriptions SET buyer_user_id='other';
         UPDATE shares SET owner_email='OWNER@example.com'",
        )
        .unwrap();
    let limits = "/?limits=queue-0";
    check_quota(&f, &buyer, Some(PAST),
        "queue-0 has reached its quota. It resets on 2020-01-06 01:39 UTC. You set this limit and can raise it.",
        "queue-0 的额度已用完，2020-01-06 01:39 UTC 重置。这是你给自己设的上限，可以调高", limits).await;
    check_quota(
        &f,
        &buyer,
        None,
        "queue-0 has reached its quota. You set this limit and can raise it.",
        "queue-0 的额度已用完。这是你给自己设的上限，可以调高",
        limits,
    )
    .await;
    f.state.store.conn.lock().await.execute_batch(
        r#"UPDATE shares SET owner_email='seller@example.org', free_access=1,
           user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}'"#).unwrap();
    check_quota(&f, &buyer, Some(PAST),
        "queue-0 has reached its quota. It resets on 2020-01-06 01:39 UTC. Ask the owner if you need more.",
        "queue-0 的额度已用完，2020-01-06 01:39 UTC 重置。需要更多额度，请联系主人", limits).await;
    f.state
        .store
        .conn
        .lock()
        .await
        .execute("UPDATE shares SET user_grants_json='{}'", [])
        .unwrap();
    check_quota(
        &f,
        &buyer,
        Some(PAST),
        "queue-0 has reached its quota. It resets on 2020-01-06 01:39 UTC. View status.",
        "queue-0 的额度已用完，2020-01-06 01:39 UTC 重置。查看状态",
        "/share-market/?view=mine",
    )
    .await;
    // Even a failed lookup must leave the original quota refusal intact.
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE shares SET free_access=0, user_grants_json='broken'",
            [],
        )
        .unwrap();
    let r = refused(
        &f,
        &buyer,
        request(&f, "/v1/responses", ID, "en"),
        overflow::CODE,
    )
    .await;
    assert_eq!(r.status(), 403);
    let v = payload(r).await;
    assert_eq!(v["code"], overflow::CODE);
    assert_eq!(v["details"]["resetsAt"], RESET);
    assert!(v["message"].as_str().unwrap().ends_with(&format!(
        "View status. {}/share-market/?view=mine",
        f.config.web_origin()
    )));
}

#[tokio::test]
async fn trials_and_rentals_show_full_reset_dates_and_keep_status_links() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    let conn = &f.state.store.conn;
    conn.lock().await.execute_batch(
        r#"UPDATE shares SET user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}'"#).unwrap();
    let daily = "/share-market/?view=mine&daily=sub";
    let mine = "/share-market/?view=mine";
    check_quota(&f, &buyer, Some(PAST),
        "You've used today's $30 quota for queue-0. It resets at 01:39 UTC (in 0h 0m). Increase your quota now.",
        "queue-0 今天的 $30 额度已用完，01:39 UTC 重置（还有 0 小时 0 分）。立即扩容", daily).await;
    for (sql, link) in [
        ("UPDATE share_daily_subscriptions SET whole=1", daily),
        (
            "UPDATE share_daily_subscriptions SET whole=0, kind='trial'",
            mine,
        ),
        (
            r#"UPDATE share_daily_subscriptions SET buyer_user_id='other';
            INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
            SELECT 'listing',share_id,installation_id,'seller',owner_email,'active',created_at,updated_at FROM shares WHERE share_id='queue-0';
            INSERT INTO share_market_seats(id,listing_id,position,status,token_period_json,current_subscription_id,created_at,updated_at)
            SELECT 'seat',id,1,'occupied','"day"','rental',created_at,updated_at FROM share_market_listings WHERE id='listing';
            INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,entitlement_id,owner_user_id,owner_email,renter_user_id,renter_email,status,token_period_json,offer_revision,created_at,updated_at,activated_at)
            SELECT 'rental','seat','listing',share_id,installation_id,'rental-ent','seller',owner_email,u.id,u.email_normalized,'active','"day"',1,s.created_at,s.updated_at,s.created_at
            FROM shares s, users u WHERE s.share_id='queue-0' AND u.email_normalized='owner@example.com'"#,
            mine,
        ),
        (
            r#"UPDATE share_market_subscriptions SET renter_user_id='other';
            UPDATE shares SET user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto","manager":"routerShareMarket"}}'"#,
            mine,
        ),
    ] {
        conn.lock().await.execute_batch(sql).unwrap();
        check_quota(
            &f,
            &buyer,
            Some(PAST),
            "queue-0 has reached its quota. It resets on 2020-01-06 01:39 UTC. View status.",
            "queue-0 的额度已用完，2020-01-06 01:39 UTC 重置。查看状态",
            link,
        )
        .await;
    }
}

#[tokio::test]
async fn ended_trials_and_subscriptions_do_not_override_invites_or_ownership() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    let conn = &f.state.store.conn;
    conn.lock().await.execute_batch(
        r#"UPDATE share_daily_subscriptions SET kind='trial', status='ended', ended_ms=unixepoch()*1000-86400000 WHERE id='sub';
           UPDATE shares SET user_grants_json='{"owner@example.com":{"email":"owner@example.com","role":"shareto"}}' WHERE share_id='queue-0'"#,
    ).unwrap();
    check_quota(
        &f,
        &buyer,
        None,
        "queue-0 has reached its quota. Ask the owner if you need more.",
        "queue-0 的额度已用完。需要更多额度，请联系主人",
        "/?limits=queue-0",
    )
    .await;

    conn.lock().await.execute_batch(
        "UPDATE share_daily_subscriptions SET kind='paid' WHERE id='sub';
         UPDATE shares SET owner_email='owner@example.com', user_grants_json='{}' WHERE share_id='queue-0'",
    ).unwrap();
    check_quota(
        &f,
        &buyer,
        None,
        "queue-0 has reached its quota. You set this limit and can raise it.",
        "queue-0 的额度已用完。这是你给自己设的上限，可以调高",
        "/?limits=queue-0",
    )
    .await;
}

#[tokio::test]
async fn direct_and_gateway_quota_messages_agree_for_one_or_all_exhausted_shares() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static(overflow::CODE),
    );
    let reply = (headers, r#"{"resetsAt":"2020-01-06T01:39:00Z"}"#);
    let f = QueueFixture::with_replies([true; 6], [StatusCode::FORBIDDEN; 6], reply.clone(), reply)
        .await;
    f.quota_profile().await;
    for (revision, backup) in [(1, false), (2, true)] {
        f.save_rules(revision, vec![quota::rule("*", backup)]).await;
        let gateway = payload(f.request().await).await;
        let id = gateway["details"]["shareName"].as_str().unwrap();
        let direct = payload(call_with_key(&f, id, "/v1/responses", Some(&f.token)).await).await;
        let (original, extra) = gateway["message"]
            .as_str()
            .unwrap()
            .rsplit_once('\n')
            .unwrap();
        assert_eq!(direct["message"], original);
        assert_eq!(gateway["details"]["url"], direct["details"]["url"]);
        assert!(direct["details"].get("alternative").is_none());
        let other = gateway["details"]["alternative"].as_str().unwrap();
        assert_ne!(other, ID);
        if backup {
            assert_ne!(other, "queue-1");
        }
        let url = format!(
            "{}/gateway/?protocol=codex&add={other}",
            f.config.web_origin()
        );
        assert_eq!(gateway["details"]["alternativeUrl"], url);
        assert_eq!(
            extra,
            format!(
                "Your Share {other} is available now. Add it to the rule: 你的 {other} 现在可用，打开链接加到规则里：{url}"
            )
        );
        assert_eq!(gateway["details"]["resetsAt"], "2020-01-06T01:39:00Z");
        assert!(original.ends_with(&format!(
            "可以调高：\n{}/?limits={id}",
            f.config.web_origin()
        )));
        assert_eq!(f.quota_attempts().await.len(), if backup { 2 } else { 1 });
    }
}

#[tokio::test]
async fn share_refusals_follow_the_callers_protocol_and_language() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    f.state
        .store
        .replace_user_model_routing(&f.config, "owner@example.com", 1, vec![], &HashSet::new())
        .await
        .unwrap();
    let focus = "?focus=queue-0";
    let mine = "?view=mine";
    let daily = "?view=mine&daily=sub";
    for (code, status, en, zh, link) in [
        (
            "share_subscription_ended",
            403,
            "ended on",
            "订阅已于",
            focus,
        ),
        ("share_trial_ended", 403, "trial", "试用已结束", focus),
        ("share_app_mismatch", 403, "only supports", "只支持", mine),
        ("share_rented_whole", 403, "rented out", "被整租", ""),
        ("share_not_purchased", 403, "access to", "没有", focus),
        ("value_quota_exhausted", 403, "Increase", "立即扩容", daily),
        (TOOLS, 403, "built-in tools", "内置工具", mine),
        ("share_offline", 503, "refunded", "按分钟退款", daily),
        ("share_address_unknown", 404, "address", "地址", mine),
        (
            "user_model_route_not_configured",
            404,
            "no available",
            "没有可用",
            "",
        ),
    ] {
        for (app, path) in [
            ("codex", "/v1/responses"),
            ("claude", "/v1/messages"),
            ("gemini", "/v1beta/models/test:generateContent"),
        ] {
            let supported = if code == "share_app_mismatch" {
                if app == "codex" { "claude" } else { "codex" }
            } else {
                app
            };
            let ended = matches!(code, "share_subscription_ended" | "share_trial_ended");
            let other = matches!(code, "share_not_purchased" | "share_rented_whole");
            {
                let c = f.state.store.conn.lock().await;
                c.execute("UPDATE shares SET enabled_codex=?1='codex',enabled_claude=?1='claude',enabled_gemini=?1='gemini'
                    WHERE share_id='queue-0'",params![supported]).unwrap();
                c.execute(
                    "UPDATE share_bindings SET app_type=?1 WHERE share_id='queue-0'",
                    params![supported],
                )
                .unwrap();
                c.execute("UPDATE share_daily_subscriptions SET status=?1,kind=?2,ended_ms=?3,whole=?4,buyer_user_id=?5,buyer_email=?6
                    WHERE id='sub'",params![if ended {"ended"} else {"active"},if code=="share_trial_ended" {"trial"} else {"paid"},
                    ended.then(||Utc::now().timestamp_millis()-86_400_000),code=="share_rented_whole",
                    if other {"other"} else {buyer.as_str()},if other {"other@example.org"} else {"owner@example.com"}]).unwrap();
            }
            for lang in ["zh-CN,en", "en-US,zh", "fr"] {
                let req = request(&f, path, if status == 404 { "unknown" } else { ID }, lang);
                let r = match code {
                    "user_model_route_not_configured" => {
                        user_model_proxy_handler(
                            State(f.state.clone()),
                            ConnectInfo(PEER),
                            request(&f, path, "api", lang),
                        )
                        .await
                    }
                    "value_quota_exhausted" | TOOLS => refused(&f, &buyer, req, code).await,
                    "share_offline" => {
                        let (parts, _) = req.into_parts();
                        let r = overflow::offline(
                            path,
                            true,
                            "",
                            None,
                            StatusCode::SERVICE_UNAVAILABLE,
                        );
                        let r = refusals::tag(
                            r,
                            &parts,
                            (ID, &buyer, "owner@example.com"),
                            refusals::Cause::Offline(true),
                        );
                        refusals::finish(&f.state, PEER, r).await
                    }
                    _ => proxy_handler(State(f.state.clone()), ConnectInfo(PEER), req).await,
                };
                assert_eq!(r.status(), status, "{code} {app} {lang}");
                let h = r.headers();
                assert_eq!(h["x-tokenswitch-error-code"], code);
                assert_eq!(h["x-tokenswitch-error-scope"], "share");
                assert_eq!(h["x-share-router-error"], "true");
                assert_eq!(h[header::CACHE_CONTROL], "no-store");
                if code == "share_offline" {
                    assert_eq!(h[header::RETRY_AFTER], "5");
                    assert!(!h.contains_key("x-should-retry"));
                } else {
                    assert_eq!(h["x-should-retry"], "false");
                }
                if status == 403 && !matches!(code, "value_quota_exhausted" | TOOLS) {
                    assert_eq!(
                        h["x-share-router-error-reason"],
                        "share-not-authorized-for-user"
                    );
                }
                if code == "share_address_unknown" {
                    assert_eq!(h["x-share-router-error-reason"], "unregistered-subdomain");
                }
                let v = payload(r).await;
                let msg = v["message"].as_str().unwrap();
                assert_eq!(v["code"], code);
                assert_eq!(v["message"], v["error"]["message"]);
                assert_eq!(msg.contains(en), !lang.starts_with("zh"), "{msg}");
                assert_eq!(msg.contains(zh), !lang.starts_with("en"), "{msg}");
                if lang == "fr" {
                    assert!(msg.find(en) < msg.find(zh));
                }
                assert!(!msg.contains(['\r', '\n']) && !msg.contains("。 "));
                let url = format!("{}/share-market/{link}", f.config.web_origin());
                assert_eq!(v["details"]["url"], url);
                assert!(msg.contains(&url));
                assert!(!v.to_string().contains('@'));
                if status != 404 {
                    assert_eq!(v["details"]["shareName"], ID);
                }
                if code == "value_quota_exhausted" {
                    assert_eq!(v["details"]["resetsAt"], RESET);
                    assert!(msg.contains("$30") && msg.contains("00:23 UTC"));
                }
                if code == TOOLS {
                    // Only Codex has this setting; it cannot help anyone else.
                    assert_eq!(msg.contains("web_search = \"disabled\""), app == "codex");
                    assert!(v["details"]["resetsAt"].is_null());
                }
                match app {
                    "claude" => {
                        assert_eq!(v["type"], "error");
                        assert_eq!(v["error"]["code"], code);
                    }
                    "gemini" => {
                        assert_eq!(v["error"]["code"], status);
                        assert!(v["error"]["status"].is_string());
                    }
                    _ => {
                        assert_eq!(v["error"]["code"], code);
                        assert!(v["error"]["param"].is_null());
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn private_shares_do_not_disclose_even_a_real_rental_or_another_buyers_history() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    let c = f.state.store.conn.lock().await;
    c.execute_batch("UPDATE share_daily_offers SET status='paused';
        UPDATE share_daily_subscriptions SET buyer_email='private@example.org',buyer_user_id='other',whole=1;").unwrap();
    drop(c);
    for path in ["/v1/responses", "/v1/messages"] {
        let r = call_with_key(&f, ID, path, Some(&f.token)).await;
        assert_eq!(r.status(), 403);
        let v = payload(r).await;
        assert_eq!(v["code"], "share_not_purchased");
        assert_eq!(
            v["details"],
            json!({"url":format!("{}/share-market/",f.config.web_origin())})
        );
        let raw = v.to_string();
        for secret in [
            "@", "queue-0", "ended", "rented", "API", "Codex", "Claude", "结束", "整租", "接口",
        ] {
            assert!(!raw.contains(secret), "{raw}");
        }
    }
    let v = payload(
        refused(
            &f,
            &buyer,
            request(&f, "/v1/responses", ID, "fr"),
            "value_quota_exhausted",
        )
        .await,
    )
    .await;
    assert_eq!(v["details"]["resetsAt"], RESET);
    assert!(!v.to_string().contains("daily=") && !v.to_string().contains("扩容"));

    // Listed, but this caller has no right to it: buying comes before the API.
    let c = f.state.store.conn.lock().await;
    c.execute_batch(
        "UPDATE share_daily_offers SET status='active'; UPDATE share_daily_subscriptions SET whole=0",
    )
    .unwrap();
    drop(c);
    let v = payload(call_with_key(&f, ID, "/v1/messages", Some(&f.token)).await).await;
    assert_eq!(v["code"], "share_not_purchased");

    // Its own seller is told about the API, never that they have no access.
    let c = f.state.store.conn.lock().await;
    c.execute_batch(
        "UPDATE share_daily_offers SET status='paused';
         UPDATE shares SET owner_email='owner@example.com' WHERE share_id='queue-0'",
    )
    .unwrap();
    drop(c);
    let v = payload(call_with_key(&f, ID, "/v1/messages", Some(&f.token)).await).await;
    assert_eq!(v["code"], "share_app_mismatch", "{v}");
    assert_eq!(v["details"]["shareName"], ID);
}

#[tokio::test]
async fn a_failed_pay_as_you_go_attempt_still_says_what_stopped_it() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    for (lang, reason) in [
        ("en", "Your wallet balance is too low. "),
        ("zh", "钱包余额不足。"),
    ] {
        let (parts, _) = request(&f, "/v1/responses", ID, lang).into_parts();
        let mut r = Response::new(Body::from("{}"));
        *r.status_mut() = StatusCode::FORBIDDEN;
        r.headers_mut().insert(
            "x-tokenswitch-error-code",
            HeaderValue::from_static("value_quota_exhausted"),
        );
        r.extensions_mut()
            .insert(overflow::Stopped("Your wallet balance is too low."));
        let r = refusals::client(r, &parts, Some(ID), Some(&buyer), Some("owner@example.com"));
        let v = payload(refusals::finish(&f.state, PEER, r).await).await;
        assert!(v["message"].as_str().unwrap().contains(reason), "{v}");
        assert_eq!(v["code"], "value_quota_exhausted");
    }
}

#[tokio::test]
async fn successful_and_unrelated_upstream_responses_need_no_refusal_queries_or_body_reads() {
    use futures_util::FutureExt;
    let f = QueueFixture::new([false; 6], [StatusCode::OK; 6]).await;
    let (parts, _) = request(&f, "/v1/responses", ID, "zh").into_parts();
    // A read would have to wait for this lock, even on the first poll.
    let _locked = f.state.store.conn.lock().await;
    for (status, code, sent) in [
        (200, "value_quota_exhausted", "0"),
        (400, "other", "1"),
        (403, "other", "0"),
        (403, "value_quota_exhausted", "1"),
        (429, "value_quota_exhausted", "0"),
        (500, "other", "0"),
        (503, "share_offline", "0"),
    ] {
        let bytes = b" \xffraw upstream\n";
        let mut r = Response::new(Body::from(&bytes[..]));
        *r.status_mut() = StatusCode::from_u16(status).unwrap();
        r.headers_mut()
            .insert("x-tokenswitch-error-code", code.parse().unwrap());
        r.headers_mut()
            .insert("x-tokenswitch-upstream-sent", sent.parse().unwrap());
        let headers = r.headers().clone();
        let r = refusals::client(r, &parts, Some(ID), Some("buyer"), Some("user@example.org"));
        let r = refusals::finish(&f.state, PEER, r).now_or_never().unwrap();
        assert_eq!(r.headers(), &headers);
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            bytes
        );
    }
}

#[tokio::test]
async fn recent_subscription_is_only_used_for_its_buyer_and_api_within_thirty_days() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    f.state
        .store
        .replace_user_model_routing(&f.config, "owner@example.com", 1, vec![], &HashSet::new())
        .await
        .unwrap();
    let c = f.state.store.conn.lock().await;
    c.execute_batch(
        "UPDATE shares SET owner_email='seller@example.org';
        UPDATE share_daily_offers SET status='closed';
        UPDATE share_daily_subscriptions SET status='ended',ended_ms=unixepoch()*1000-86400000;",
    )
    .unwrap();
    drop(c);
    let direct = payload(call_with_key(&f, ID, "/v1/responses", Some(&f.token)).await).await;
    assert_eq!(direct["code"], "share_subscription_ended");
    assert_eq!(
        direct["details"]["url"],
        format!("{}/share-market/", f.config.web_origin())
    );
    for (app, days, user, show) in [
        ("codex", 1, buyer.as_str(), true),
        ("claude", 1, &buyer, false),
        ("codex", 31, &buyer, false),
        ("codex", 1, "other", false),
    ] {
        f.state.store.conn.lock().await.execute("UPDATE share_daily_subscriptions SET ended_ms=unixepoch()*1000-?1*86400000,buyer_user_id=?2",params![days,user]).unwrap();
        let path = if app == "claude" {
            "/v1/messages"
        } else {
            "/v1/responses"
        };
        let v = payload(call_with_key(&f, "api", path, Some(&f.token)).await).await;
        assert_eq!(v["code"], "user_model_route_not_configured");
        assert_eq!(
            v["message"].as_str().unwrap().contains("queue-0"),
            show,
            "{v}"
        );
    }
}

#[tokio::test]
async fn client_quota_is_deferred_before_copy_and_the_gateway_summarizes_only_the_final_failure() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-error-code",
        HeaderValue::from_static("value_quota_exhausted"),
    );
    let f = QueueFixture::with_primary_headers(
        [true, false, false, false, false, false],
        [StatusCode::FORBIDDEN; 6],
        headers,
    )
    .await;
    enable_outage(&f).await;
    let pending = direct_attempt(&f, &f.token).await;
    assert!(pending.extensions().get::<overflow::Pending>().is_some());
    assert!(!payload(pending).await.to_string().contains("daily="));
    f.state.store.conn.lock().await.execute_batch(
        "UPDATE share_daily_subscriptions SET overflow_key_id=NULL;
         UPDATE share_daily_policy SET sales_enabled=1;
         INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
            total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
            SELECT share_id,share_id,installation_id,'seller',owner_email,'codex','codex_oauth',30,5,50,'active',1,1
            FROM shares WHERE share_id!='queue-0';").unwrap();
    let direct = payload(call_with_key(&f, ID, "/v1/responses", Some(&f.token)).await).await;
    assert_eq!(direct["code"], "value_quota_exhausted");
    assert!(direct["message"].as_str().unwrap().contains("立即扩容"));
    let r = f.request().await;
    assert_eq!(r.status(), 403);
    let body = payload(r).await;
    assert_eq!(body["code"], "value_quota_exhausted");
    let msg = body["message"].as_str().unwrap();
    assert!(
        msg.contains("queue-0 额度用完") && msg.contains("断线") && msg.contains("等 6 份"),
        "{msg}"
    );
    assert!(!msg.contains("queue-3") && !msg.contains("daily="));
    assert_eq!(
        body["details"]["url"],
        format!("{}/share-market/?view=mine", f.config.web_origin())
    );
}

#[tokio::test]
async fn refused_tools_are_explained_and_never_count_against_a_healthy_share() {
    let mut headers = HeaderMap::new();
    headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(TOOLS));
    let mut statuses = [StatusCode::OK; 6];
    statuses[0] = StatusCode::FORBIDDEN;
    let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
    enable_outage(&f).await;
    let r = call_with_key(&f, ID, "/v1/responses", Some(&f.token)).await;
    assert_eq!(r.status(), 403);
    let v = payload(r).await;
    assert_eq!(v["code"], TOOLS);
    assert_eq!(v["details"]["shareName"], ID);
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("web_search = \"disabled\"")
    );
    // Another Share may allow the tools, so the gateway still looks further.
    for _ in 0..4 {
        assert_eq!(f.request().await.status(), StatusCode::OK);
    }
    assert_eq!(f.quota_attempts().await[0].reason, Some("tools"));
    assert_eq!(f.counts(), vec![5, 4, 0, 0, 0, 0]);
    assert!(!f.state.store.route_breakers.is_open(&f.route_id, "queue-0"));
}

#[test]
fn only_known_capacity_codes_explain_a_busy_share() {
    for code in [
        "tokenswitch_share_concurrency_limit_exceeded",
        "tokenswitch_provider_account_concurrency_limit_exceeded",
        "tokenswitch_image_concurrency_limit_exceeded",
        "tokenswitch_free_share_ip_concurrency_limit_exceeded",
        "value_quota_busy",
    ] {
        assert_eq!(
            model_route_attempt_reason(Some(code), false, false),
            Some("busy")
        );
    }
    for code in ["tokenswitch_share_client_banned", "unknown"] {
        assert_eq!(model_route_attempt_reason(Some(code), false, false), None);
    }
}

#[tokio::test]
async fn repeated_capacity_refusals_never_trip_either_breaker() {
    for (code, status, reason) in [
        ("value_quota_busy", 429, "busy"),
        ("tokenswitch_share_concurrency_limit_exceeded", 409, "busy"),
        (
            "tokenswitch_provider_account_concurrency_limit_exceeded",
            409,
            "busy",
        ),
        ("tokenswitch_image_concurrency_limit_exceeded", 409, "busy"),
        (
            "tokenswitch_free_share_ip_concurrency_limit_exceeded",
            409,
            "busy",
        ),
        (
            "tokenswitch_user_concurrency_limit_exceeded",
            409,
            "own_limit",
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("x-tokenswitch-error-code", HeaderValue::from_static(code));
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        let mut statuses = [StatusCode::OK; 6];
        statuses[0] = StatusCode::from_u16(status).unwrap();
        let f = QueueFixture::with_primary_headers([true; 6], statuses, headers).await;
        for n in 1..=5 {
            let r = f.request().await;
            assert_eq!(r.status(), 200);
            if status == 409 {
                assert!(!r.headers().contains_key(header::RETRY_AFTER));
            }
            assert_eq!(f.counts(), [n, n, 0, 0, 0, 0], "{code}");
        }
        let attempts = f.quota_attempts().await;
        assert_eq!(
            attempts
                .iter()
                .map(|a| (
                    a.target_share_id.as_str(),
                    a.outcome,
                    a.status_code,
                    a.reason
                ))
                .collect::<Vec<_>>(),
            [
                ("queue-0", "response", Some(status), Some(reason)),
                ("queue-1", "response", Some(200), None),
            ],
            "{code}"
        );
        // A full Share is no failure: the Owner's failover alert ignores it.
        assert_eq!(
            f.state.metrics.model_route_failover_total_for_tests(),
            if status == 409 { 0 } else { 5 },
            "{code}"
        );
        for scope in [&f.route_id, &f.target_scope().await] {
            assert!(
                !f.state.store.route_breakers.needs_record(
                    scope,
                    "queue-0",
                    crate::route_breaker::BreakerOutcome::Success,
                ),
                "{code}"
            );
        }
    }
}

#[tokio::test]
async fn unknown_browser_addresses_and_head_or_options_keep_the_old_response() {
    for (method, path) in [
        ("GET", "/"),
        ("HEAD", "/v1/models"),
        ("OPTIONS", "/v1/messages"),
    ] {
        let (parts, _) = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap()
            .into_parts();
        let r = refusals::unknown(
            &proxy_test_config("unknown"),
            &parts,
            simple_response(StatusCode::NOT_FOUND, "unregistered-subdomain"),
        );
        assert_eq!(
            axum::body::to_bytes(r.into_body(), 128)
                .await
                .unwrap()
                .as_ref(),
            b"unregistered-subdomain"
        );
    }
}

#[tokio::test]
async fn old_client_history_refusal_is_private_and_neutral() {
    use crate::route_breaker::BreakerOutcome::Neutral;
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    for (lang, header, text) in [
        (
            "zh",
            false,
            "请新开一段对话。卖家升级 Client 后不会再出现。",
        ),
        ("en", true, "Start a new conversation."),
        ("", false, "Another account"),
    ] {
        let (parts, _) = request(&f, "/v1/responses", ID, lang).into_parts();
        let code = "invalid_encrypted_content";
        let mut r = Response::new(Body::from(if header {
            "private error".into()
        } else {
            json!({"error":{"code":code,"message":"private error"}}).to_string()
        }));
        *r.status_mut() = StatusCode::BAD_REQUEST;
        if header {
            r.headers_mut()
                .insert("x-tokenswitch-error-code", code.parse().unwrap());
        }
        let r = overflow::client(
            &f.state,
            &parts,
            r,
            (Some(ID), Some("buyer"), Some("user@example.org")),
            true,
        )
        .await;
        assert!(!overflow::refused(r.status(), r.headers()));
        assert!(!model_route_status_is_failoverable(r.status()));
        assert!(matches!(
            model_route_breaker_outcomes(r.status(), true, false, None),
            (Neutral, Neutral)
        ));
        let r = refusals::finish(&f.state, PEER, r).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert_eq!(r.headers()["x-should-retry"], "false");
        let v = payload(r).await;
        assert_eq!(v["error"]["code"], code);
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains(text));
        if lang.is_empty() {
            assert!(msg.contains("请新开一段对话"));
        }
        assert!(!v.to_string().contains("private"));
    }
}
