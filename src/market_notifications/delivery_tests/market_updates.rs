use super::*;

#[derive(Deserialize)]
struct PreferenceGroup {
    bell: bool,
    #[serde(default, rename = "keepBell")]
    keep_bell: Vec<String>,
    kinds: Vec<String>,
}

fn preference_groups() -> Vec<PreferenceGroup> {
    serde_json::from_str(include_str!(
        "../../../frontend/lib/notification-groups.json"
    ))
    .unwrap()
}

#[test]
fn groups_cover_each_switch_once_and_identify_every_opt_out_that_skips_the_bell() {
    let groups = preference_groups();
    assert_eq!(groups.len(), 9);
    let mut switches: Vec<_> = KINDS
        .iter()
        .filter(|entry| !entry.mandatory && !IN_APP_ONLY.contains(&entry.kind))
        .map(|entry| entry.kind)
        .collect();
    let mut grouped: Vec<_> = groups
        .iter()
        .flat_map(|g| &g.kinds)
        .map(String::as_str)
        .collect();
    switches.sort_unstable();
    grouped.sort_unstable();
    assert_eq!(grouped, switches);

    let mut skips_bell: Vec<_> = groups
        .iter()
        .filter(|g| !g.bell)
        .flat_map(|g| g.kinds.iter().filter(|k| !g.keep_bell.contains(k)))
        .map(String::as_str)
        .collect();
    skips_bell.sort_unstable();
    assert_eq!(
        skips_bell,
        [
            "client_lease_back",
            "client_lease_down",
            "client_lease_exit_free",
            "market_maintenance",
            "market_sold",
            "seller_income_week",
            "share_daily_back",
            "share_daily_down",
            "share_daily_ending",
            "share_daily_listing_idle",
            "share_daily_order_failed",
            "share_daily_order_waiting",
            "share_daily_refunded",
        ]
    );
}

#[test]
fn opted_out_bell_kinds_are_still_queued_but_external_delivery_is_disabled() {
    let conn = crate::test_support::database().unwrap();
    let mut expected = Vec::new();
    for event in preference_groups()
        .into_iter()
        .flat_map(|g| if g.bell { g.kinds } else { g.keep_bell })
    {
        conn.execute(
            "INSERT INTO market_notification_preferences VALUES('user',?1,0,?2)",
            params![event, AT],
        )
        .unwrap();
        enqueue_user_notification_tx(
            &conn,
            "buyer",
            "user",
            &event,
            "object",
            "id",
            &event,
            json!({}),
            AT,
        )
        .unwrap();
        assert!(
            recipient_tx(&conn, &item(&event, json!({})))
                .unwrap()
                .opted_out
        );
        expected.push(event);
    }
    assert_eq!(expected.len(), 44);
    assert!(expected.iter().any(|kind| kind == "chat_reply"));
    assert!(expected.iter().any(|kind| kind == "share_free_ended"));
    assert!(expected.iter().any(|kind| kind == "share_free_listed"));
    assert!(expected.iter().any(|kind| kind == "share_access_granted"));
    assert!(expected.iter().any(|kind| kind == "share_access_ended"));
    assert!(expected.iter().any(|kind| kind == "client_console_down"));
    assert!(expected.iter().any(|kind| kind == "share_account_failed"));
    assert!(expected.iter().any(|kind| kind == "share_account_low"));
    assert!(expected.iter().any(|kind| kind == "share_account_used_up"));
    let mut actual: Vec<_> = feed_tx(&conn, "user", None)
        .unwrap()
        .items
        .into_iter()
        .map(|row| row.event_kind)
        .collect();
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn every_kind_has_a_delivery_purpose_or_is_explicitly_in_app_only() {
    assert_eq!(
        IN_APP_ONLY,
        [
            "client_console_back",
            "share_account_ok",
            "share_daily_started",
            "share_daily_sold",
            "topup_closed_unpaid",
            "earnings_converted"
        ]
    );
    for entry in KINDS {
        let role = match entry.kind {
            "voucher_order_updated" => "seller",
            "share_daily_self_use"
            | "share_listing_expiring"
            | "share_daily_order_failed"
            | "share_daily_order_waiting"
            | "share_daily_private_use"
            | "token_restricted"
            | "token_released"
            | "token_unlist_failed" => "provider",
            _ => "buyer",
        };
        let notice = item(
            entry.kind,
            json!({"role":role,"items":[],"action":"paid","stage":"settled","actorRole":"system","external":true}),
        );
        assert_eq!(
            purpose(&notice).is_none(),
            IN_APP_ONLY.contains(&entry.kind),
            "{}",
            entry.kind
        );
    }
}

#[test]
fn external_audiences_follow_the_event_and_actor() {
    for (event, reason, buyer, seller) in [
        ("share_pool_reached", "", true, true),
        ("share_pool_failed", "not_delivered", true, true),
        ("share_pool_bound", "", true, false),
        ("share_daily_failed", "client_refused", true, false),
        ("share_daily_failed", "exit", false, false),
        ("share_daily_failed", "plan_changed", false, false),
        ("share_daily_ended", "balance", true, true),
        ("share_daily_ended", "exit", false, true),
        ("share_daily_declined", "", true, false),
        ("share_daily_exit_available", "", true, false),
        ("share_daily_self_use", "", false, true),
        ("share_listing_expiring", "", false, true),
        ("share_daily_private_use", "", false, true),
        ("token_dismissed", "", true, true),
        ("token_refunded", "", true, true),
        ("token_matured", "", true, true),
        ("token_restricted", "", false, true),
        ("token_released", "", false, true),
        ("token_unlist_failed", "", false, true),
    ] {
        for (role, expected) in [("buyer", buyer), ("provider", seller)] {
            let notice = item(event, json!({"role":role,"reason":reason}));
            assert_eq!(
                purpose(&notice).is_some(),
                expected,
                "{event} {reason} {role}"
            );
        }
    }
    for (stage, actor, buyer, seller) in [
        ("accepted", "buyer", false, true),
        ("accepted", "system", true, true),
        ("respond:2", "provider", true, false),
        ("waive:3", "provider", true, false),
        ("withdraw:4", "buyer", false, true),
        ("resolve:5", "owner", true, true),
        ("settled", "buyer", true, true),
        ("timeout:6", "provider", true, true),
    ] {
        for (role, expected) in [("buyer", buyer), ("provider", seller)] {
            let notice = item(
                "share_termination_updated",
                json!({"role":role,"actorRole":actor,"stage":stage}),
            );
            assert_eq!(purpose(&notice).is_some(), expected, "{stage} {role}");
        }
    }
}

#[test]
fn optional_updates_stay_in_the_bell_and_mandatory_updates_ignore_opt_out() {
    let conn = crate::test_support::database().unwrap();
    for (event, mandatory) in [
        ("share_pool_reached", false),
        ("share_daily_failed", false),
        ("share_daily_private_use", true),
        ("token_refunded", true),
        ("share_termination_updated", true),
    ] {
        conn.execute(
            "INSERT INTO market_notification_preferences VALUES('user',?1,0,?2)",
            params![event, AT],
        )
        .unwrap();
        let role = if event == "share_daily_private_use" {
            "provider"
        } else {
            "buyer"
        };
        let notice = item(event, json!({"role":role,"stage":"settled"}));
        enqueue_user_notification_tx(
            &conn,
            role,
            "user",
            event,
            "object",
            "id",
            event,
            notice.payload.clone(),
            AT,
        )
        .unwrap();
        assert!(purpose(&notice).is_some());
        assert_eq!(recipient_tx(&conn, &notice).unwrap().opted_out, !mandatory);
        let view = preferences_tx(&conn, "user").unwrap();
        let pref = view.iter().find(|p| p.event_kind == event).unwrap();
        assert_eq!(
            (pref.mandatory, pref.enabled, pref.in_app_only),
            (mandatory, mandatory, false)
        );
    }
    assert_eq!(feed_tx(&conn, "user", None).unwrap().unread, 5);
    let prefs = serde_json::to_value(preferences_tx(&conn, "user").unwrap()).unwrap();
    let only: Vec<_> = prefs
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["inAppOnly"] == true)
        .map(|p| p["eventKind"].as_str().unwrap())
        .collect();
    assert_eq!(
        only,
        [
            "share_daily_started",
            "share_daily_sold",
            "client_console_back",
            "share_account_ok"
        ]
    );
}

