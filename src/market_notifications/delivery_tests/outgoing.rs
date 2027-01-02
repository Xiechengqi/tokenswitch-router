use super::*;

const ROOT: &str = "https://router.example";

fn example(event: &str) -> Value {
    let ms = 1792929600000_i64;
    match event {
        "owner_alert" => {
            json!({"incidentIds":["i"],"items":[{"title":"服务异常 / Service alert","zh":"请检查服务。","en":"Check the service.","path":"/metrics/?tab=alerts"}]})
        }
        "email_check" => json!({"notificationObjectKind":"email_check"}),
        "login_password_changed" => json!({"source":"web","firstSet":true}),
        "login_new_device" => {
            json!({"label":"Chrome · Windows","country":"US","method":"password","external":true})
        }
        "chat_reply" => {
            json!({"count":2,"name":"访客","clientLabel":"上海","installationId":"install"})
        }
        "client_console_down" => {
            json!({"clients":[{"installationId":"inst","clientLabel":"host","sinceMs":ms}]})
        }
        "share_account_failed" => {
            json!({"clientLabel":"上海","clientSubdomain":"east","accounts":[{"name":"账号","sinceMs":ms,"shares":[{"name":"test","id":"share"}]}]})
        }
        "share_account_low" | "share_account_used_up" => {
            json!({"shares":[{"id":"s","name":"east"}],"plan":"Pro","usedPercent":90,"resetsAtMs":ms})
        }
        "share_access_granted"
        | "share_access_ended"
        | "share_free_ended"
        | "share_free_listed" => {
            json!({"shares":[{"id":"s","name":"east","dailyUnits":"86400","offerId":"offer","expiresAtMs":ms}]})
        }
        "market_access_requested" | "market_access_approved" | "market_access_rejected" => {
            json!({"productKind":"share","cyclePriceMinor":200,"buyerEmail":"buyer@example.test","supplierEmail":"seller@example.test"})
        }
        "market_alert_matched" => json!({"market":"share","criteria":{"whole":true}}),
        "market_sold" => {
            json!({"market":"client","installationId":"install","clientLabel":"北京","priceMinor":100,"paidUntil":AT})
        }
        "seller_income_week" => {
            json!({"netUnits":"8640000","bestLabel":"模型","count":1,"pendingUnits":"8640000","unlockAt":AT})
        }
        "market_maintenance" => {
            json!({"action":"scheduled","reason":"network","startMs":ms,"endMs":ms+60000,"items":[{"kind":"seat","share":"east","id":"rental"}]})
        }
        "share_daily_changed" => {
            json!({"subscriptionId":"sub","share":"west","changes":[{"kind":"model","before":"A","after":"B"}]})
        }
        "share_daily_listing_idle" | "share_daily_ending" => {
            json!({"role":"provider","items":[{"share":"west","kind":"share","atMs":ms,"lastEndMs":ms,"days":7}]})
        }
        "share_listing_expiring" => json!({"role":"provider","stage":72,"items":[{
            "installationId":"a","shareId":"s","client":"west","listings":1,"subscriptions":1,
            "lastSeenMs":ms,"deadlineMs":ms+604800000,"resumes":true
        }]}),
        "share_daily_refunded" => {
            json!({"day":20000,"amountMinor":100,"items":[{"share":"east","amountMinor":100}]})
        }
        "share_daily_self_use"
        | "share_daily_private_use"
        | "share_daily_order_failed"
        | "share_daily_order_waiting" => {
            json!({"share":"east","shareId":"s","role":"provider","amountUnits":"8640000","count":1,"deadlineMs":ms})
        }
        "share_daily_failed"
        | "share_daily_ended"
        | "share_daily_declined"
        | "share_daily_exit_available"
        | "share_daily_down"
        | "share_daily_back"
        | "share_daily_quota_low"
        | "share_daily_quota_used"
        | "share_daily_renewal"
        | "share_daily_renewal_short"
        | "share_daily_paused" => {
            json!({"share":"east","role":"buyer","subscriptionId":"s","amountUnits":"8640000","shortfallUnits":"86400","reason":"balance","atMs":ms,"deadlineMs":ms,"resetsAtMs":ms,"dailyUsd":10,"days":7})
        }
        "share_pool_reached" | "share_pool_bound" | "share_pool_failed" => {
            json!({"role":"buyer","bindByMs":ms,"startsMs":ms,"reason":"target_missed"})
        }
        "share_quota_low" | "share_quota_exhausted" => {
            json!({"subscriptionId":"rental","share":"east"})
        }
        "share_termination_updated" => {
            json!({"terminationId":"termination","role":"provider","stage":"accepted","deadlineMs":ms})
        }
        "client_termination_claim" | "client_termination_settled" => {
            json!({"terminationId":"termination","role":"provider","stage":"settled","clientReference":"上海","responseDeadline":AT,"walletReturnUnits":"8640000"})
        }
        "client_lease_down"
        | "client_lease_back"
        | "client_lease_exit_free"
        | "client_lease_changed"
        | "client_price_increase"
        | "client_price_changed"
        | "client_lease_expiring"
        | "client_ai_unreachable" => {
            json!({"leaseId":"rental","notificationObjectId":"lease:rental","clientLabel":"上海","role":"buyer","term":"monthly","startedAt":1792929600,"seconds":900,"effectiveAt":1792929600,"oldPriceMinor":90,"endsAt":1792929600,"change":{"services":["AI"]},"services":"AI","priceMinor":100,"newPriceMinor":150,"renewsAt":AT})
        }
        "voucher_order_updated" => {
            json!({"action":"paid","role":"seller","orderId":"o","payMinor":123,"dueAt":AT})
        }
        "voucher_card_redeemed" => json!({"amountMinor":100}),
        "voucher_seller_changed" => json!({"suspended":true}),
        "wallet_transfer_sent"
        | "wallet_transfer_received"
        | "wallet_transfer_pending"
        | "wallet_transfer_cancelled"
        | "wallet_transfer_return_requested"
        | "wallet_transfer_return_resolved" => {
            json!({"amountMinor":100,"transferId":"t","senderEmail":"payer@example.test","recipientEmail":"payee@example.test","approved":true})
        }
        "wallet_passkey_registered" | "wallet_passkey_recovery" => {
            json!({"notificationObjectKind":"wallet"})
        }
        "commission_policy_changed" => json!({"effectiveAt":AT,"rateBps":100}),
        "finance_hold" | "earnings_held" | "earnings_released" => {
            json!({"reason":"dispute","role":"provider","amountMinor":100})
        }
        "topup_credited"
        | "topup_credited_received"
        | "topup_refunded"
        | "topup_duplicate_payment"
        | "topup_review_required"
        | "topup_payment_not_found"
        | "topup_reversed" => {
            json!({"orderId":"o","reference":"ref","amountMinor":100,"channel":"binance_pay","creditMinor":95,"feeMinor":5,"received":"1.00 USDT","ordered":"1.00 USDT","fromWalletMinor":50,"remainingCreditMinor":45})
        }
        "topup_closed_unpaid" => json!({"orderId":"o","channel":"perpay"}),
        "wallet_low_runway" => json!({"runwaySeconds":5400,"contractId":"c"}),
        "renewal_upcoming_shortfall" => json!({"renewsAt":AT,"amountMinor":250,"contractId":"c"}),
        "contract_suspended"
        | "contract_resumed"
        | "contract_terminating_soon"
        | "contract_terminated" => {
            json!({"contractId":"c","reason":"insufficient_funds","terminatesAt":AT})
        }
        "service_status_summary" => json!({"pausedCount":1,"activeCount":3,"statusAsOf":AT}),
        "dispute_resolved" => json!({"contractId":"c","amountMinor":100}),
        "token_claim" | "share_daily_claim" => {
            json!({"stage":"manual","role":"provider","amountUnits":"86400","model":"example","day":20000})
        }
        "token_restricted"
        | "token_released"
        | "token_dismissed"
        | "token_refunded"
        | "token_matured"
        | "token_unlist_failed" => {
            json!({"role":"provider","orderId":"ord","shareId":"s","amountUnits":"86400"})
        }
        "token_offer_changed"
        | "token_listing_stopped"
        | "token_listing_resumed"
        | "token_source_expiring" => {
            json!({"share":"east","shareId":"s","expiresMs":ms,"items":[{"shares":["east"],"model":"a","supplier":"router_verified","fromPpm":500000,"toPpm":100000,"modelCount":1,"atMs":ms,"feeBps":1000}]})
        }
        "token_source_verified" | "token_source_declined" => {
            json!({"share":"east","shareId":"s","validUntilMs":ms})
        }
        "token_balance_low" | "token_balance_out" => {
            json!({"availableUnits":"86400","perDayUnits":"8640000","hoursLeft":1})
        }
        "token_key_limit_low" | "token_key_limit_used" => {
            json!({"label":"工作","limitUnits":"86400","spentUnits":"86400","limitPeriod":"day","resetsAtMs":ms})
        }
        "token_price_blocked" | "token_price_up" => {
            json!({"items":[{"label":"工作","model":"a","keyId":"k","price":1500000,"cap":1200000,"previous":1000000}]})
        }
        "secret_exposed" => {
            json!({"shareKey":true,"items":[{"kind":"TokenSwitch","masked":"key…1234","seller":"shop","share":true,"target":"east"}]})
        }
        "usage_high" => {
            json!({"role":"buyer","subscriptionId":"sub","source":"east","model":"a","input":true,"reported":4000,"counted":2000})
        }
        _ => panic!("add an outgoing example for {event}"),
    }
}

