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
            "核验已续到 2027-01-24 06:30 UTC。正在挂售的模型继续接单",
        ),
        (
            "token_source_declined",
            json!({"notificationObjectId":"s","reason":"请核对来源"}),
            "请核对来源",
        ),
        (
            "token_source_declined",
            json!({"notificationObjectId":"s","reason":"请补充说明","validUntilMs":1800772200000_i64}),
            "2027-01-24 06:30 UTC 前照常接单",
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
fn overflow_limits_match_the_bell_in_both_languages_and_open_the_subscription() {
    for event in ["token_key_limit_low", "token_key_limit_used"] {
        let low = event == "token_key_limit_low";
        let mut p = json!({
            "subscriptionId":"sub/1","share":"night-pro","label":"Share sds_old","keyId":"k",
            "limitPeriod":"day","limitUnits":"43200000","spentUnits":if low { "35424000" } else { "43200000" },
            "resetsAtMs":1798588800000_i64,
        });
        let bell = localized_copy(event, &p).unwrap();
        if low {
            assert_eq!(bell.title_zh, "night-pro 的按量继续快到今日上限");
            assert_eq!(
                bell.title_en,
                "Pay-as-you-go for night-pro is near today's limit"
            );
            assert!(bell.zh.starts_with("今天最多 $5，已用 $4.10。到上限后，"));
            assert!(
                bell.en
                    .starts_with("You have used $4.10 of today's $5 limit. Once you reach it,")
            );
        } else {
            assert_eq!(bell.title_zh, "night-pro 的按量继续已到今日上限");
            assert_eq!(
                bell.title_en,
                "Pay-as-you-go for night-pro hit today's limit"
            );
            assert!(
                bell.zh.contains("今天最多 $5，已用完。")
                    && bell.zh.contains("等 2026-12-30 00:00 UTC 重置")
            );
            assert!(
                bell.en.contains("today's $5 limit")
                    && bell.en.contains("reset at 2026-12-30 00:00 UTC")
            );
        }
        assert!(
            bell.zh
                .contains("每日额度用完或 Share 停服时，新请求会失败。")
        );
        assert!(
            bell.en
                .contains("while your daily quota is used up or the Share is down")
        );
        let i = item(event, p.clone());
        assert_eq!(purpose(&i), Some("token_key_notice"));
        assert!(!kind(event).unwrap().mandatory);
        let text = check(event, p.clone());
        assert!(text.starts_with(&format!("{} / {}", bell.title_zh, bell.title_en)));
        assert!(text.contains(&format!("{}\n\n{}", bell.zh, bell.en)));
        assert!(
            text.contains("名称 / Share: night-pro") && text.contains("上限重置 / Limit resets")
        );
        assert!(text.contains("调整上限 / Change limit\nhttps://router.example/share-market/?view=mine&daily=sub%2F1&adjust=overflow"));
        let (subject, html, mail) = render_email(&i, ROOT);
        for output in [subject, html, mail, text] {
            for bad in [
                "API Key",
                "API key",
                "密钥",
                "sds_",
                "恢复请求",
                "正在被拒绝",
                "being refused",
            ] {
                assert!(!output.contains(bad));
            }
        }
        p.as_object_mut().unwrap().remove("share");
        p.as_object_mut().unwrap().remove("resetsAtMs");
        let fallback = check(event, p);
        assert!(
            fallback.starts_with("Share 的按量继续")
                && fallback.contains("Pay-as-you-go for your Share")
        );
        assert!(
            !fallback.contains("sds_") && !fallback.contains("重置") && !fallback.contains("reset")
        );
    }
}

#[test]
fn personal_and_legacy_limits_keep_the_key_copy_and_destination() {
    let p = json!({"keyId":"k/1","label":"Share night-pro","limitPeriod":"day","resetsAtMs":1798588800000_i64});
    for (event, title, body) in [
        (
            "token_key_limit_low",
            "API Key 额度快用完 / API key limit is almost reached",
            "This API key has used at least 80% of its limit.",
        ),
        (
            "token_key_limit_used",
            "API Key 额度已用完 / API key limit is reached",
            "This API key has reached its limit.",
        ),
    ] {
        assert!(localized_copy(event, &p).is_none());
        let text = check(event, p.clone());
        assert!(text.starts_with(title) && text.contains(body));
        assert!(
            text.contains("密钥名称 / API key: Share night-pro")
                && text.contains("恢复请求 / Requests resume")
        );
        assert!(text.contains(
            "查看密钥 / Review key\nhttps://router.example/token-market/?view=keys&edit=k%2F1"
        ));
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
        ("contract_suspended", "serviceName"),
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
            if event == "market_access_rejected" && matches!(bad, '\n' | '\r') {
                p[key] = json!(format!("请联系{bad}@shop"));
                assert!(check(event, p.clone()).contains("拒绝理由 / Reason: 请联系 @shop"));
                continue;
            }
            p[key] = json!(format!("PRIVATE{}{bad}", "光".repeat(161)));
            check(event, p.clone());
        }
    }
}