#[test]
fn stale_instructions_are_superseded_but_results_still_send() {
    let c = db();
    let now = DateTime::parse_from_rfc3339(AT).unwrap().timestamp_millis();
    c.execute("INSERT INTO share_daily_pools(id,provider_user_id,provider_email,plan,total_daily_usd,min_daily_usd,
        rate_milli,trial_enabled,target_daily_usd,status,closes_ms,reached_ms,bind_by_ms,created_ms)
        VALUES('p','seller','s@example.org','chatgpt_pro_20x',100,30,50,0,60,'reached',1,1,?1,1)", params![now+1]).unwrap();
    c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
        app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
        VALUES('o','share','client','seller','s@example.org','codex','codex_oauth',100,30,50,'active',1,1);
        INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
        provider_user_id,entitlement_id,status,exit_notice_ms,created_ms,updated_ms)
        VALUES('s','paid','o','share','client','user','u@example.org','seller','e','active',1,1,1);").unwrap();
    let check = |notice: &Claimed, time: &str, current: bool| {
        assert!(purpose(notice).is_some());
        assert_eq!(
            delivery::skip_obsolete_tx(&c, notice, time, true).unwrap(),
            (!current).then_some("superseded"),
            "{} {}",
            notice.event_kind,
            notice.payload
        );
    };
    let reached = item("share_pool_reached", json!({"poolId":"p","role":"buyer"}));
    let reminder = item(
        "share_pool_reached",
        json!({"poolId":"p","role":"provider","reminder":true}),
    );
    for notice in [&reached, &reminder] {
        check(notice, AT, true);
        check(notice, "2026-10-25T12:00:00.001Z", false);
    }
    c.execute(
        "UPDATE share_daily_pools SET status='bound',offer_id='o',ended_ms=2",
        [],
    )
    .unwrap();
    for notice in [&reached, &reminder] {
        check(notice, AT, false);
    }
    let exit = item(
        "share_daily_exit_available",
        json!({"subscriptionId":"s","role":"buyer"}),
    );
    let trial = item(
        "share_daily_ended",
        json!({"role":"buyer","trial":true,"shareId":"share","reason":"trial_over"}),
    );
    check(&trial, AT, false);
    let mut other = trial.clone();
    other.recipient_user_id = "another-buyer".into();
    check(&other, AT, true);
    other = trial.clone();
    other.payload["shareId"] = json!("another-share");
    check(&other, AT, true);
    let decline = |on: bool| {
        item(
            "share_daily_declined",
            json!({"subscriptionId":"s","role":"buyer","declined":on}),
        )
    };
    check(&exit, AT, true);
    check(&decline(true), AT, false);
    check(&decline(false), AT, true);
    c.execute(
        "UPDATE share_daily_subscriptions SET seller_declined=1,exit_notice_ms=NULL",
        [],
    )
    .unwrap();
    check(&exit, AT, false);
    check(&decline(true), AT, true);
    check(&decline(false), AT, false);
    c.execute_batch(
        "UPDATE share_daily_subscriptions SET seller_declined=0;
                     UPDATE share_daily_offers SET status='closed';",
    )
    .unwrap();
    check(&decline(true), AT, true);
    check(&decline(false), AT, false);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended',exit_notice_ms=1",
        [],
    )
    .unwrap();
    check(&trial, AT, true);
    check(&exit, AT, false);
    check(&decline(true), AT, false);
    let own = item(
        "share_daily_self_use",
        json!({"day":now/86_400_000,"role":"provider"}),
    );
    check(&own, AT, true);
    check(&own, "2026-10-26T00:00:00Z", false);
    for kind in [
        "share_pool_bound",
        "share_pool_failed",
        "share_daily_failed",
        "share_daily_ended",
        "token_refunded",
        "token_dismissed",
    ] {
        check(&item(kind, json!({"role":"buyer"})), AT, true);
    }
}

