use super::*;

const ROOT: &str = "https://router.example";

fn check(event: &str, payload: Value) -> String {
    let i = item(event, payload);
    let (subject, html, mail) = render_email(&i, ROOT);
    let (title, telegram) = render(&i, ROOT);
    let n = market_copy::notice(&i, ROOT).unwrap();
    assert_eq!(subject, format!("TokenSwitch: {title}"), "{event}");
    let (zh, en) = title.split_once(" / ").unwrap();
    assert!(
        !zh.is_ascii() && en.contains(|c: char| c.is_ascii_alphabetic()),
        "{title}"
    );
    assert!(html.contains(&escape_html(&title)));
    for output in [&subject, &html, &mail, &telegram] {
        assert!(has_both(output), "{event}: {output}");
        for bad in [
            "{",
            "}",
            "null",
            "PRIVATE",
            "evil.example",
            "Provider",
            "反代",
        ] {
            assert!(!output.contains(bad), "{event}: {bad}");
        }
        // The footer joins its two languages with "。 / ".
        assert!(!output.replace("。 / ", "").contains("。 "), "{event}");
    }
    let (zh, en) = n.intro.split_once("\n\n").unwrap();
    assert!(
        !zh.is_ascii() && en.contains(|c: char| c.is_ascii_alphabetic()),
        "{}",
        n.intro
    );
    assert!(html.contains(&escape_html(&n.intro).replace("\n\n", "<br><br>")));
    assert!(mail.contains(&n.intro) && telegram.contains(&n.intro));
    assert!(telegram.starts_with(&title));
    assert!(!mail.contains("\n\n\n") && !telegram.contains("\n\n\n"));
    for body in [&html, &mail] {
        assert!(body.contains("请勿分享") && body.contains("Never share"));
    }
    for (label, value) in n.rows {
        assert!(
            has_both(label) && !value.trim().is_empty(),
            "{label}: {value}"
        );
        assert!(html.contains(label) && html.contains(&escape_html(&value)));
        let fact = format!("{label}: {value}");
        assert!(
            mail.contains(&fact) && telegram.contains(&fact),
            "{event}: {fact}"
        );
    }
    if let Some(url) = email::destination(&i, ROOT) {
        assert!(has_both(n.cta) && html.contains(n.cta));
        assert!(html.contains(&format!("href=\"{}\"", escape_html(&url))));
        for body in [&mail, &telegram] {
            assert!(
                body.contains(n.cta) && body.contains(&url),
                "{event}: {body}"
            );
        }
    }
    if let Some((label, url)) = n.extra {
        assert!(has_both(label) && html.contains(&escape_html(&url)));
        assert!(mail.contains(&url) && telegram.contains(&url));
    } else {
        assert!(mail.contains(&telegram), "{event}");
    }
    if event.starts_with("market_access_") || event == "market_alert_matched" {
        assert!(!telegram.contains("/account/wallet/") && !mail.contains("/account/wallet/"));
    }
    telegram
}