fn bilingual_pair(event: &str, value: &str) {
    let (zh, en) = value
        .split_once(" / ")
        .unwrap_or_else(|| panic!("{event}: {value}"));
    assert!(
        zh.chars().any(|c| ('一'..='鿿').contains(&c))
            && en.chars().any(|c| c.is_ascii_alphabetic()),
        "{event}: {value}"
    );
}

fn check(i: &Claimed) {
    static UTC_WITHOUT_SPACE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"UTC\p{Han}").unwrap());
    let event = i.event_kind.as_str();
    let (subject, html, mail) = render_email(i, ROOT);
    let (title, telegram) = render(i, ROOT);
    for body in [&html, &mail, &telegram] {
        assert!(!UTC_WITHOUT_SPACE.is_match(body), "{event}: {body}");
    }
    bilingual_pair(event, &title);
    assert!(
        html.contains(&escape_html(&title))
            && mail.contains(&title)
            && telegram.starts_with(&title),
        "{event}"
    );
    assert!(
        telegram.encode_utf16().count() <= crate::telegram::MAX_MESSAGE_CHARS,
        "{event}"
    );
    if event == "owner_alert" {
        assert_eq!(subject, title);
        assert_eq!(mail, telegram);
        for part in [
            "想更快收到",
            "For faster alerts",
            "/settings/?section=telegram",
        ] {
            assert!(mail.contains(part) && html.contains(part));
        }
        for line in mail.lines().skip(1).filter(|line| !line.is_empty()) {
            assert!(html.contains(&escape_html(line)));
        }
        return;
    }
    assert_eq!(subject, format!("TokenSwitch: {title}"));
    let n = market_copy::outgoing(i, ROOT);
    let (zh, en) = n
        .intro
        .split_once("\n\n")
        .unwrap_or_else(|| panic!("{event}: {}", n.intro));
    assert!(
        zh.chars().any(|c| ('一'..='鿿').contains(&c))
            && en
                .split_whitespace()
                .any(|s| s.chars().filter(char::is_ascii_alphabetic).count() >= 2),
        "{event}: {}",
        n.intro
    );
    assert!(
        html.contains(&escape_html(&n.intro).replace("\n\n", "<br><br>")),
        "{event}"
    );
    let primary_last = event.starts_with("token_balance_");
    assert_eq!(telegram, n.text(primary_last), "{event}");
    if primary_last {
        assert!(mail.contains(&n.text(false)), "{event}");
    } else {
        assert!(mail.contains(&telegram), "{event}");
    }
    for (label, value) in &n.rows {
        bilingual_pair(event, label);
        assert!(
            html.contains(&escape_html(label)) && html.contains(&escape_html(value)),
            "{event}: {label}"
        );
        assert!(telegram.contains(&format!("{label}: {value}")));
    }
    for (label, link) in n
        .url
        .as_ref()
        .map(|u| (n.cta, u))
        .into_iter()
        .chain(n.extra.as_ref().map(|(l, u)| (*l, u)))
    {
        bilingual_pair(event, label);
        assert!(
            html.contains(&escape_html(label))
                && html.contains(&format!("href=\"{}\"", escape_html(link))),
            "{event}"
        );
        assert!(
            telegram.contains(&format!("{label}\n{link}"))
                && mail.contains(&format!("{label}\n{link}")),
            "{event}"
        );
    }
    let footer = mail.rsplit_once("\n\n").unwrap().1;
    bilingual_pair(event, footer);
    assert!(
        html.contains(
            &escape_html(footer)
                .replace("TokenSwitch", "<span translate=\"no\">TokenSwitch</span>")
        ),
        "{event}"
    );
}