fn update(event: &str, role: &str, reason: &str) -> Claimed {
    let at = DateTime::parse_from_rfc3339("2026-12-30T08:00:00Z")
        .unwrap()
        .timestamp_millis();
    item(
        event,
        json!({"role":role,"reason":reason,"bindByMs":at,"startsMs":at,"atMs":at,"deadlineMs":at,
        "subscriptionId":"sub","terminationId":"term 1","orderId":"order","model":"model-1","amountUnits":"155520000",
        "shareName":"other@example.org","senderEmail":"other@example.org","recipientEmail":"other@example.org"}),
    )
}

#[test]
fn email_and_telegram_use_the_same_bilingual_snapshot_and_action() {
    let root = "https://router.example";
    for role in ["buyer", "provider"] {
        let seller = role == "provider";
        for event in [
            "share_pool_reached",
            "share_pool_bound",
            "share_pool_failed",
            "share_daily_failed",
            "share_daily_ended",
            "share_daily_declined",
            "share_daily_exit_available",
            "share_daily_self_use",
            "share_daily_private_use",
            "share_termination_updated",
            "token_restricted",
            "token_released",
            "token_dismissed",
            "token_refunded",
            "token_matured",
            "token_unlist_failed",
        ] {
            let mut n = update(event, role, "");
            n.payload["stage"] = json!("settled");
            if purpose(&n).is_none() {
                continue;
            }
            let link = match event {
                "share_termination_updated" => "/share-market/?terminationId=term+1",
                e if e.starts_with("share_pool") => "/share-market/?view=pools",
                e if e.starts_with("token_") && seller => "/token-market/?view=selling&order=order",
                e if e.starts_with("token_") => "/token-market/?view=usage&order=order",
                _ if seller => "/share-market/?view=selling",
                _ => "/share-market/?view=mine&daily=sub",
            };
            let copy = localized_copy(event, &n.payload).unwrap();
            let (subject, html, text) = render_email(&n, root);
            let (title, telegram) = render(&n, root);
            assert!(
                subject.contains(&title)
                    && title.contains(&copy.title_zh)
                    && title.contains(&copy.title_en),
                "{event}"
            );
            assert!(html.contains(&link.replace('&', "&amp;")), "{event}");
            for output in [&text, &telegram] {
                let zh = copy
                    .zh
                    .replace("12 月 30 日 08:00（UTC）", "2026-12-30 08:00 UTC ");
                let en = copy
                    .en
                    .replace("Dec 30 at 08:00 UTC", "2026-12-30 08:00 UTC");
                assert!(output.contains(&zh) && output.contains(&en), "{event}");
                assert!(
                    output.contains(&format!("{root}{link}"))
                        && output.contains(updates::action(event, &n.payload).unwrap()),
                    "{event}"
                );
                assert!(!output.contains("other@example.org") && !output.contains("Provider"));
            }
            assert!(!html.contains("other@example.org"));
        }
    }
}