#[test]
fn market_events_share_bilingual_content_including_old_snapshots() {
    let cases = [
        (
            "market_access_requested",
            json!({"buyerEmail":"buyer@example.org","productKind":"share","link":"/account/provider-settings/?tab=access#access-request-r"}),
            "买家 / Buyer: buyer@example.org",
        ),
        (
            "market_access_approved",
            json!({"productKind":"client_host","supplierEmail":"seller@example.org","cyclePriceMinor":1234}),
            "月租 / Price per month: $12.34",
        ),
        (
            "market_access_rejected",
            json!({"productKind":"share","reason":"先不出租给新账号"}),
            "先不出租给新账号",
        ),
        (
            "voucher_order_updated",
            json!({"role":"buyer","action":"paymentReminder","minutes":5,"orderId":"o"}),
            "订单 5 分钟后作废",
        ),
        (
            "voucher_card_redeemed",
            json!({"amountUnits":"86400000","code":"PRIVATE"}),
            "$10.00",
        ),
        (
            "voucher_seller_changed",
            json!({"suspended":true}),
            "请继续处理进行中的订单",
        ),
        (
            "market_sold",
            json!({"market":"token","share":"星光","model":"型号","netUnits":"1","notificationObjectId":"s"}),
            "星光 在 Token 市场卖出第一单",
        ),
        (
            "seller_income_week",
            json!({"netUnits":"8640000","creditedUnits":"8640000"}),
            "已进余额 $1.00",
        ),
        (
            "market_alert_matched",
            json!({"market":"share","criteria":{"dailyUsd":30,"provider":"openai"},"lowestPrice":"$6.00","needsApproval":true,"link":"/share-market/?view=shop&dailyUsd=30"}),
            "最低价（30 天） / Lowest price (30 days): $6.00",
        ),
        (
            "token_offer_changed",
            json!({"items":[{"supplier":"router_verified","model":"astra","modelCount":1,
                "fromPpm":500000,"toPpm":100000,"atMs":1800000000000_i64,"feeBps":1000,
                "shares":["studio-pro"]}],"actor":"PRIVATE","explanation":"PRIVATE","privateNote":"PRIVATE"}),
            "4.5 折变成 0.9 折",
        ),
        (
            "token_listing_stopped",
            json!({"notificationObjectId":"s","reason":"suspended","allShares":true}),
            "暂停你的全部 Share",
        ),
        (
            "token_listing_resumed",
            json!({"notificationObjectId":"s","share":"星光","reason":"ready"}),
            "至少有一个挂售模型",
        ),
        (
            "token_source_verified",
            json!({"shareId":"s","share":"夜间","reason":"PRIVATE"}),
            "自定义来源已通过核验",
        ),
        (
            "token_source_verified",
            json!({"shareId":"s","share":"夜间","validUntilMs":1800772200000_i64}),
            "核验已续到 1月24日 06:30（UTC）。正在挂售的模型继续接单",
        ),
        (
            "token_source_declined",
            json!({"notificationObjectId":"s","reason":"请核对来源"}),
            "请核对来源",
        ),
        (
            "token_source_declined",
            json!({"notificationObjectId":"s","reason":"请补充说明","validUntilMs":1800772200000_i64}),
            "1月24日 06:30（UTC）前照常接单",
        ),
        (
            "token_balance_low",
            json!({"availableUnits":"8640000","hoursLeft":0}),
            "不到一小时 / Less than an hour",
        ),
        (
            "token_balance_out",
            json!({"availableUnits":"0"}),
            "新请求正在被拒绝",
        ),
        (
            "token_key_limit_low",
            json!({"label":"写作助手","keyId":"k/1","limitPeriod":"day","limitUnits":"8640000"}),
            "写作助手",
        ),
        (
            "token_key_limit_used",
            json!({"keyId":"k","limitPeriod":"month","spentUnits":"8640000"}),
            "每月 / Monthly",
        ),
        (
            "share_daily_quota_low",
            json!({"share":"测试分享","subscriptionId":"s","dailyUsd":20}),
            "测试分享",
        ),
        (
            "share_daily_quota_used",
            json!({"subscriptionId":"s","overflowLimitUsd":0}),
            "adjust=overflow",
        ),
        (
            "client_ai_unreachable",
            json!({"clientLabel":"工作电脑","services":"模型服务甲","notificationObjectId":"lease"}),
            "模型服务甲",
        ),
        (
            "client_termination_settled",
            json!({"role":"provider","clientReference":"新主机","compensationUnits":"8640000","terminationId":"t"}),
            "卖家补偿 / Total seller compensation: $1.00",
        ),
        (
            "client_termination_claim",
            json!({"role":"provider","action":"opened","responseDeadline":AT,"claim":"PRIVATE"}),
            "72 小时内减免",
        ),
    ];
    for (event, mut p, needle) in cases {
        p["status"] = json!("PRIVATE_STATUS");
        p["note"] = json!("PRIVATE_NOTE");
        p["url"] = json!("https://evil.example");
        let text = check(event, p);
        assert!(text.contains(needle), "{event}: {text}");
        let old = check(event, json!({}));
        assert!(!old.contains("$0.00"), "{event}: {old}");
    }
}