fn external_kinds() -> impl Iterator<Item = &'static str> {
    KINDS
        .iter()
        .map(|k| k.kind)
        .filter(|k| !IN_APP_ONLY.contains(k))
        .chain(["topup_closed_unpaid"])
}

#[test]
fn every_external_kind_has_bilingual_html_text_and_telegram() {
    for event in external_kinds() {
        let mut i = item(event, example(event));
        check(&i);
        i.payload = json!({});
        check(&i);
    }
}

#[test]
fn a_new_device_notice_leaves_the_site_only_when_marked_and_names_no_address() {
    let mut i = item("login_new_device", example("login_new_device"));
    assert_eq!(purpose(&i), Some("login_new_device"));
    let n = market_copy::outgoing(&i, ROOT);
    assert_eq!(n.title, "新设备登录 / New device signed in");
    assert!(n.intro.contains("请退出这台设备并修改登录密码"));
    assert!(
        n.intro
            .contains("sign out that device and change your password")
    );
    assert_eq!(
        n.rows,
        vec![
            ("设备 / Device", "Chrome · Windows".to_owned()),
            ("国家或地区 / Country or region", "US".to_owned()),
            ("时间 / Time", "2026-10-25 12:00 UTC".to_owned())
        ]
    );
    assert_eq!(
        n.url.as_deref(),
        Some("https://router.example/account/security/#devices")
    );
    i.payload.as_object_mut().unwrap().remove("country");
    i.payload["label"] = json!(null);
    let n = market_copy::outgoing(&i, ROOT);
    assert_eq!(n.rows.len(), 2);
    assert_eq!(n.rows[0].1, "未知设备 / Unknown device");
    for external in [json!(false), json!(null)] {
        i.payload["external"] = external;
        assert_eq!(purpose(&i), None);
    }
}