#[test]
fn trial_copy_and_catalog_links_agree_across_channels() {
    let root = "https://router.example";
    for (reason, selling, zh, en) in [
        ("trial_over", true, "试用时间已到", "trial time is up"),
        ("trial_spent", true, "$1 试用额度已用完", "all $1"),
        ("trial_over", false, "试用时间已到", "trial time is up"),
        (
            "share_deleted",
            false,
            "Share 已下架。试用提前结束",
            "off the market. Your trial ended early",
        ),
        ("owner_changed", false, "更换卖家", "changed sellers"),
        ("client_retired", false, "原设备", "original device"),
        (
            "trial_failed",
            true,
            "这次不算，可以再试",
            "You can try again",
        ),
        (
            "trial_failed",
            false,
            "卖家的设备没有完成开通",
            "did not set it up",
        ),
    ] {
        let mut p = json!({"role":"buyer","share":"星光","trial":true,"reason":reason,
            "trialUsdMicros":1000000,"subscriptionId":"sdt_1","href":"https://evil.example"});
        let (path, action) = if selling {
            p["offerId"] = json!("one/two&buy=x");
            p["minDailyUsd"] = json!(15);
            p["canRetry"] = json!(reason == "trial_failed");
            p["startingPriceCents"] = json!(1800);
            (
                "/share-market/?offer=one%2Ftwo%26buy%3Dx&dailyUsd=15",
                "查看并购买 / View and buy",
            )
        } else {
            ("/share-market/", "看看其他 Share / Browse Shares")
        };
        let mut n = item("share_daily_ended", p);
        assert_eq!(
            purpose(&n),
            (reason != "trial_failed").then_some("share_daily_ended")
        );
        assert_eq!(
            email::destination(&n, root).unwrap(),
            format!("{root}{path}")
        );
        let copy = localized_copy(&n.event_kind, &n.payload).unwrap();
        let title = if reason == "trial_failed" {
            "试用没有开通 / Your trial did not start"
        } else {
            "试用已结束 / Your trial has ended"
        };
        assert_eq!(format!("{} / {}", copy.title_zh, copy.title_en), title);
        assert!(copy.zh.contains(zh) && copy.en.contains(en));
        assert!(copy.zh.contains("没有扣款。") && copy.en.contains("You were not charged."));
        let started = reason != "trial_failed";
        assert_eq!(copy.zh.contains("新请求会被拒绝"), started);
        assert_eq!(copy.en.contains("New requests will be rejected"), started);
        assert_eq!(copy.zh.contains("可以再试"), !started && selling);
        assert_eq!(copy.zh.contains("每天 $15 额度，30 天 $18.00"), selling);
        assert_eq!(copy.en.contains("$18.00 for 30 days"), selling);
        let (subject, html, text) = render_email(&n, root);
        let (heading, telegram) = render(&n, root);
        assert_eq!(heading, title);
        assert_eq!(subject, format!("TokenSwitch: {title}"));
        assert!(html.contains(&escape_html(&format!("{root}{path}"))));
        for output in [&html, &text, &telegram] {
            assert!(output.contains(&copy.zh) && output.contains(&copy.en));
            assert!(output.contains(action) && output.contains("星光"));
            assert_eq!(output.contains("$18.00"), selling);
            for bad in ["{", "null", "evil.example", "USD 18.00"] {
                assert!(!output.contains(bad), "{reason}: {bad}");
            }
            assert!(!output.replace("。 / ", "").contains("。 "), "{reason}");
        }
        for output in [&text, &telegram] {
            assert!(output.contains(&format!("{root}{path}")));
        }
        n.payload["role"] = json!("provider");
        assert_eq!(purpose(&n), None);
    }
}

#[test]
fn paid_end_reasons_address_each_recipient_even_on_old_notices() {
    for (reason, buyer, seller) in [
        (
            "exit",
            ("你已提前退出。", "You left early."),
            ("买家已提前退出。", "The buyer left early."),
        ),
        (
            "cancelled",
            ("你关闭了续订。", "You turned off renewal."),
            ("买家取消了续订。", "The buyer turned off renewal."),
        ),
        (
            "balance",
            ("余额不够，没有续订。", "Your balance was too low to renew."),
            ("余额不够续订。", "There was not enough balance to renew."),
        ),
        (
            "price_not_confirmed",
            (
                "你没有确认新价格，没有续订。",
                "You did not confirm the new price, so it was not renewed.",
            ),
            (
                "买家没有确认新价格。",
                "The buyer did not confirm the new price.",
            ),
        ),
        (
            "content_not_confirmed",
            (
                "你没有确认服务变更，没有续订。",
                "You did not accept the service changes, so it was not renewed.",
            ),
            (
                "买家没有确认服务变更。",
                "The buyer did not accept the service changes.",
            ),
        ),
    ] {
        for (role, (zh, en)) in [("buyer", buyer), ("provider", seller)] {
            let p = json!({"role":role,"reason":reason});
            let copy = localized_copy("share_daily_ended", &p).unwrap();
            assert_eq!(copy.zh, format!("{zh}这份订阅不会再扣续订费。"));
            assert_eq!(
                copy.en,
                format!("{en} There will be no further renewal charges.")
            );
            if role == "buyer" {
                assert!(!copy.zh.contains("买家") && !copy.en.contains("The buyer"));
            }
        }
    }
}