#[test]
fn access_and_stock_notices_show_only_the_intended_facts_and_open_the_market() {
    for (kind, path) in [
        ("share", "/share-market/"),
        ("client_host", "/client-market/"),
    ] {
        for event in [
            "market_access_requested",
            "market_access_approved",
            "market_access_rejected",
        ] {
            let request = event == "market_access_requested";
            let link = if request && kind == "share" {
                "/account/provider-settings/?tab=access#access-request-r"
            } else {
                path
            };
            let text = check(
                event,
                json!({"productKind":kind,"opened":true,"link":link,"targetLabel":"PRIVATE",
                "buyerEmail":if request {"buyer@test.org"} else {"PRIVATE"},
                "supplierEmail":if request {"PRIVATE"} else {"seller@test.org"},
                "reason": if event=="market_access_rejected" {"先不出租给新账号"} else {"PRIVATE"}}),
            );
            assert!(text.contains(&format!("{ROOT}{link}")));
            assert!(text.contains(if request {
                "buyer@test.org"
            } else {
                "seller@test.org"
            }));
            assert_eq!(text.contains("开放租用"), event == "market_access_approved");
            assert!(!text.contains("Price per month"));
        }
    }
    for (market, criteria, expected) in [
        ("token", json!({"model":"中文模型"}), "中文模型"),
        ("token", json!({}), "任意模型"),
        (
            "share",
            json!({"whole":true,"provider":"anthropic"}),
            "整租 Share / A whole Share · Claude",
        ),
        (
            "share",
            json!({"whole":false,"dailyUsd":12}),
            "Daily Share quota $12",
        ),
        ("client", json!({"country":"JP"}), "日本 / Japan"),
        ("client", json!({}), "不限地区"),
        ("voucher", json!({}), "有卡密在售"),
        ("voucher", json!({"amountUsd":20}), "有够 $20 的卡密"),
    ] {
        let text = check(
            "market_alert_matched",
            json!({"market":market,"criteria":criteria,"link":"https://evil.example/"}),
        );
        assert!(text.contains(expected) && text.contains("先到先得，不预留"));
        let path = if market == "voucher" {
            "/vouchers/".to_string()
        } else {
            format!("/{market}-market/")
        };
        assert!(text.contains(&format!("{ROOT}{path}")));
    }
    for (continent, name) in [
        ("asia", "亚洲 / Asia"),
        ("europe", "欧洲 / Europe"),
        ("north_america", "北美洲 / North America"),
        ("south_america", "南美洲 / South America"),
        ("oceania", "大洋洲 / Oceania"),
        ("africa", "非洲 / Africa"),
        ("other", "其他地区 / Other regions"),
    ] {
        let link = format!("/client-market/?continent={continent}");
        let text = check(
            "market_alert_matched",
            json!({"market":"client","criteria":{"continent":continent},"lowestPrice":"$3.25","needsApproval":true,"link":link}),
        );
        for expected in [
            name,
            &link,
            "最低月租 / Lowest price per month: $3.25",
            "需要卖家先同意 / Seller approval is required first.",
        ] {
            assert!(text.contains(expected), "{text}");
        }
    }
}

#[test]
fn voucher_rate_notices_recheck_sales_before_delivery() {
    let c = crate::test_support::database().unwrap();
    crate::market_vouchers::tests::fx_listings(&c, "user", "CNY", &[100]);
    crate::market_vouchers::tests::fx_listings(&c, "other", "CNY", &[100]);
    let at = "2026-12-30T09:00:00Z";
    let now = DateTime::parse_from_rfc3339(at).unwrap().timestamp();
    let current = |rate| {
        notice_current_tx(
            &c,
            &item("voucher_seller_changed", json!({"rate":rate})),
            at,
        )
        .unwrap()
    };
    assert!(current("missing"));
    c.execute(
        "INSERT INTO market_fx_rate_cache VALUES(1,7200000,?1,?1)",
        params![now],
    )
    .unwrap();
    assert!(!current("missing"));
    c.execute(
        "UPDATE market_fx_rate_cache SET source_timestamp=?1",
        params![now - 48 * 3600 - 1],
    )
    .unwrap();
    assert!(current("stale"));
    c.execute(
        "UPDATE market_fx_rate_cache SET source_timestamp=?1",
        params![now],
    )
    .unwrap();
    assert!(!current("stale"));
    c.execute_batch(
        "DELETE FROM market_fx_rate_cache;
        UPDATE market_voucher_listings SET active=0 WHERE seller='user';",
    )
    .unwrap();
    assert!(!current("missing"));
    c.execute(
        "UPDATE market_voucher_listings SET active=1,currency='USD' WHERE seller='user'",
        [],
    )
    .unwrap();
    assert!(!current("missing"));
}