#[test]
fn deposited_vouchers_link_to_the_order_in_mail_and_push() {
    let mut payload = json!({"role":"buyer","action":"delivered","orderId":"order","quantity":2,
        "faceMinor":1000,"creditedMinor":2000,"deliveredBy":"handler"});
    let text = check("voucher_order_updated", payload.clone());
    assert!(text.starts_with("卡密已存入余额 / Your vouchers were added to your balance"));
    assert!(text.contains("2 x $10") && text.contains("查看订单 / View order"));
    assert!(!text.contains("Redeem now"));
    payload["creditedMinor"] = json!(0);
    let old = check("voucher_order_updated", payload);
    assert!(old.contains("卡密已到，去兑换") && old.contains("立即兑换 / Redeem now"));
}

#[test]
fn quota_suggestions_and_actions_follow_only_verified_facts() {
    for event in ["share_daily_quota_low", "share_daily_quota_used"] {
        let used = event == "share_daily_quota_used";
        for can in [Some(true), Some(false), None] {
            for limit in [None, Some(0), Some(5)] {
                let mut p = json!({"role":"buyer","subscriptionId":"sds_1"});
                if let Some(v) = can {
                    p["canAdd"] = json!(v);
                }
                if let Some(v) = limit {
                    p["overflowLimitUsd"] = json!(v);
                }
                let copy = localized_copy(event, &p).unwrap();
                let text = check(event, p);
                assert!(text.contains(&copy.zh) && text.contains(&copy.en));
                let automatic = limit == Some(5);
                let add = can == Some(true) && !automatic;
                let manual = used && limit == Some(0);
                assert_eq!(text.contains("打开订阅可加额度"), add);
                assert_eq!(text.contains("Add quota in your subscription"), add);
                assert_eq!(
                    text.contains("不能加额度"),
                    !automatic && can == Some(false)
                );
                assert_eq!(
                    text.contains("can't add quota"),
                    !automatic && can == Some(false)
                );
                assert_eq!(text.contains("Token 市场按量付费"), manual);
                assert_eq!(text.contains("也可以到 Token 市场按量付费"), manual && add);
                assert_eq!(text.contains("Token Market"), manual);
                assert_eq!(text.contains("up to $5 today"), automatic);
                assert!(text.contains("/share-market/?view=mine&daily=sds_1"));
                assert_eq!(text.contains("adjust=1"), add);
                assert_eq!(text.contains("adjust=overflow"), manual);
                assert_eq!(
                    text.contains("以后自动按量继续 / Set up automatic pay-as-you-go"),
                    manual
                );
            }
        }
    }
}

#[test]
fn approval_copy_distinguishes_permission_from_current_stock_on_every_channel() {
    for opened in [false, true] {
        for can in [Some(true), Some(false), None] {
            let p = json!({"opened":opened,"canRent":can,"productKind":"share","targetKind":"share_daily_pool",
                "targetId":"g","link":"/share-market/?view=pools&pool=g"});
            let event = "market_access_approved";
            let copy = localized_copy(event, &p).unwrap();
            let text = check(event, p);
            assert!(text.contains(&copy.zh) && text.contains(&copy.en));
            assert!(text.contains("/share-market/?view=pools&pool=g"));
            assert_eq!(text.contains("现在可以下单"), can == Some(true));
            assert_eq!(text.contains("You can rent now"), can == Some(true));
            assert_eq!(text.contains("现在租不了"), can == Some(false));
            assert_eq!(
                text.contains("can't be rented right now"),
                can == Some(false)
            );
            assert_eq!(text.contains("开放租用"), opened);
        }
    }
}