#[test]
fn only_seller_exit_notices_explain_the_recorded_cause_in_all_three_channels() {
    let event = "share_daily_ended";
    let root = "https://router.example";
    for (facts, zh, en) in [
        (json!({}), "买家已提前退出。", "The buyer left early."),
        (
            json!({"cause":"unknown"}),
            "买家已提前退出。",
            "The buyer left early.",
        ),
        (
            json!({"cause":"outage","window":"week","downMs":180_000_000}),
            "你的 Share 7 天内共中断 50 小时",
            "down for a total of 50 h in 7 days",
        ),
        (
            json!({"cause":"outage","window":"continuous","downMs":172_800_000,"platformMs":3_600_000}),
            "你的 Share 连续中断 48 小时，其中平台停机 1 小时",
            "including 1 h of platform downtime",
        ),
        (
            json!({"cause":"outage","window":"continuous","downMs":176_400_000,"platform":true}),
            "平台停机 49 小时",
            "the platform was down for 49 h",
        ),
        (
            json!({"cause":"private_use"}),
            "租期内你自己也在用",
            "you also used the Share",
        ),
        (json!({"cause":"downgraded"}), "套餐变了", "plan changed"),
        (json!({"cause":"plan"}), "套餐变了", "plan changed"),
        (
            json!({"cause":"provider"}),
            "供应商变了",
            "provider changed",
        ),
        (
            json!({"cause":"model"}),
            "固定模型变了",
            "fixed model changed",
        ),
        (
            json!({"cause":"removed"}),
            "用过的模型不能选了",
            "previously used model",
        ),
        (json!({"cause":"answered"}), "上游报告", "upstream reported"),
    ] {
        let mut n = item(event, facts);
        n.payload["role"] = json!("provider");
        n.payload["reason"] = json!("exit");
        n.payload["refundUnits"] = json!("40953600");
        n.payload["subscriptionId"] = json!("sub");
        let bell = localized_copy(event, &n.payload).unwrap();
        assert!(bell.zh.contains(zh) && bell.en.contains(en));
        assert!(bell.zh.ends_with("剩余时间的费用 $4.74 已退给买家。"));
        if n.payload["platform"] == true {
            assert!(!bell.zh.contains("你的 Share") && !bell.en.contains("your Share"));
        }
        let (_, html, text) = render_email(&n, root);
        for body in [html, text, render(&n, root).1] {
            assert!(body.contains(&bell.zh) && body.contains(&bell.en));
        }
        n.payload["role"] = json!("buyer");
        let copy = localized_copy(event, &n.payload).unwrap();
        assert_eq!(
            copy.zh,
            "你已提前退出。服务已停止，剩余时间的费用 $4.74 已退回钱包，不会再扣续订费。"
        );
        assert_eq!(
            copy.en,
            "You left early. The service has stopped. $4.74 for the remaining time is back in your wallet. There will be no further renewal charges."
        );
    }
}

#[test]
fn client_gone_explains_the_refund_or_listing_removal_in_both_languages() {
    let event = "share_daily_ended";
    for (role, zh, en) in [
        (
            "buyer",
            "订阅已结束，剩余的钱已退回",
            "remaining balance was refunded",
        ),
        ("provider", "挂售已下架", "listing was removed"),
    ] {
        let n = item(
            event,
            json!({"role":role,"reason":"client_gone","shareId":"s","subscriptionId":"sub","refundUnits":"93312000"}),
        );
        assert_eq!(purpose(&n), Some(event));
        let bell = localized_copy(event, &n.payload).unwrap();
        assert!(bell.zh.contains("连续 7 天") && bell.zh.contains(zh));
        assert!(bell.en.contains("7 consecutive days") && bell.en.contains(en));
        let (_, html, text) = render_email(&n, "https://router.example");
        for output in [html, text] {
            assert!(output.contains(zh) && output.contains(en));
        }
    }
}

#[test]
fn paid_end_refunds_use_the_same_copy_in_the_bell_email_and_telegram() {
    let root = "https://router.example";
    let event = "share_daily_ended";
    for (role, zh, en) in [
        (
            "buyer",
            "Share 已下架。服务已停止，剩余时间的费用 $10.80 已退回钱包，不会再扣续订费。",
            "The Share was taken off the market. The service has stopped. $10.80 for the remaining time is back in your wallet. There will be no further renewal charges.",
        ),
        (
            "provider",
            "Share 已下架。剩余时间的费用 $10.80 已退给买家。",
            "The Share was taken off the market. $10.80 for the remaining time was refunded to the buyer.",
        ),
    ] {
        let mut n = item(
            event,
            json!({"role":role,"reason":"share_deleted","refundUnits":"93312000","subscriptionId":"sub"}),
        );
        assert_eq!(purpose(&n), Some(event));
        let bell = localized_copy(event, &n.payload).unwrap();
        assert_eq!(bell.zh, zh);
        assert_eq!(bell.en, en);
        let (_, html, text) = render_email(&n, root);
        for output in [html, text, render(&n, root).1] {
            assert!(output.contains(zh) && output.contains(en));
            assert!(!output.contains("USD 10.80"));
        }
        n.payload["reason"] = json!("exit");
        assert_eq!(purpose(&n), (role == "provider").then_some(event));
        for bad in [json!("0"), json!("-1"), json!("invalid"), json!(123)] {
            n.payload["refundUnits"] = bad;
            let copy = localized_copy(event, &n.payload).unwrap();
            assert!(!copy.zh.contains('$') && !copy.en.contains('$'));
            assert!(copy.zh.ends_with("这份订阅不会再扣续订费。"));
            assert!(
                copy.en
                    .ends_with("There will be no further renewal charges.")
            );
        }
    }
}

#[test]
fn subscription_updates_include_only_a_safe_share_name_and_keep_paid_copy() {
    let root = "https://router.example";
    for event in [
        "share_daily_failed",
        "share_daily_ended",
        "share_daily_declined",
        "share_daily_exit_available",
        "share_daily_self_use",
        "share_daily_private_use",
    ] {
        let seller = matches!(event, "share_daily_self_use" | "share_daily_private_use");
        let mut n = update(
            event,
            if seller { "provider" } else { "buyer" },
            "seller_declined",
        );
        if event == "share_daily_ended" {
            let copy = localized_copy(event, &n.payload).unwrap();
            assert_eq!(copy.title_zh, "每日额度订阅已结束");
            assert_eq!(copy.title_en, "Daily quota subscription ended");
            assert_eq!(copy.zh, "卖家不再续订。这份订阅不会再扣续订费。");
            assert_eq!(
                copy.en,
                "The seller declined renewal. There will be no further renewal charges."
            );
        }
        for name in [
            Value::Null,
            json!(" "),
            json!("PRIVATE@example.org"),
            json!("PRIVATE\nvalue"),
        ] {
            n.payload["share"] = name;
            let (_, html, text) = render_email(&n, root);
            for output in [html, text, render(&n, root).1] {
                assert!(!output.contains("名称 / Share") && !output.contains("PRIVATE"));
            }
        }
        n.payload["share"] = json!("  星光<&>  ");
        let (_, html, text) = render_email(&n, root);
        assert!(html.contains("名称 / Share") && html.contains("星光&lt;&amp;&gt;"));
        assert!(!html.contains("星光<"));
        for output in [text, render(&n, root).1] {
            assert_eq!(
                output.matches("名称 / Share: 星光<&>").count(),
                1,
                "{event}"
            );
        }
    }
}