#[test]
fn voucher_roles_and_deadlines_use_only_confirmed_facts() {
    let actions: Value = serde_json::from_str(include_str!(
        "../../../frontend/lib/voucher-order-notices.json"
    ))
    .unwrap();
    for action in actions.as_object().unwrap().keys() {
        for role in ["buyer", "seller", "handler"] {
            let p = json!({"role":role,"action":action,"orderId":"o/1","quantity":2,"faceMinor":1000,
                "payMinor":1234,"currency":"USD","dueAt":AT,"minutes":9,"deliveredBy":"seller",
                "instructions":"PRIVATE_PAY","evidence":"PRIVATE_PROOF","note":"PRIVATE_ORDER","transferNote":"PRIVATE_TRANSFER",
                "question":"PRIVATE_QUESTION","appeal":"PRIVATE_APPEAL","reason":"PRIVATE_REASON","email":"buyer@evil.example"});
            let text = check("voucher_order_updated", p);
            assert!(text.contains("o%2F1"));
            if action == "asked" {
                assert!(text.contains("处理人有问题要你回答") && text.contains("question for you"));
            }
            if action == "disputed" && role != "handler" {
                assert_eq!(text.matches("2026-10-25 12:00 UTC").count(), 1);
                assert!(text.contains("截止时间后") && text.contains("After the deadline"));
            }
            if action == "appealed" && role == "handler" {
                assert!(text.contains("买家申诉") && text.contains("Buyer appeal"));
            }
            if role == "seller" && action == "paid" {
                assert_eq!(text.matches("$12.34").count(), 1);
                assert_eq!(text.matches("2026-10-25 12:00 UTC").count(), 1);
                assert!(text.contains("1 小时") && text.contains("1 hour"));
            }
            check(
                "voucher_order_updated",
                json!({"role":role,"action":action}),
            );
        }
    }
    for by in [json!("handler"), Value::Null] {
        let text = check(
            "voucher_order_updated",
            json!({"role":"seller","action":"delivered","deliveredBy":by,"payMinor":1234,"currency":"USD"}),
        );
        assert!(!text.contains("12.34") && !text.contains("已收") && !text.contains("receipt of"));
    }
    assert!(check("voucher_seller_changed", json!({"suspended":false})).contains("可以重新挂售"));
    for (rate, reason) in [
        ("missing", "暂时取不到汇率，"),
        ("stale", "汇率超过 48 小时没有更新，"),
    ] {
        let text = check("voucher_seller_changed", json!({"rate":rate}));
        assert!(text.starts_with("人民币卡密暂停出售 / CNY voucher sales paused"));
        assert!(text.contains(reason) && text.contains("不用重新上架。进行中的订单不受影响。"));
        assert!(text.ends_with("/vouchers/?view=selling"));
    }
}