#[test]
fn client_pause_keeps_backup_renewal_and_exit_and_does_not_affect_sellers() {
    let c = db();
    for (event, path) in [
        ("client_lease_expiring", "leaseAction=renew"),
        ("client_lease_changed", "leaseAction=end"),
        ("client_lease_exit_free", "leaseAction=end"),
        ("client_price_increase", "leaseAction=renew"),
        ("client_termination_settled", "recordId=lease%3Al"),
    ] {
        let saved = json!({"role":"buyer","leaseId":"l","term":"monthly","endsAt":1800000000,
            "action":"increase","effectiveAt":1800000000,"oldPriceMinor":100,"priceMinor":200,
            "change":{"services":["service"]},"reason":"provider_reclaim","deleted":true});
        for paused in [false, true] {
            c.execute(
                "UPDATE market_finance_control SET new_orders_paused=?1",
                params![paused],
            )
            .unwrap();
            let mut p = saved.clone();
            recheck_advice(&c, "user", event, &mut p, 0);
            let copy = localized_copy(event, &p).unwrap();
            let text = check(event, p);
            assert!(
                text.contains(&copy.zh) && text.contains(&copy.en),
                "{event}"
            );
            assert!(text.contains(path), "{event}");
            let renew = path.ends_with("renew");
            let settled = event == "client_termination_settled";
            assert_eq!(text.contains("leaseAction=backup"), renew);
            assert_eq!(text.contains("view=catalog&scope=all"), !paused && !renew);
            assert_eq!(
                text.contains("现在暂停了新的租用，请先下载备份。"),
                paused && !settled
            );
            assert_eq!(text.contains("download a backup first"), paused && !settled);
            assert_eq!(
                text.contains("可以先租一台新的"),
                !paused && !settled && event != "client_price_increase"
            );
        }
        let mut unknown = saved;
        unknown["rentalsPaused"] = Value::Null;
        let text = check(event, unknown);
        assert!(
            !text.contains("租一台新的")
                && !text.contains("New rentals are paused")
                && !text.contains("scope=all")
        );
    }
    let mut seller = json!({"role":"provider","leaseId":"l","change":{"services":["service"]}});
    recheck_advice(&c, "user", "client_lease_changed", &mut seller, 0);
    assert!(seller.get("rentalsPaused").is_none());
}

#[test]
fn a_failed_advice_lookup_still_prepares_the_notice_and_never_reuses_stale_links() {
    let c = db();
    c.execute_batch(
        "UPDATE token_market_settings SET enabled=1;
        ALTER TABLE market_finance_control RENAME TO missing_finance;",
    )
    .unwrap();
    let mut p = json!({"planAdvice":{"offerId":"x","dailyUsd":30,"days":7,"family":"openai",
        "tokenUnits":"277344000","savingUnits":"360000000"}});
    recheck_advice(&c, "user", "token_balance_low", &mut p, 0);
    let text = check("token_balance_low", p);
    assert!(!text.contains("看这份包月") && text.contains("去充值 / Top up"));
    for event in ["client_lease_exit_free", "share_daily_ended"] {
        let mut p = if event.starts_with("client") {
            json!({"role":"buyer","leaseId":"l"})
        } else {
            json!({"role":"buyer","trial":true,"reason":"trial_over","offerId":"x","minDailyUsd":30,"startingPriceCents":1500})
        };
        recheck_advice(&c, "user", event, &mut p, 0);
        let text = check(event, p);
        assert!(!text.contains("暂停") && !text.contains("scope=all") && !text.contains("offer=x"));
    }
}

#[test]
fn unknown_token_switch_still_allows_both_channel_attempts_without_edit_links() {
    let c = db();
    c.execute_batch("ALTER TABLE token_market_settings RENAME TO missing_token_settings")
        .unwrap();
    for (event, mut p) in [
        (
            "token_key_limit_used",
            json!({"keyId":"k","label":"Main","limitUnits":"8640000"}),
        ),
        (
            "token_balance_out",
            json!({"availableUnits":"0","planAdvice":{"offerId":"offer"}}),
        ),
        (
            "token_price_blocked",
            json!({"keyId":"k","items":[{"model":"m","label":"Main","keyId":"k","cap":100000,"price":200000}]}),
        ),
    ] {
        recheck_advice(&c.page(), "user", event, &mut p, 0);
        assert_eq!(p["tokenActions"], false);
        assert!(p.get("planAdvice").is_none());
        let text = check(event, p.clone());
        assert!(text.contains("查看 / View"));
        for bad in [
            "提高",
            "Raise the cap",
            "edit=",
            "Top up",
            "去充值",
            "adjust=",
        ] {
            assert!(!text.contains(bad), "{event}: {bad}");
        }
    }

    let mut notice = task(&c);
    notice.event_kind = "token_balance_out".into();
    notice.payload = json!({"availableUnits":"0"});
    assert!(notice_current_tx(&c, &notice, AT).unwrap());
    recheck_advice(
        &c.page(),
        "user",
        &notice.event_kind,
        &mut notice.payload,
        0,
    );
    let (subject, html, text) = render_email(&notice, ROOT);
    let mut mail = envelope();
    mail["subject"] = subject.into();
    mail["html"] = html.into();
    mail["text"] = text.into();
    let tg = json!({"target":"chat","text":render(&notice, ROOT).1});
    for (channel, envelope) in [("email", mail), ("telegram", tg)] {
        let attempt = sending(
            delivery::prepare_tx(
                &c,
                &notice,
                channel,
                purpose(&notice).unwrap(),
                envelope,
                true,
                AT,
            )
            .unwrap(),
        );
        let body = attempt.envelope["text"].as_str().unwrap();
        assert!(body.contains("余额不足") && body.contains("Your balance is below"));
        assert!(!body.contains("Top up"));
    }
}