#[test]
fn group_copy_uses_deadlines_recipient_and_failure_reason() {
    let mut n = update("share_pool_reached", "provider", "");
    n.payload["reminder"] = json!(true);
    let (title, body) = render(&n, "https://router.example");
    for phrase in ["还剩不到 6 小时", "Less than 6 hours"] {
        assert!(title.contains(phrase));
    }
    assert_eq!(body.matches("2026-12-30 08:00 UTC").count(), 2);
    for phrase in ["2026-12-30 08:00 UTC 前上线", "7 天", "7 days"] {
        assert!(body.contains(phrase));
    }
    let text =
        |event, role, reason| render(&update(event, role, reason), "https://router.example").1;
    let buyer = text("share_pool_reached", "buyer", "");
    assert!(
        buyer.contains("全额退回") && buyer.contains("without charge") && !buyer.contains("7 天")
    );
    let bound = text("share_pool_bound", "buyer", "");
    assert!(
        bound.contains("2026-12-30 08:00 UTC 开始使用")
            && bound.contains("到时才扣款")
            && bound.contains("only be charged then")
    );
    for (reason, zh, en) in [
        ("target_missed", "没凑满", "Too few"),
        ("cancelled", "取消", "cancelled"),
        ("gave_up", "取消", "cancelled"),
        ("not_delivered", "没按时", "missed the deadline"),
    ] {
        let body = text("share_pool_failed", "buyer", reason);
        for phrase in [zh, en, "冻结的 $18.00 已退回", "not charged"] {
            assert!(body.contains(phrase));
        }
        assert!(!body.contains("7 天"));
        let seller = text("share_pool_failed", "provider", reason);
        assert_eq!(
            seller.contains("7 天") && seller.contains("7 days"),
            reason == "not_delivered"
        );
    }
}

#[test]
fn daily_purchases_describe_the_period_and_what_the_buyer_paid() {
    let purchase = [
        ("卖出一份 Share 额度", "Share quota sold"),
        ("Share 额度已开通", "Share quota is ready"),
    ];
    let renewal = [
        ("买家续订了", "Buyer renewed"),
        ("Share 已续订", "Share renewed"),
    ];
    let increase = [
        ("买家加量了", "Buyer increased their quota"),
        ("加量已生效", "Quota increase is active"),
    ];
    for (payload, titles, seller_zh, seller_en, buyer_zh, buyer_en) in [
        (
            json!({"dailyUsd":20,"days":7,"amountUnits":"26611200"}),
            purchase,
            "每天 $20，共 7 天。买家付了 $3.08。",
            "$20 a day for 7 days. The buyer paid $3.08.",
            "每天 $20，共 7 天，已扣 $3.08。",
            "$20 a day for 7 days. You were charged $3.08.",
        ),
        (
            json!({"expanded":true,"dailyUsd":35,"days":28,"amountUnits":"26611200"}),
            increase,
            "加到每天 $35，本期还有 28 天。买家为加量付了 $3.08。",
            "Increased to $35 a day with 28 days left this period. The buyer paid $3.08 for the increase.",
            "加到每天 $35，本期还有 28 天，已扣 $3.08。",
            "Increased to $35 a day with 28 days left this period. You were charged $3.08.",
        ),
        (
            json!({"renewed":true,"dailyUsd":40,"days":7,"amountUnits":"53222400"}),
            renewal,
            "每天 $40，续 7 天。买家付了 $6.16。",
            "$40 a day for 7 more days. The buyer paid $6.16.",
            "每天 $40，续 7 天，已扣 $6.16。",
            "$40 a day for 7 more days. You were charged $6.16.",
        ),
        (
            json!({"whole":true,"dailyUsd":10,"days":30,"amountUnits":"311040000"}),
            purchase,
            "整租，共 30 天。买家付了 $36.00。",
            "Whole Share for 30 days. The buyer paid $36.00.",
            "整租，共 30 天，已扣 $36.00。",
            "Whole Share for 30 days. You were charged $36.00.",
        ),
        (
            json!({"whole":true,"renewed":true,"dailyUsd":null,"days":30,"amountUnits":"311040000"}),
            renewal,
            "整租，续 30 天。买家付了 $36.00。",
            "Whole Share for 30 more days. The buyer paid $36.00.",
            "整租，续 30 天，已扣 $36.00。",
            "Whole Share for 30 more days. You were charged $36.00.",
        ),
        (
            json!({"dailyUsd":20,"amountUnits":"26611200"}),
            purchase,
            "每天 $20。买家付了 $3.08。",
            "$20 a day. The buyer paid $3.08.",
            "每天 $20，已扣 $3.08。",
            "$20 a day. You were charged $3.08.",
        ),
    ] {
        for (kind, (title_zh, title_en), zh, en) in [
            ("share_daily_sold", titles[0], seller_zh, seller_en),
            ("share_daily_started", titles[1], buyer_zh, buyer_en),
        ] {
            let c = localized_copy(kind, &payload).unwrap();
            assert_eq!(c.title_zh, title_zh);
            assert_eq!(c.title_en, title_en);
            assert_eq!(c.zh, zh);
            assert_eq!(c.en, en);
        }
    }
}

