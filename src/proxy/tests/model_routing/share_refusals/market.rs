use super::*;
use futures_util::FutureExt;

#[tokio::test]
async fn no_share_recommends_only_the_requested_api_in_each_language() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    setup(&f).await;
    f.state
        .store
        .replace_user_model_routing(&f.config, "owner@example.com", 1, vec![], &HashSet::new())
        .await
        .unwrap();
    for (app, name, path, other) in [
        ("codex", "Codex", "/v1/responses", "claude"),
        ("claude", "Claude", "/v1/messages", "gemini"),
        (
            "gemini",
            "Gemini",
            "/v1beta/models/test:generateContent",
            "codex",
        ),
    ] {
        for (guide, link, en, zh) in [
            (
                json!({"share":{"apps":[app]}, "token":{"apps":[app]}}),
                "/share-market/",
                ". Buy one.",
                "。购买",
            ),
            (
                json!({"share":{"apps":[other]}, "token":{"apps":[app]}}),
                "/token-market/",
                " and none are for sale. Use a Token Market key and pay as you go:",
                "，也没有在售的，可换用 Token 市场的 Key 按用量付费",
            ),
            (
                json!({"share":{"apps":[other]}, "token":{"apps":[other]}}),
                "/share-market/",
                " and none are in stock. Get notified when one is:",
                "，现在也没有货，可设到货提醒",
            ),
            (
                json!({"share":null,"token":{"apps":[app]}}),
                "/",
                ". See the home page.",
                "。查看首页",
            ),
        ] {
            *f.state.store.market_guide.lock().await = Some((std::time::Instant::now(), guide));
            let url = format!("{}{link}", f.config.web_origin());
            let en = format!("You have no available {name} Share{en}");
            let zh = format!("你没有可用的 {name} Share{zh}");
            for (lang, expected) in [
                ("en", format!("{en} {url}")),
                ("zh-CN", format!("{zh}：{url}")),
                ("fr", format!("{en} {zh}：{url}")),
            ] {
                let r = user_model_proxy_handler(
                    State(f.state.clone()),
                    ConnectInfo(PEER),
                    request(&f, path, "api", lang),
                )
                .await;
                assert_eq!(r.status(), StatusCode::NOT_FOUND);
                let h = r.headers();
                assert_eq!(
                    h["x-tokenswitch-error-code"],
                    "user_model_route_not_configured"
                );
                assert_eq!(h["x-tokenswitch-error-scope"], "share");
                assert_eq!(h["x-share-router-error"], "true");
                assert_eq!(h["x-should-retry"], "false");
                assert_eq!(h[header::CACHE_CONTROL], "no-store");
                let body = payload(r).await;
                assert_eq!(body["code"], "user_model_route_not_configured");
                assert_eq!(body["message"], expected);
                assert_eq!(body["error"]["message"], expected);
                assert_eq!(body["details"]["url"], url);
                assert_eq!(body["details"]["appType"], app);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn guide_timeout_releases_the_database_and_never_caches_half_a_guide() {
    let config = proxy_test_config("no-share-guide-timeout");
    let state = proxy_test_state(&config, Arc::new(ProxyRegistry::default()));
    let stale = (
        std::time::Instant::now() - Duration::from_secs(60),
        json!({"share":{"apps":["codex"]}}),
    );
    *state.store.market_guide.lock().await = Some(stale.clone());
    let _blocked = state.store.token_market_catalog.lock().await;
    let start = tokio::time::Instant::now();
    let mut call = std::pin::pin!(model_route_not_configured(
        &state,
        "new",
        "new@example.org",
        "codex",
        None,
        None,
        None,
    ));
    assert!(futures_util::poll!(&mut call).is_pending());
    assert!(state.store.market_guide.try_lock().is_err());
    assert!(state.store.conn.try_lock().is_ok());
    let AppError::Coded {
        message, details, ..
    } = call.await
    else {
        panic!()
    };
    assert_eq!(start.elapsed(), Duration::from_secs(1));
    let home = format!("{}/", config.web_origin());
    assert_eq!(details["url"], home);
    assert_eq!(
        message,
        format!(
            "You have no available Codex Share. See the home page. 你没有可用的 Codex Share。查看首页：{home}"
        )
    );
    assert_eq!(
        state.store.market_guide.try_lock().unwrap().as_ref(),
        Some(&stale)
    );
    assert!(state.store.conn.try_lock().is_ok());
    let _ = std::fs::remove_file(&config.database.path);
}

#[tokio::test]
async fn eligible_shares_and_recent_subscriptions_skip_the_guide_and_keep_their_text() {
    let f = QueueFixture::new([true; 6], [StatusCode::OK; 6]).await;
    let buyer = setup(&f).await;
    let end = Utc::now().timestamp_millis() - 86_400_000;
    let date = chrono::DateTime::from_timestamp_millis(end)
        .unwrap()
        .format("%Y-%m-%d UTC")
        .to_string();
    f.state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE share_daily_subscriptions SET status='ended',ended_ms=?1 WHERE id='sub'",
            params![end],
        )
        .unwrap();
    let _blocked = f.state.store.market_guide.lock().await;
    let origin = f.config.web_origin();
    for (count, expected) in [
        (
            0,
            format!(
                "Your subscription to queue-0 ended on {date}. Renew or choose another Share. queue-0 的订阅已于 {date} 结束。续订或换一份：{origin}/share-market/"
            ),
        ),
        (
            1,
            format!(
                "No matching rule. Set up a gateway rule for your eligible Shares (1) at 没有匹配的规则。你有 1 份可用的 Share，请到统一网关配置规则：{origin}/gateway/?protocol=codex"
            ),
        ),
    ] {
        let c = f.state.store.conn.lock().await;
        let call = refusals::no_route(&f.state, c, &buyer, "codex", count, None, json!({}));
        let AppError::Coded { message, .. } = call.now_or_never().unwrap() else {
            panic!()
        };
        assert_eq!(message, expected);
    }
}