#[test]
fn password_copy_matches_the_bell_and_the_sessions_that_were_replaced() {
    for (source, first) in [
        ("web", Some(true)),
        ("web", Some(false)),
        ("web", None),
        ("local_cli", Some(true)),
        ("local_cli", Some(false)),
    ] {
        let mut i = item("login_password_changed", json!({"source":source}));
        if let Some(value) = first {
            i.payload["firstSet"] = json!(value);
        }
        check(&i);
        let n = market_copy::outgoing(&i, ROOT);
        let bell = localized_copy(&i.event_kind, &i.payload).unwrap();
        assert_eq!(n.title, format!("{} / {}", bell.title_zh, bell.title_en));
        assert_eq!(n.intro, format!("{}\n\n{}", bell.zh, bell.en));
        assert_eq!(
            n.rows,
            vec![("时间 / Time", "2026-10-25 12:00 UTC".to_owned())]
        );
        assert_eq!(n.cta, "账号安全 / Account security");
        assert_eq!(
            n.url.as_deref(),
            Some("https://router.example/account/security/")
        );
        let (subject, html, mail) = render_email(&i, ROOT);
        let (_, push) = render(&i, ROOT);
        for body in [&subject, &html, &mail, &push] {
            if first == Some(true) {
                assert!(body.contains("登录密码已设置 / Login password set"));
                assert!(!body.contains("已修改") && !body.contains("changed"));
            } else {
                assert!(body.contains("登录密码已修改 / Login password changed"));
            }
            assert!(!body.contains("Source"));
        }
        if source == "local_cli" {
            assert!(
                mail.contains("由站长在服务器上操作，所有登录已退出")
                    && mail.contains("All devices were signed out.")
            );
        } else {
            assert!(
                mail.contains("其他设备上的登录已退出")
                    && mail.contains("Other devices were signed out.")
            );
            assert_eq!(
                mail.contains("Email codes still work."),
                first == Some(true)
            );
        }
    }
}