#[test]
fn seller_results_link_to_the_subscription_without_disclosing_the_buyer() {
    let root = "https://router.example";
    let link = "/share-market/?view=selling&focus=sh%2F1&buyer=sub%26two";
    for event in ["share_daily_ended", "share_daily_claim"] {
        let notice = item(
            event,
            json!({"role":"provider","stage":"refund","reason":"cancelled",
            "shareId":"sh/1","subscriptionId":"sub&two","amountUnits":"8640000","buyerEmail":"private@example.test"}),
        );
        let (subject, html, text) = render_email(&notice, root);
        let (title, telegram) = render(&notice, root);
        assert!(html.contains(&link.replace('&', "&amp;")));
        assert!(text.contains(link) && telegram.contains(link));
        for part in [subject, html, text, title, telegram] {
            assert!(!part.contains("private@example.test"));
        }
    }
}

#[test]
fn quota_copy_explains_the_cause_and_only_promises_a_return_when_applicable() {
    let mut n = update("share_daily_failed", "buyer", "client_refused");
    let copy = localized_copy(&n.event_kind, &n.payload).unwrap();
    assert!(
        copy.zh.contains("额度没开通，$18.00 已退回钱包可用余额") && copy.en.contains("$18.00")
    );
    n.payload["expanded"] = json!(true);
    let copy = localized_copy(&n.event_kind, &n.payload).unwrap();
    assert!(copy.zh.contains("加量失败") && !copy.zh.contains("不受影响"));
    assert!(!copy.en.contains("unchanged"));
    n.payload["kept"] = json!(true);
    let copy = localized_copy(&n.event_kind, &n.payload).unwrap();
    assert!(
        copy.zh.contains("原有额度不受影响") && copy.en.contains("original quota is unchanged")
    );
    for (reason, zh, en) in [
        ("balance", "余额不够", "balance"),
        ("cancelled", "买家取消", "turned off"),
        ("seller_declined", "卖家不再", "declined"),
        ("price_not_confirmed", "新价格", "new price"),
        ("content_not_confirmed", "服务变更", "service changes"),
        ("unavailable", "不可用", "unavailable"),
        ("share_deleted", "下架", "off the market"),
        ("offer_closed", "下架", "off the market"),
        ("client_retired", "设备", "device"),
        ("client_subdomain_takeover", "设备", "device"),
        ("owner_changed", "更换卖家", "changed sellers"),
        ("exit", "提前退出", "left early"),
        ("unknown", "已结束", "ended"),
    ] {
        let copy = localized_copy("share_daily_ended", &json!({"reason":reason})).unwrap();
        assert!(copy.zh.contains(zh) && copy.en.contains(en), "{reason}");
        assert!(!copy.zh.contains("退款") && !copy.en.contains("refund"));
    }
    for (reason, zh, en) in [
        ("private_use", "自查", "self-check"),
        ("downgraded", "降级", "downgraded"),
        ("outage", "不可用", "unavailable"),
    ] {
        let copy = localized_copy("share_daily_exit_available", &json!({"reason":reason})).unwrap();
        assert!(copy.zh.contains(zh) && copy.en.contains(en) && copy.en.contains("refund"));
    }
    for (at, declined, zh, en) in [
        (
            json!(1_798_617_600_000_i64),
            true,
            "下期不扣款",
            "another period",
        ),
        (
            Value::Null,
            true,
            "第一期照常开通和扣款",
            "charged as planned",
        ),
        (
            json!(1_798_617_600_000_i64),
            false,
            "恢复续订",
            "allows renewal",
        ),
    ] {
        let copy = localized_copy(
            "share_daily_declined",
            &json!({"declined":declined,"atMs":at}),
        )
        .unwrap();
        assert!(copy.zh.contains(zh) && copy.en.contains(en));
        assert!(!copy.zh.contains("） "));
    }
}

#[test]
fn claim_amounts_and_termination_stages_are_explicit() {
    for event in ["token_dismissed", "token_refunded", "token_matured"] {
        for role in ["buyer", "provider"] {
            let copy = localized_copy(event, &update(event, role, "").payload).unwrap();
            for body in [&copy.zh, &copy.en] {
                assert!(body.contains("model-1") && body.contains("$18.00"));
            }
            if event == "token_dismissed" {
                assert!(copy.zh.contains("不退款") && copy.en.contains("no refund"));
            }
        }
    }
    for (stage, zh, en) in [
        ("accepted", "回应", "Respond by"),
        ("settled", "已结算", "settled"),
        ("respond:2", "回应", "responded"),
        ("waive:3", "减免", "waived"),
        ("withdraw:4", "撤回", "withdrew"),
        ("resolve:5", "裁定", "decided"),
        ("timeout:6", "超时", "deadline passed"),
    ] {
        let mut n = update("share_termination_updated", "provider", "");
        n.payload["stage"] = json!(stage);
        n.payload["returnedUnits"] = json!("8640000");
        let copy = localized_copy(&n.event_kind, &n.payload).unwrap();
        assert!(copy.zh.contains(zh) && copy.en.contains(en), "{stage}");
        if stage == "settled" {
            assert!(copy.zh.contains("$1.00") && copy.en.contains("$1.00"));
        }
    }
}