#[test]
fn sale_listing_quota_and_termination_variants_match_on_both_channels() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../frontend/lib/seller-notices.test.json"
    ))
    .unwrap();
    for case in cases {
        let mut p = case["payload"].clone();
        p["notificationObjectId"] = case["objectId"].clone();
        check(case["eventKind"].as_str().unwrap(), p);
    }
    let listings: Value =
        serde_json::from_str(include_str!("../../../frontend/lib/token-listing.json")).unwrap();
    for (reason, translations) in listings.as_object().unwrap() {
        let event = if reason == "ready" {
            "token_listing_resumed"
        } else {
            "token_listing_stopped"
        };
        let text = check(event, json!({"reason":reason,"notificationObjectId":"s"}));
        for lang in ["zh", "en"] {
            assert!(text.contains(translations[lang].as_str().unwrap()));
        }
    }
    for (period, expected) in [
        ("day", "每天 / Daily"),
        ("week", "每周 / Weekly"),
        ("month", "每月 / Monthly"),
        ("total", "总额度 / Total"),
        ("monthly", "每月 / Monthly"),
    ] {
        for event in ["token_key_limit_low", "token_key_limit_used"] {
            assert!(check(event, json!({"limitPeriod":period})).contains(expected));
        }
    }
    for event in ["share_daily_quota_low", "share_daily_quota_used"] {
        let text = check(
            event,
            json!({"subscriptionId":"s","overflowLimitUsd":5,"resetsAtMs":1792972800000i64}),
        );
        assert!(text.contains("up to $5 today") && text.contains("额度重置"));
        assert!(!text.contains("adjust="));
    }
    for event in ["token_balance_low", "token_balance_out"] {
        let text = check(
            event,
            json!({"hoursLeft":2,"planAdvice":{"family":"openai","days":14,"dailyUsd":30,"offerId":"offer/1","tokenUnits":"277344000","savingUnits":"360000000"}}),
        );
        assert!(text.contains("ChatGPT") && text.contains("offer=offer%2F1&dailyUsd=30"));
    }
    for role in ["buyer", "provider", "handler"] {
        for action in ["opened", "responded"] {
            check(
                "client_termination_claim",
                json!({"role":role,"action":action,"terminationId":"t","note":"PRIVATE"}),
            );
        }
        for reason in ["trial_completed", "provider_reclaim", "voluntary"] {
            check(
                "client_termination_settled",
                json!({"role":role,"reason":reason,"terminationId":"t"}),
            );
        }
    }
    let text = check(
        "client_termination_settled",
        json!({"role":"buyer","leaseId":"l","reason":"provider_reclaim","deleted":true}),
    );
    assert!(
        text.contains("卖家已收回机器") && text.contains("lease%3Al") && text.contains("再租一台")
    );
}

#[test]
fn readable_text_is_trimmed_escaped_and_bounded_without_relaxing_identifiers() {
    for (event, key) in [
        ("token_key_limit_low", "label"),
        ("token_source_declined", "reason"),
        ("market_access_rejected", "reason"),
        ("share_daily_quota_low", "share"),
        ("token_listing_resumed", "share"),
        ("client_ai_unreachable", "clientLabel"),
        ("client_ai_unreachable", "services"),
        ("client_termination_claim", "clientReference"),
        ("market_access_requested", "serviceName"),
    ] {
        let mut p =
            json!({"keyId":"中文编号","buyerEmail":"中文@example.org","limitPeriod":"中文周期"});
        p[key] = json!("  星光<&\"'>  ");
        let text = check(event, p.clone());
        assert!(text.contains(": 星光<&\"'>\n"));
        assert!(
            !text.contains("中文编号") && !text.contains("中文@") && !text.contains("中文周期")
        );
        let html = render_email(&item(event, p.clone()), ROOT).1;
        assert!(html.contains("星光&lt;&amp;&quot;&#39;&gt;") && !html.contains("星光<"));
        p[key] = json!("光".repeat(160));
        assert!(check(event, p.clone()).contains(&"光".repeat(160)));
        p[key] = json!("光".repeat(161));
        let text = check(event, p.clone());
        assert!(
            text.contains(&format!("{}…", "光".repeat(159))) && !text.contains(&"光".repeat(160))
        );
        for bad in [
            '\n', '\r', '\t', '\0', '\u{7f}', '\u{85}', '\u{2028}', '\u{2029}',
        ]
        .into_iter()
        .chain('\u{202a}'..='\u{202e}')
        .chain('\u{2066}'..='\u{2069}')
        {
            p[key] = json!(format!("PRIVATE{}{bad}", "光".repeat(161)));
            check(event, p.clone());
        }
    }
}