#[test]
fn decisions_and_reasons_do_not_promise_an_unconditional_credit_or_recovery() {
    for (event, p, zh, en) in [
        (
            "dispute_resolved",
            json!({"amountMinor":0}),
            "这次不退款",
            "no refund is due",
        ),
        (
            "dispute_resolved",
            json!({"amountMinor":123}),
            "退给你 USD 1.23",
            "refund of USD 1.23",
        ),
        ("dispute_resolved", json!({}), "打开查看结果", "review it"),
        (
            "earnings_held",
            json!({"reason":"dispute"}),
            "买家提出了争议",
            "buyer opened a dispute",
        ),
        (
            "earnings_held",
            json!({"reason":"review"}),
            "正在核对",
            "checking these earnings",
        ),
        (
            "earnings_released",
            json!({"reason":"dispute"}),
            "可结算的剩余收益",
            "remaining eligible earnings",
        ),
        (
            "earnings_released",
            json!({}),
            "核对完了",
            "review is complete",
        ),
        (
            "contract_suspended",
            json!({"reason":"insufficient_funds"}),
            "补足余额后会自动恢复",
            "top up enough",
        ),
        (
            "contract_suspended",
            json!({"reason":"finance_hold"}),
            "核对完且余额充足",
            "after review if your balance is sufficient",
        ),
        (
            "contract_suspended",
            json!({"reason":"other"}),
            "查看暂停原因",
            "why the service was paused",
        ),
        (
            "wallet_transfer_return_resolved",
            json!({"approved":false}),
            "余额不变",
            "Balances are unchanged",
        ),
        (
            "wallet_transfer_return_resolved",
            json!({"approved":true}),
            "已全额退回",
            "full amount was returned",
        ),
    ] {
        let i = item(event, p);
        check(&i);
        let (_, html, mail) = render_email(&i, ROOT);
        for body in [html, mail, render(&i, ROOT).1] {
            assert!(body.contains(zh) && body.contains(en), "{event}");
            if event == "dispute_resolved" && i.payload["amountMinor"].is_null() {
                assert!(!body.contains("0.00") && !body.contains("不退款"));
            }
        }
        assert!(
            localized_copy(event, &i.payload).is_none(),
            "{event} acquired a new bell body"
        );
    }
}