#[test]
fn offline_listing_warning_is_mandatory_and_waits_for_reconnect_without_holding_other_mail() {
    let c = db();
    let event = "share_listing_expiring";
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('user',?1,0,?2)",
        params![event, AT],
    )
    .unwrap();
    let n = item(event, json!({"role":"provider","stage":24}));
    let pref = preferences_tx(&c, "user")
        .unwrap()
        .into_iter()
        .find(|e| e.event_kind == event)
        .unwrap();
    assert!(pref.enabled && pref.mandatory && !pref.in_app_only);
    assert!(!recipient_tx(&c, &n).unwrap().opted_out);
    enqueue_user_notification_tx(
        &c,
        "provider",
        "user",
        event,
        "share_daily",
        "s",
        "offline-1",
        n.payload,
        AT,
    )
    .unwrap();
    assert_eq!(
        claim_ready_tx(&c, "worker", AT, false).unwrap()[0].event_kind,
        "wallet_transfer_sent"
    );
    assert!(claim_ready_tx(&c, "worker", AT, false).unwrap().is_empty());
    assert_eq!(
        claim_ready_tx(&c, "worker", AT, true).unwrap()[0].event_kind,
        event
    );
}

#[test]
fn listing_deadlines_use_the_same_copy_and_action_in_mail_telegram_and_the_bell() {
    let event = "share_listing_expiring";
    let host = "https://router.example";
    let part = |name: &str, listings: i64, subscriptions: i64, resumes: bool| {
        json!({
        "installationId":"equipment","client":name,"listings":listings,"shareId":"one/two",
        "subscriptions":subscriptions,"lastSeenMs":1_800_198_000_000_i64,
        "deadlineMs":1_800_802_800_000_i64,"resumes":resumes})
    };
    let send = |stage: i64, parts: Vec<Value>, focus: bool| {
        let n = item(
            event,
            json!({"role":"provider","stage":stage,"items":parts}),
        );
        let (subject, html, mail) = render_email(&n, host);
        let mut tg = json!({});
        delivery::telegram_content(&n, host, &mut tg);
        let target = if focus {
            "https://router.example/share-market/?view=selling&focus=one%2Ftwo"
        } else {
            "https://router.example/share-market/?view=selling"
        };
        assert_eq!(tg["button"], "查看挂售 / View listings");
        assert_eq!(tg["url"], target);
        assert!(html.contains(&escape_html(target)));
        assert_eq!(mail.contains("focus="), focus);
        let bell = localized_copy(event, &n.payload).unwrap();
        assert!(!bell.zh.contains("。 "));
        let zh = bell.zh.replace('\n', "\n\n");
        let en = bell.en.replace('\n', "\n\n");
        for text in [mail.as_str(), tg["text"].as_str().unwrap()] {
            assert!(text.contains(&bell.title_zh) && text.contains(&bell.title_en));
            let (_, body) = text.split_once(&bell.title_en).unwrap();
            let (rendered_zh, _) = body.split_once(&en).expect("missing English body");
            assert!(rendered_zh.contains(&zh));
            assert!(!rendered_zh.contains("。 "));
            assert!(text.contains("2027-01-24 15:00 UTC"));
            assert!(!text.contains("equipment"));
        }
        assert!(subject.contains(&bell.title_zh) && subject.contains(&bell.title_en));
        bell
    };
    let one = send(72, vec![part("west", 1, 1, true)], true);
    assert_eq!(one.title_zh, "Client west 再不上线，1 份挂售会下架");
    assert_eq!(one.title_en, "Bring Client west back to keep 1 listing");
    assert!(
        one.zh.contains(
            "1 份订阅会结束，没用完的费用退给买家。启动 Client 并联网后，挂售会自动恢复。"
        )
    );
    assert!(
        one.en
            .contains("1 listing will be removed, 1 subscription will end")
    );
    assert!(one.en.contains("Your listing will resume automatically."));
    let paused = send(24, vec![part("buyer@example.org", 2, 0, false)], false);
    assert_eq!(paused.title_zh, "不到 24 小时，2 份挂售会下架");
    assert_eq!(
        paused.title_en,
        "2 listings will be removed within 24 hours"
    );
    assert!(paused.zh.starts_with("你的 Client 从 ") && paused.zh.contains("就能保留挂售"));
    assert!(
        paused.en.starts_with("Your Client has been offline")
            && paused.en.contains("keep your listings")
    );
    for s in ["订阅", "退给", "自动恢复", "@"] {
        assert!(!paused.zh.contains(s));
    }
    for s in ["subscription", "refund", "automatically", "@"] {
        assert!(!paused.en.contains(s));
    }
    let unnamed = send(72, vec![part("", 1, 0, false)], true);
    assert_eq!(unnamed.title_en, "Bring your Client back to keep 1 listing");
    assert!(unnamed.title_zh.starts_with("你的 Client 再不上线"));
    let batch = send(
        24,
        (1..=7)
            .map(|i| part(&format!("host-{i}"), 2, 3, true))
            .collect(),
        false,
    );
    assert_eq!(batch.title_zh, "不到 24 小时，14 份挂售会下架");
    assert!(batch.en.contains("21 subscriptions will end"));
    for text in [batch.zh, batch.en] {
        assert!(text.contains("host-5") && !text.contains("host-6"));
    }
}