#[test]
fn rental_links_and_names_come_only_from_the_recipients_contract() {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch("CREATE TABLE market_platform_contracts(id,product_kind,product_ref,buyer_user_id);
        CREATE TABLE share_market_subscriptions(id,share_id); CREATE TABLE shares(share_id,share_name);
        CREATE TABLE online_client_leases(id,alias,host_label);
        INSERT INTO market_platform_contracts VALUES('s1','share','rental','user'),('c1','client_host','lease1','user'),('other','client_host','lease1','stranger');
        INSERT INTO share_market_subscriptions VALUES('rental','abc'); INSERT INTO shares VALUES('abc','east');
        INSERT INTO online_client_leases VALUES('lease1',NULL,'上海 <主机> & 备份');").unwrap();
    for event in [
        "contract_suspended",
        "contract_resumed",
        "contract_terminating_soon",
        "contract_terminated",
        "dispute_resolved",
    ] {
        for (contract, path, name) in [
            (
                "s1",
                "/share-market/?scope=mine&subscriptionId=rental",
                Some("east"),
            ),
            (
                "c1",
                "/client-market/?view=catalog&scope=mine&recordId=lease%3Alease1",
                Some("上海 <主机> & 备份"),
            ),
            ("missing", "/account/wallet/", None),
            ("other", "/account/wallet/", None),
        ] {
            let mut i = item(
                event,
                json!({"contractId":contract,"rentalKind":"client_host","rentalId":"forged","serviceName":"forged"}),
            );
            email::enrich_service_tx(&c, &mut i).unwrap();
            check(&i);
            let (_, html, mail) = render_email(&i, ROOT);
            let push = render(&i, ROOT).1;
            let link = format!("{ROOT}{path}");
            assert!(html.contains(&escape_html(&link)) && !html.contains("<主机>"));
            for body in [&mail, &push] {
                assert!(body.contains(&link) && !body.contains("forged"));
                if let Some(name) = name {
                    assert!(body.contains(name) && !body.contains("服务编号"));
                    assert!(html.contains(&escape_html(name)));
                } else {
                    assert!(!body.contains("上海") && !body.contains("lease1"));
                }
            }
        }
    }
    for name in ["客户@example.test", "无效\n主机", "无效\u{202e}主机"] {
        c.execute(
            "UPDATE online_client_leases SET host_label=?1",
            params![name],
        )
        .unwrap();
        let mut i = item("contract_suspended", json!({"contractId":"c1"}));
        email::enrich_service_tx(&c, &mut i).unwrap();
        assert!(i.payload.get("serviceName").is_none());
        assert!(render(&i, ROOT).1.contains("服务编号 / Service ID: c1"));
    }
}

#[test]
fn address_fields_only_appear_on_the_transfer_or_rental_counterparty_line() {
    for event in external_kinds() {
        let mut i = item(event, example(event));
        i.payload["senderEmail"] = json!("from@example.test");
        i.payload["recipientEmail"] = json!("to@example.test");
        i.payload["buyerEmail"] = json!("buyer@example.test");
        i.payload["supplierEmail"] = json!("seller@example.test");
        i.payload["providerEmail"] = json!("provider@example.test");
        i.payload["clientLabel"] = json!("device@example.test");
        i.payload["clientReference"] = json!("other@example.test");
        i.payload["serviceName"] = json!("name@example.test");
        i.payload["share"] = json!("share@example.test");
        let (subject, html, mail) = render_email(&i, ROOT);
        let (_, telegram) = render(&i, ROOT);
        assert!(!subject.contains('@'), "{event}");
        let address = match event {
            "wallet_transfer_sent" | "wallet_transfer_pending" | "wallet_transfer_cancelled" => {
                Some(("收款人 / Recipient", "to@example.test"))
            }
            "wallet_transfer_received" => Some(("付款人 / Sender", "from@example.test")),
            "market_access_requested" => Some(("买家 / Buyer", "buyer@example.test")),
            "market_access_approved" | "market_access_rejected" => {
                Some(("卖家 / Seller", "seller@example.test"))
            }
            _ => None,
        };
        for body in [&html, &mail, &telegram] {
            assert_eq!(
                body.matches('@').count(),
                usize::from(address.is_some()),
                "{event}"
            );
        }
        if let Some((label, value)) = address {
            assert!(
                html.split("</tr>")
                    .any(|row| row.contains(label) && row.contains(value)),
                "{event}"
            );
            let fact = format!("{label}: {value}");
            for body in [&mail, &telegram] {
                assert!(body.lines().any(|line| line == fact), "{event}");
            }
        }
    }
}

#[test]
fn price_notices_keep_versioned_models_and_key_names_with_at_signs() {
    let model = "claude-example@20260101";
    for event in ["token_price_up", "token_offer_changed"] {
        let mut p = example(event);
        p["items"][0]["model"] = json!(model);
        if event == "token_price_up" {
            p["items"][0]["label"] = json!("工作@office");
        }
        let i = item(event, p);
        let (_, html, mail) = render_email(&i, ROOT);
        for body in [html, mail, render(&i, ROOT).1] {
            assert!(body.contains(model), "{event}");
            if event == "token_price_up" {
                assert!(body.contains("工作@office · claude-example@20260101"));
            } else {
                assert!(body.contains("2026-10-25 12:00 UTC 起生效"));
            }
        }
    }
}

#[test]
fn official_price_changes_keep_model_keys_and_separate_utc_only_in_outgoing_copy() {
    let model = "claude-example@20260101";
    let change = json!({"from":{"base":"$1"},"to":{"base":"$2"},"atMs":1792929600000_i64});
    for i in [
        item("token_price_up", json!({"official":{(model):change}})),
        item(
            "token_offer_changed",
            json!({"prices":[{"model":model,"shares":["east"],"official":change}]}),
        ),
    ] {
        let bell = localized_copy(&i.event_kind, &i.payload).unwrap();
        assert!(bell.zh.contains("10月25日 12:00（UTC）起生效"));
        let (_, html, mail) = render_email(&i, ROOT);
        for body in [html, mail, render(&i, ROOT).1] {
            assert!(body.contains(model));
            assert!(body.contains("2026-10-25 12:00 UTC 起生效"));
        }
    }
}

#[test]
fn key_names_allow_at_signs_but_not_email_addresses() {
    for (name, shown) in [
        ("工作@office", true),
        ("工作@office 版本 1.2", true),
        ("@shop.example", true),
        ("a@b.com", false),
        ("工作 a@b.com 备用", false),
    ] {
        let i = item("token_key_limit_low", json!({"label":name}));
        let (_, html, mail) = render_email(&i, ROOT);
        for body in [html, mail, render(&i, ROOT).1] {
            assert_eq!(body.contains("密钥名称 / API key"), shown, "{name}");
            assert_eq!(body.contains(name), shown, "{name}");
            assert!(!body.contains("a@b.com"));
        }
    }
}

#[test]
fn rental_rejection_keeps_the_sellers_contact_details_on_one_line() {
    for newline in ["\n", "\r\n", "\r"] {
        let i = item(
            "market_access_rejected",
            json!({"reason":format!("请联系 @shop{newline}或发邮件到 a@b.com")}),
        );
        let (subject, html, mail) = render_email(&i, ROOT);
        let reason = "请联系 @shop 或发邮件到 a@b.com";
        assert!(!subject.contains('@'));
        assert!(html.contains(reason));
        let fact = format!("拒绝理由 / Reason: {reason}");
        for body in [mail, render(&i, ROOT).1] {
            assert!(body.lines().any(|line| line == fact));
        }
    }
}

#[test]
fn grouped_notices_leave_room_for_both_languages_and_the_action() {
    for event in [
        "share_access_granted",
        "share_account_low",
        "market_maintenance",
        "token_offer_changed",
    ] {
        let mut i = item(event, example(event));
        let share = json!({"id":"s","name":"a".repeat(60),"share":"a".repeat(60),"kind":"seat","expiresAtMs":1792929600000_i64});
        match event {
            "market_maintenance" => i.payload["items"] = json!(vec![share; 100]),
            "token_offer_changed" => {
                i.payload["items"][0]["shares"] = json!(vec!["a".repeat(60); 100])
            }
            _ => i.payload["shares"] = json!(vec![share; 100]),
        }
        check(&i);
        let n = market_copy::outgoing(&i, ROOT);
        assert!(n.url.is_some() && render(&i, ROOT).1.ends_with(n.url.as_ref().unwrap()));
    }
}

#[test]
fn top_ups_go_to_the_order_and_shortfalls_do_not_invent_missing_facts() {
    for (event, p, path) in [
        (
            "topup_credited",
            json!({"orderId":"ord/a"}),
            "/wallet-checkout/?topup=ord%2Fa",
        ),
        (
            "wallet_low_runway",
            json!({}),
            "/account/wallet/#wallet-actions",
        ),
        (
            "renewal_upcoming_shortfall",
            json!({}),
            "/account/wallet/#wallet-actions",
        ),
        (
            "contract_terminated",
            json!({"reason":"trial_completed"}),
            "/share-market/",
        ),
        (
            "commission_policy_changed",
            json!({"rateBps":875}),
            "/account/provider-settings/?tab=income",
        ),
    ] {
        let i = item(event, p);
        check(&i);
        let n = market_copy::outgoing(&i, ROOT);
        assert_eq!(n.url.unwrap(), format!("{ROOT}{path}"));
        assert!(!n.intro.contains("UTC") && !n.intro.contains("USD") && !n.intro.contains("小时"));
    }
}
