use super::delivery::{
    Attempt, Prepared, failure, finish_attempt_tx, prepare_tx, purpose, semantic_key,
};
use super::*;

mod bilingual_market;
mod market_updates;
mod outgoing;
mod rejected_email;

fn has_both(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        && text.contains(|c: char| c.is_ascii_alphabetic())
}

const AT: &str = "2026-10-25T12:00:00+00:00";
fn item(kind: &str, payload: Value) -> Claimed {
    let mut payload = payload;
    if matches!(
        kind,
        "share_access_granted" | "share_access_ended" | "share_free_ended" | "share_free_listed"
    ) {
        payload["notificationObjectKind"] = json!("share_access");
    } else if matches!(kind, "share_quota_low" | "share_quota_exhausted") {
        payload["notificationObjectKind"] = json!("share_subscription");
    }
    payload["notificationTime"] = json!(AT);
    payload["notificationEventKey"] = json!(format!("{kind}:event"));
    Claimed {
        id: "notice".into(),
        recipient_user_id: "user".into(),
        event_kind: kind.into(),
        payload,
        attempts: 1,
    }
}
fn db() -> Connection {
    let conn = crate::test_support::database().unwrap();
    enqueue_user_notification_tx(
        &conn,
        "buyer",
        "user",
        "wallet_transfer_sent",
        "transfer",
        "t",
        "event",
        json!({}),
        AT,
    )
    .unwrap();
    conn
}
fn task(conn: &Connection) -> Claimed {
    let mut item = item(
        "wallet_transfer_sent",
        json!({"amountMinor":100,"transferId":"t"}),
    );
    item.id = conn
        .query_row("SELECT id FROM market_notification_outbox", [], |r| {
            r.get(0)
        })
        .unwrap();
    item
}
fn envelope() -> Value {
    json!({"target":"buyer@example.test","subject":"Transfer sent","html":"<p>USD 1.00</p>","text":"USD 1.00","credentialFingerprint":"one-account"})
}
fn sending(value: Prepared) -> Attempt {
    match value {
        Prepared::Send(a) => a,
        _ => panic!("expected a channel attempt"),
    }
}

#[test]
fn client_termination_receipts_have_a_delivery_purpose_exact_amounts_and_role_specific_links() {
    for role in ["buyer", "provider"] {
        let i = item(
            "client_termination_settled",
            json!({
                "role":role,"amountUnits":"43200","walletReturnUnits":"388800",
                "compensationUnits":"43200","clientReference":"sample-client",
                "claim":"PRIVATE_CLAIM","note":"PRIVATE_NOTE",
            }),
        );
        assert_eq!(purpose(&i), Some("client_termination_receipt"));
        let (subject, html, text) = render_email(&i, "https://router.example");
        assert!(has_both(&subject) && has_both(&html) && has_both(&text));
        assert!(text.contains("Total seller compensation: $0.005"));
        assert!(text.contains(if role == "provider" {
            "退给买家 / Total returned to buyer: $0.045"
        } else {
            "退回钱包 / Total wallet return: $0.045"
        }));
        assert!(text.contains("sample-client"));
        assert!(!html.contains("PRIVATE_CLAIM") && !text.contains("PRIVATE_NOTE"));
        assert!(html.contains(if role == "provider" {
            "/account/provider-settings/?tab=listings&amp;market=client"
        } else {
            "/client-market/?view=catalog&amp;scope=mine"
        }));
        let key = semantic_key(&i, "client_termination_receipt");
        let mut retry = i;
        retry.attempts += 1;
        assert_eq!(key, semantic_key(&retry, "client_termination_receipt"));
    }
}

#[test]
fn client_termination_claim_notices_are_actionable_private_and_have_a_delivery_purpose() {
    for role in ["buyer", "provider"] {
        let i = item(
            "client_termination_claim",
            json!({"role":role,"action":"opened",
            "responseDeadline":"2026-10-28T12:00:00Z","clientReference":"test-client",
            "claim":"PRIVATE_CLAIM","note":"PRIVATE_NOTE"}),
        );
        assert_eq!(purpose(&i), Some("client_termination_claim"));
        let (subject, html, text) = render_email(&i, "https://router.example");
        assert!(has_both(&subject) && has_both(&html) && has_both(&text));
        assert!(text.contains("72 hours") && text.contains("2026-10-28 12:00 UTC"));
        assert!(!html.contains("PRIVATE_CLAIM") && !text.contains("PRIVATE_NOTE"));
        assert!(html.contains(if role == "provider" {
            "/account/provider-settings/?tab=listings&amp;market=client"
        } else {
            "/client-market/?view=catalog&amp;scope=mine"
        }));
        let mut response = i;
        response.payload["action"] = json!("responded");
        let (_, _, text) = render_email(&response, "https://router.example");
        assert!(text.contains("Owner decision"));
    }
}

#[test]
fn client_termination_seller_copy_covers_every_reason_and_only_positive_money() {
    let reasons = [
        (
            "voluntary",
            "租客主动退租。",
            "The renter ended the rental.",
        ),
        (
            "provider_issue",
            "租客因服务问题退租。",
            "The renter left over a service issue.",
        ),
        (
            "platform_issue",
            "租客因服务问题退租。",
            "The renter left over a service issue.",
        ),
        (
            "provider_reclaim",
            "你收回了机器。",
            "You reclaimed the machine.",
        ),
        ("trial_completed", "试用已结束。", "The trial ended."),
        (
            "workspace_expired",
            "租约到期，没有续租。",
            "The rental expired without renewal.",
        ),
        (
            "insufficient_funds",
            "租客余额不足，扣款失败。",
            "The renter's balance was too low for the charge.",
        ),
        (
            "client_price_unconfirmed",
            "租客没有同意新价格，租约到期结束。",
            "The renter did not accept the new price, so the rental ended.",
        ),
        (
            "client_price_increase",
            "你提出涨价后，租客退租，免补偿。",
            "The renter left after your price increase. No exit fee applies.",
        ),
        (
            "client_unreachable",
            "机器一直连不上，租约已结束。",
            "The rental ended because the machine stayed offline.",
        ),
        (
            "client_outage",
            "机器中断，租客免补偿退租。",
            "The renter left after an outage. No exit fee applies.",
        ),
        (
            "client_country_changed",
            "出口国家变了，租客免补偿退租。",
            "The renter left after the country changed. No exit fee applies.",
        ),
        (
            "client_ai_blocked",
            "机器连续 48 小时连不上模型服务，租客免补偿退租。",
            "The renter left after 48 hours without access to an AI service. No exit fee applies.",
        ),
        ("unknown", "租约已结束。", "The rental ended."),
    ];
    for (reason, zh, en) in reasons {
        let p = json!({"role":"provider","reason":reason,"clientReference":"machine-1",
            "amountUnits":"0","walletReturnUnits":"0","compensationUnits":"0","heldUnits":"0"});
        let copy = localized_copy("client_termination_settled", &p).unwrap();
        assert_eq!(copy.title_zh, "machine-1 的租约已结束");
        assert_eq!(copy.title_en, "Rental of machine-1 has ended");
        assert_eq!((copy.zh.as_str(), copy.en.as_str()), (zh, en), "{reason}");
        assert!(!copy.zh.contains("$0.00") && !copy.en.contains("$0.00"));
    }
    let p = json!({"role":"provider","clientReference":"machine-1","walletReturnUnits":"0","compensationUnits":"0"});
    let copy = localized_copy("client_termination_settled", &p).unwrap();
    assert_eq!(
        (copy.zh.as_str(), copy.en.as_str()),
        ("租约已结束。", "The rental ended.")
    );

    for reason in ["provider_issue", "platform_issue"] {
        let p = json!({"role":"provider","reason":reason,"clientReference":"machine-1",
            "walletReturnUnits":"0","compensationUnits":"7776000","heldUnits":"0"});
        let copy = localized_copy("client_termination_settled", &p).unwrap();
        assert!(copy.zh.starts_with("租客因服务问题退租。申诉已处理。"));
        assert!(
            copy.en
                .starts_with("The renter left over a service issue. The claim is closed.")
        );
    }

    // A claim that was decided or timed out must say when no fee is left.
    for (compensation, zh, en) in [
        (
            "0",
            "租客主动退租。申诉已处理。这次退租没有补偿。已退给租客 $8.10。",
            "The renter ended the rental. The claim is closed. You do not receive an exit fee. The renter received a refund of $8.10.",
        ),
        (
            "7776000",
            "租客主动退租。申诉已处理。退租补偿 $0.90，结算 7 天后自动转入钱包，不收服务费。已退给租客 $8.10。",
            "The renter ended the rental. The claim is closed. You receive an exit fee of $0.90. It goes to your wallet automatically 7 days after settlement, with no service fee. The renter received a refund of $8.10.",
        ),
    ] {
        let p = json!({"role":"provider","reason":"voluntary","clientReference":"machine-1","disputeUsed":true,
            "walletReturnUnits":"69984000","compensationUnits":compensation,"heldUnits":"0"});
        let copy = localized_copy("client_termination_settled", &p).unwrap();
        assert_eq!(copy.title_zh, "machine-1 的退租申诉已处理");
        assert_eq!(copy.title_en, "Exit fee claim for machine-1 is closed");
        assert_eq!((copy.zh.as_str(), copy.en.as_str()), (zh, en));
    }

    for (wallet, compensation, held, zh, en) in [
        (
            "0",
            "7776000",
            "0",
            "租客主动退租。退租补偿 $0.90，结算 7 天后自动转入钱包，不收服务费。",
            "The renter ended the rental. You receive an exit fee of $0.90. It goes to your wallet automatically 7 days after settlement, with no service fee.",
        ),
        (
            "69984000",
            "0",
            "0",
            "租客主动退租。已退给租客 $8.10。",
            "The renter ended the rental. The renter received a refund of $8.10.",
        ),
        (
            "0",
            "0",
            "0",
            "租客主动退租。",
            "The renter ended the rental.",
        ),
        (
            "69984000",
            "7776000",
            "10800000",
            "租客主动退租。退租补偿 $0.90，结算 7 天后自动转入钱包，不收服务费。已退给租客 $8.10。有争议的 $1.25 暂时冻结。",
            "The renter ended the rental. You receive an exit fee of $0.90. It goes to your wallet automatically 7 days after settlement, with no service fee. The renter received a refund of $8.10. The disputed $1.25 is on hold.",
        ),
    ] {
        let p = json!({"role":"provider","reason":"voluntary","clientReference":"machine-1",
            "amountUnits":"0","walletReturnUnits":wallet,"compensationUnits":compensation,"heldUnits":held});
        let copy = localized_copy("client_termination_settled", &p).unwrap();
        assert_eq!((copy.zh.as_str(), copy.en.as_str()), (zh, en));
        let i = item("client_termination_settled", p);
        for output in [
            render_email(&i, "https://router.example").2,
            render(&i, "https://router.example").1,
        ] {
            assert!(!output.contains("$0.00"), "{output}");
        }
    }
}

#[test]
fn an_early_reclaim_tells_each_side_what_was_paid_and_why() {
    let host = "https://router.example";
    let until = "2026-10-28T12:00:00+00:00";
    let notice = |role: &str, state: &str, paid: &str, event: &str| {
        item(
            event,
            json!({"role":role,"reason":"provider_reclaim","leaseId":"l","clientReference":"machine-1",
                "walletReturnUnits":"43200000","amountUnits":"0","compensationUnits":"0","heldUnits":"0",
                "reclaimState":state,"reclaimCapUnits":"8640000","reclaimPaidUnits":paid,
                "contestUntil":if state == "contestable" { json!(until) } else { json!(null) }}),
        )
    };
    let event = "client_termination_settled";
    for (role, state, paid, zh, en) in [
        (
            "buyer",
            "paid",
            "8640000",
            "另补偿你 $1.00，已到账",
            "You also received $1.00",
        ),
        (
            "provider",
            "paid",
            "8640000",
            "另补偿租客 $1.00，从这笔租金收入里扣",
            "taken from what this rental earned you",
        ),
        (
            "buyer",
            "paid",
            "0",
            "所以没有另外补偿",
            "no extra compensation",
        ),
        (
            "provider",
            "paid",
            "0",
            "不用另外补偿",
            "No extra compensation was due",
        ),
        (
            "buyer",
            "pending",
            "0",
            "补偿还在处理",
            "still being processed",
        ),
        (
            "buyer",
            "contestable",
            "0",
            "最多 $1.00，由站长裁定",
            "ask for up to $1.00",
        ),
        (
            "provider",
            "contestable",
            "0",
            "没有自动补偿",
            "nothing was paid automatically",
        ),
        ("buyer", "contested", "0", "等站长裁定", "is deciding"),
        (
            "buyer",
            "resolved",
            "8640000",
            "站长裁定提前收回补偿 $1.00",
            "awarded $1.00",
        ),
        (
            "buyer",
            "resolved",
            "0",
            "不用补偿",
            "no compensation is due",
        ),
    ] {
        let i = notice(role, state, paid, event);
        for text in [render_email(&i, host).2, render(&i, host).1] {
            assert!(text.contains(zh), "{role} {state} {paid}: {text}");
            assert!(text.contains(en), "{role} {state} {paid}: {text}");
            assert!(
                text.contains("$5.00"),
                "the returned rent stays its own amount"
            );
        }
    }
    // Unknown states and older notices say nothing about it.
    for state in ["future", ""] {
        let copy = localized_copy(event, &notice("buyer", state, "0", event).payload).unwrap();
        assert!(!copy.zh.contains("补偿"), "{}", copy.zh);
    }
    // Compensation that arrives later has a notice of its own.
    for (role, zh, en) in [
        ("buyer", "补偿 $1.00 已到你的钱包", "is in your wallet"),
        ("provider", "已补偿租客 $1.00", "The renter received $1.00"),
    ] {
        let mut i = notice(role, "paid", "8640000", event);
        i.payload["action"] = json!("reclaim_paid");
        for text in [render_email(&i, host).2, render(&i, host).1] {
            assert!(text.contains(zh) && text.contains(en), "{role}: {text}");
        }
    }
    // And the notice before it ends says what will follow.
    for (extra, zh, en) in [
        (
            json!({"reclaimPayUnits":"8640000"}),
            "卖家另补偿你约 $1.00",
            "also pays you about $1.00",
        ),
        (
            json!({"reclaimViolation":true}),
            "72 小时内申请补偿",
            "within 72 hours",
        ),
    ] {
        let mut payload =
            json!({"leaseId":"l","clientLabel":"my-host","endsAt":1792886400,"term":"reclaim"});
        for (key, value) in extra.as_object().unwrap() {
            payload[key] = value.clone();
        }
        let i = item("client_lease_expiring", payload);
        for text in [render_email(&i, host).2, render(&i, host).1] {
            assert!(text.contains(zh) && text.contains(en), "{text}");
        }
    }
}

#[test]
fn client_termination_seller_email_mentions_delay_or_freeze_only_with_matching_money() {
    let base = json!({"role":"provider","reason":"voluntary","terminationId":"t","clientReference":"machine-1",
        "amountUnits":"0","walletReturnUnits":"0","compensationUnits":"0","heldUnits":"0"});
    let text = render_email(
        &item("client_termination_settled", base.clone()),
        "https://router.example",
    )
    .2;
    for bad in ["7 天", "7 days", "冻结", "on hold", "$0.00"] {
        assert!(!text.contains(bad), "{bad}: {text}");
    }

    let mut refund = base.clone();
    refund["walletReturnUnits"] = json!("69984000");
    let text = render_email(
        &item("client_termination_settled", refund),
        "https://router.example",
    )
    .2;
    assert!(text.contains("$8.10") && !text.contains("7 天") && !text.contains("7 days"));

    let mut compensation = base;
    compensation["compensationUnits"] = json!("7776000");
    let text = render_email(
        &item("client_termination_settled", compensation),
        "https://router.example",
    )
    .2;
    assert!(text.contains("$0.90") && text.contains("7 天") && text.contains("7 days"));
    assert!(!text.contains("$0.00"));
}

#[test]
fn client_termination_claim_copy_names_the_machine_deadline_and_omits_private_text() {
    for role in ["provider", "buyer"] {
        for action in ["opened", "responded"] {
            let p = json!({"role":role,"action":action,"clientReference":"machine-1",
                "responseDeadline":"2027-01-01T12:00:00Z","claim":"PRIVATE_CLAIM","note":"PRIVATE_NOTE"});
            let copy = localized_copy("client_termination_claim", &p).unwrap();
            assert!(
                copy.title_zh.contains("machine-1"),
                "{} {role} {action}",
                copy.title_zh
            );
            assert!(
                copy.title_en.contains("machine-1"),
                "{} {role} {action}",
                copy.title_en
            );
            let all = format!("{}{}{}{}", copy.title_zh, copy.title_en, copy.zh, copy.en);
            assert!(!all.contains("PRIVATE_CLAIM") && !all.contains("PRIVATE_NOTE"));
            if role == "provider" && action == "opened" {
                assert!(
                    copy.zh
                        .contains("请在 2027-01-01 12:00 UTC 前减免补偿或申请站长裁决。")
                );
                assert!(copy.zh.contains("逾期未回复，剩余补偿自动免除。"));
                assert!(copy.en.contains("By 2027-01-01 12:00 UTC, reduce or waive the exit fee, or ask the site owner to decide."));
            }
        }
    }
}

#[test]
fn client_termination_legacy_buyer_and_unsafe_labels_use_safe_copy() {
    let p = json!({"role":"buyer","reason":"voluntary","clientReference":"old-machine",
        "amountUnits":"0","walletReturnUnits":"0","compensationUnits":"0"});
    let copy = localized_copy("client_termination_settled", &p).unwrap();
    assert!(copy.zh.starts_with("old-machine · 你已退租。"));
    assert!(copy.en.starts_with("old-machine · You ended the rental."));
    for bad in ["数据", "workspace data", "deletion", "$0.00"] {
        assert!(!copy.zh.contains(bad) && !copy.en.contains(bad), "{bad}");
    }

    let long = "x".repeat(321);
    for bad in ["bad\nname", "bad\ttail", "   ", long.as_str()] {
        let p = json!({"role":"provider","reason":"voluntary","clientReference":bad,
            "walletReturnUnits":"0","compensationUnits":"0"});
        let copy = localized_copy("client_termination_settled", &p).unwrap();
        assert_eq!(copy.title_zh, "Client 租约已结束");
        assert_eq!(copy.title_en, "Client rental has ended");
    }
}

#[test]
fn client_termination_emails_link_to_the_exact_case_without_private_text_or_untrusted_urls() {
    for role in ["buyer", "provider", "handler"] {
        for kind in ["client_termination_claim", "client_termination_settled"] {
            let i = item(
                kind,
                json!({"role":role,"terminationId":"old/id?other=case#fragment",
                "claim":"PRIVATE_CLAIM","note":"PRIVATE_NOTE","url":"https://untrusted.example/"}),
            );
            let (_, html, text) =
                render_email(&i, "https://router.example/settings/?stale=1#income");
            let link = "https://router.example/client-market/?terminationId=old%2Fid%3Fother%3Dcase%23fragment";
            assert!(html.contains(link) && text.contains(link));
            assert!(!html.contains("PRIVATE_CLAIM") && !text.contains("PRIVATE_NOTE"));
            assert!(!html.contains("untrusted.example") && !text.contains("stale=1"));
        }
    }
}

#[test]
fn quota_alerts_name_the_share_and_open_its_rental() {
    for (kind, title) in [
        ("share_quota_low", "Share allowance running low"),
        ("share_quota_exhausted", "Share allowance used up"),
    ] {
        let item = item(kind, json!({"share":"demo-share","subscriptionId":"a/b"}));
        assert_eq!(purpose(&item), Some("share_quota_notice"));
        let (_, html, text) = render_email(&item, "https://router.example");
        let link = "https://router.example/share-market/?scope=mine&subscriptionId=a%2Fb";
        assert!(text.contains(link), "{text}");
        assert!(html.contains(title) && html.contains("demo-share"));
        assert!(!html.contains("Wallet update") && !html.contains("View wallet"));
    }
}

#[test]
fn idle_listings_are_optional_and_name_the_main_issue_in_both_channels() {
    let event = "share_daily_listing_idle";
    assert!(!kind(event).unwrap().mandatory);
    let notice = item(
        event,
        json!({"role":"provider","shareId":"one/two","items":[
            {"share":"night-pro","idleDays":7,"reason":"unsteady"},
            {"share":"pass","idleDays":4,"reason":"price"},
            {"share":"only","idleDays":3,"reason":"alone"},
            {"share":"demo","idleDays":3,"reason":null}
        ]}),
    );
    assert_eq!(purpose(&notice), Some(event));
    let (_, html, text) = render_email(&notice, "https://router.example");
    let telegram = render(&notice, "https://router.example").1;
    for copy in [text, telegram] {
        assert!(copy.contains("night-pro 挂了 7 天，可用率低"));
        assert!(copy.contains("pass has been listed for 4 days") && copy.contains("cost less"));
        assert!(copy.contains("价格和条件都没有明显问题"));
        assert!(copy.contains("only 挂了 3 天，目前没有能比较的同类。"));
        assert!(
            copy.contains("查看挂售")
                && copy.contains("/share-market/?view=selling&focus=one%2Ftwo")
        );
    }
    assert!(html.contains("view=selling&amp;focus=one%2Ftwo"));
}

#[test]
fn waiting_orders_default_on_and_link_both_external_channels_to_the_sellers_share() {
    let event = "share_daily_order_waiting";
    let c = db();
    let pref = preferences_tx(&c, "user")
        .unwrap()
        .into_iter()
        .find(|p| p.event_kind == event)
        .unwrap();
    assert!(pref.enabled && !pref.mandatory && !pref.in_app_only);
    assert_eq!(purpose(&item(event, json!({"role":"buyer"}))), None);
    for offline in [true, false] {
        let notice = item(
            event,
            json!({"role":"provider","shareId":"one/two","share":"night-pro",
            "count":2,"amountUnits":"311040000","offline":offline,"deadlineMs":1798675200000_i64}),
        );
        assert_eq!(purpose(&notice), Some(event));
        let (subject, html, text) = render_email(&notice, "https://router.example");
        assert!(subject.contains("有订单在等你恢复"));
        assert!(html.contains("view=selling&amp;focus=one%2Ftwo"));
        let cause = if offline {
            "Client 离线，请打开它。"
        } else {
            "Share 现在不可用。"
        };
        for body in [text, render(&notice, "https://router.example").1] {
            assert!(body.contains(&format!("night-pro 有 2 笔已付款的订单没能开始，共 $36.00。{cause}2026-12-31 00:00 UTC 前恢复就自动开通，否则退给买家。")));
            assert!(
                body.contains("Orders are waiting for your Share")
                    && body.contains("2 paid orders")
            );
            assert!(body.contains("/share-market/?view=selling&focus=one%2Ftwo"));
        }
        c.execute(
            "INSERT OR REPLACE INTO market_notification_preferences VALUES('user',?1,0,?2)",
            params![event, AT],
        )
        .unwrap();
        assert!(recipient_tx(&c, &notice).unwrap().opted_out);
    }
}

#[test]
fn waiting_buyers_get_start_copy_in_email_and_telegram_without_renewal_or_top_up() {
    for platform in [true, false] {
        let notice = item(
            "share_daily_paused",
            json!({"waitingStart":true, "role":"buyer","subscriptionId":"sub/1",
            "share":"night-pro","amountUnits":"155520000","days":30,"deadlineMs":(!platform).then_some(1798675200000_i64)}),
        );
        assert_eq!(purpose(&notice), Some("share_daily_renewal_notice"));
        let (subject, html, text) = render_email(&notice, "https://router.example");
        let (title, telegram) = render(&notice, "https://router.example");
        let until = if platform {
            ""
        } else {
            "2026-12-31 00:00 UTC 前没恢复就全额退回。"
        };
        for header in [subject, title] {
            assert!(
                header.contains("订阅还没开始")
                    && header.contains("Your subscription hasn’t started yet")
            );
        }
        for body in [text, html, telegram] {
            assert!(body.contains(&format!(
                "night-pro 暂时用不了。恢复后自动开始，算满 30 天。{until}$18.00 已冻结，没有扣款。"
            )));
            assert!(body.contains("Your full 30 days") && body.contains("$18.00 is reserved"));
            assert!(body.contains("daily=sub%2F1"));
            assert!(
                !body.contains("续订") && !body.contains("renewal") && !body.contains("去充值")
            );
            assert_eq!(body.contains("2026-12-31"), !platform);
        }
    }
}

#[test]
fn unavailable_start_receipts_explain_the_full_wait_to_both_sides() {
    for (kind, role, zh, en) in [
        (
            "share_daily_failed",
            "buyer",
            "等了 24 小时，卖家的 Share 一直不可用，没有扣款",
            "unavailable for 24 hours",
        ),
        (
            "share_daily_order_failed",
            "provider",
            "Share 24 小时没有恢复",
            "did not recover within 24 hours",
        ),
    ] {
        let notice = item(
            kind,
            json!({"role":role,"share":"night-pro","reason":"start_unavailable","amountUnits":"155520000"}),
        );
        for body in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(body.contains(zh) && body.contains(en) && body.contains("$18.00"));
            assert!(!body.contains("start_unavailable"));
        }
    }
}

#[test]
fn failed_order_receipts_explain_both_outcomes_and_link_to_the_sellers_share() {
    let event = "share_daily_order_failed";
    assert_eq!(purpose(&item(event, json!({"role":"buyer"}))), None);
    for (reason, zh, en) in [
        (
            "client_refused",
            "Client 拒绝了开通。请在 Client 确认存储和供应商状态。",
            "The Client refused activation. Check storage and provider status in the Client.",
        ),
        (
            "client_silent",
            "Client 10 分钟没有回应。请确认 Client 在线。",
            "The Client did not respond for 10 minutes. Check that the Client is online.",
        ),
    ] {
        let notice = item(
            event,
            json!({"role":"provider","shareId":"one/two","share":"night-pro",
            "amountUnits":"155520000","reason":reason}),
        );
        assert_eq!(purpose(&notice), Some(event));
        assert!(notice_current_tx(&db(), &notice, AT).unwrap());
        let (_, html, text) = render_email(&notice, "https://router.example");
        assert!(html.contains("view=selling&amp;focus=one%2Ftwo"));
        for copy in [text, render(&notice, "https://router.example").1] {
            assert!(
                copy.contains("有一笔订单没开通")
                    && copy.contains("An order could not be activated")
            );
            assert!(copy.contains(&format!(
                "night-pro 的一笔订单没开通，$18.00 已退给买家。{zh}"
            )));
            assert!(copy.contains(&format!("The buyer was refunded $18.00. {en}")));
            assert!(
                copy.contains("查看挂售")
                    && copy.contains("/share-market/?view=selling&focus=one%2Ftwo")
            );
            assert!(!copy.contains(reason));
        }
    }
}

#[test]
fn failed_order_email_defaults_on_and_honors_opt_out_after_queueing() {
    let c = db();
    let event = "share_daily_order_failed";
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
               VALUES('user','seller@example.org',?1,?1,?1)",
        params![AT],
    )
    .unwrap();
    let notice = item(event, json!({"role":"provider","shareId":"one"}));
    let pref = preferences_tx(&c, "user")
        .unwrap()
        .into_iter()
        .find(|p| p.event_kind == event)
        .unwrap();
    assert!(pref.enabled && !pref.mandatory && !pref.in_app_only);
    assert!(recipient_tx(&c, &notice).unwrap().email.is_some());
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('user',?1,0,?2)",
        params![event, AT],
    )
    .unwrap();
    assert!(recipient_tx(&c, &notice).unwrap().opted_out);
}

#[test]
fn ending_email_respects_an_opt_out_after_queueing() {
    let c = db();
    let notice = item("share_daily_ending", json!({"role":"provider"}));
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
         VALUES('user','seller@example.org',?1,?1,?1)",
        params![AT],
    )
    .unwrap();
    let recipient = recipient_tx(&c, &notice).unwrap();
    assert!(recipient.email.is_some() && !recipient.opted_out);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('user',?1,0,?2)",
        params![notice.event_kind, AT],
    )
    .unwrap();
    assert!(recipient_tx(&c, &notice).unwrap().opted_out);
}

#[test]
fn ending_notices_name_the_date_the_buyers_and_the_next_step() {
    let event = "share_daily_ending";
    assert!(!kind(event).unwrap().mandatory);
    // 2027-01-17 15:00 and 2027-01-27 00:00, both UTC.
    let part = |share: &str, kind: &str, buyers: i64| {
        json!({"shareId":share,"share":share,"kind":kind,"atMs":1_800_198_000_000_i64,
            "buyers":buyers,"lastEndMs":1_801_008_000_000_i64})
    };
    let send = |items: Vec<Value>| {
        let notice = item(
            event,
            json!({"role":"provider","shareId":"one/two","items":items}),
        );
        assert_eq!(purpose(&notice), Some(event));
        let (_, html, text) = render_email(&notice, "https://router.example");
        assert!(html.contains("view=selling&amp;focus=one%2Ftwo"));
        let telegram = render(&notice, "https://router.example").1;
        for copy in [&text, &telegram] {
            assert!(copy.contains("/share-market/?view=selling&focus=one%2Ftwo"));
            assert!(copy.contains("查看挂售") && !copy.contains("停服"));
        }
        text + &telegram
    };
    let account = send(vec![part("night-pro", "account", 3)]);
    for copy in [
        "账号套餐快到期",
        "night-pro 的账号套餐 2027-01-17 15:00 UTC 到期，3 位付费买家用到 2027-01-27 00:00 UTC。",
        "已开自动续费就不用管",
        "night-pro's account plan ends on 2027-01-17 15:00 UTC. 3 paying buyers are covered until 2027-01-27 00:00 UTC.",
        "do nothing if it renews automatically",
    ] {
        assert!(account.contains(copy), "{copy}");
    }
    assert!(!account.contains("Share 快到期") && !account.contains("延长"));
    let both = send(vec![
        part("night-pro", "account", 3),
        part("pass", "share", 1),
    ]);
    for copy in [
        "Share 快到期",
        "pass 2027-01-17 15:00 UTC 到期，1 位付费买家用到 2027-01-27 00:00 UTC。",
        "要继续卖，请先延长 Share 的到期时间",
        "已开自动续费就不用管",
        "pass ends on 2027-01-17 15:00 UTC. 1 paying buyer is covered until 2027-01-27 00:00 UTC.",
    ] {
        assert!(both.contains(copy), "{copy}");
    }
    assert!(!both.contains("账号套餐快到期"));
    let share = send(vec![part("pass", "share", 1)]);
    assert!(!share.contains("自动续费"));
    let many = send(
        (0..7)
            .map(|n| part(&format!("s{n}"), "account", 1))
            .collect(),
    );
    assert!(many.contains("另有 2 个 Share 同一天到期") && !many.contains("s5 "));
}

#[test]
fn changed_service_names_both_sides_and_opens_the_right_card() {
    let event = "share_daily_changed";
    for (role, link) in [
        ("provider", "view=selling&focus=one"),
        ("buyer", "view=mine&daily=sub"),
    ] {
        let notice = item(
            event,
            json!({"role":role,"shareId":"one","subscriptionId":"sub","atMs":1,"exitAtMs":1800001,
            "changes":[{"kind":"model","before":"opus","after":"haiku"},{"kind":"plan","before":"Max","after":"Pro"}]}),
        );
        assert_eq!(purpose(&notice), Some(event));
        for text in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(
                text.contains(link)
                    && text.contains("opus")
                    && text.contains("haiku")
                    && text.contains("Max")
                    && text.contains("Pro")
            );
            if role == "provider" {
                assert!(text.contains("30 分钟内") && text.contains("30 minutes"));
            } else {
                assert!(text.contains("退掉剩余天数") && text.contains("switch"));
            }
        }
    }
}

#[test]
fn renewal_channels_show_the_gap_and_link_to_the_card_and_top_up() {
    let price = "share_daily_renewal";
    let short = "share_daily_renewal_short";
    assert!(kind(short).unwrap().mandatory);
    let gap = 12 * 8_640_000;
    for (event, details, zh, en, topup) in [
        (price, json!({}), "请留足余额", "Keep enough balance", false),
        (
            price,
            json!({"shortfallUnits":"0"}),
            "余额足够，到期自动扣款",
            "automatically",
            false,
        ),
        (
            price,
            json!({"shortfallUnits":gap.to_string()}),
            "余额不够续订",
            "interruption",
            true,
        ),
        (
            price,
            json!({"confirm":true,"shortfallUnits":gap.to_string()}),
            "请先确认",
            "higher price",
            true,
        ),
        (
            short,
            json!({"count":2,"shortfallUnits":gap.to_string()}),
            "2 份订阅",
            "24 hours",
            true,
        ),
        (
            "share_daily_paused",
            json!({"reason":"finance_hold"}),
            "不用充值",
            "No top-up",
            false,
        ),
    ] {
        let mut notice = item(event, details);
        notice.payload["subscriptionId"] = json!("s/1");
        notice.payload["atMs"] = json!(1_800_000_000_000_i64);
        assert_eq!(purpose(&notice), Some("share_daily_renewal_notice"));
        let (_, html, mail) = render_email(&notice, "https://router.example");
        let (_, telegram) = render(&notice, "https://router.example");
        for text in [&mail, &telegram] {
            assert!(text.contains(zh) && text.contains(en));
            assert!(text.contains("/share-market/?view=mine&daily=s%2F1"));
            if event != "share_daily_paused" {
                assert!(text.contains("UTC"));
            }
            if topup {
                assert!(
                    text.contains("$12.00")
                        && text.contains("returnTo=%2Fshare-market%2F%3Fview%3Dmine")
                );
            } else {
                assert!(!text.contains("余额不够"));
            }
        }
        for text in [&mail, &telegram, &html] {
            assert_eq!(text.contains("/account/wallet/?amount=12.00"), topup);
        }
    }
}

#[test]
fn only_a_numeric_renewal_fit_links_to_the_prefilled_editor() {
    let kind = "share_daily_renewal";
    let base = json!({"subscriptionId":"s/1","role":"buyer","shortfallUnits":"0","atMs":1_800_000_000_000_i64});
    let original = localized_copy(kind, &base).unwrap();
    for fit in [
        Value::Null,
        json!({"days":23,"unused":true,"peakPicos":"0"}),
        json!({"days":23,"unused":false,"peakPicos":"12350000000000","dailyUsd":15,
            "savingUnits": (27 * 8_640_000).to_string()}),
    ] {
        let mut notice = item(kind, base.clone());
        notice.payload["fit"] = fit.clone();
        let bell = localized_copy(kind, &notice.payload).unwrap();
        let (_, html, mail) = render_email(&notice, "https://router.example");
        let (_, telegram) = render(&notice, "https://router.example");
        if fit.is_null() {
            assert_eq!((&bell.zh, &bell.en), (&original.zh, &original.en));
        } else if fit["unused"] == true {
            assert!(bell.zh.ends_with("最近 23 天没用过，不想续可以关掉续订。"));
            assert!(bell.en.contains("turn off renewal"));
        } else {
            assert!(
                bell.zh
                    .ends_with("最近 23 天每天最多用 $12.35，改成每天 $15 下期省 $27.00。")
            );
            assert!(bell.en.contains("$15/day") && bell.en.contains("$27.00"));
        }
        for text in [&mail, &telegram] {
            assert!(text.contains(&bell.zh) && text.contains(&bell.en));
            assert_eq!(
                text.contains("?view=mine&daily=s%2F1&adjust=fit"),
                fit["dailyUsd"].is_number()
            );
        }
        assert_eq!(
            html.contains("改额度 / Change quota"),
            fit["dailyUsd"].is_number()
        );
    }
}

#[test]
fn daily_outages_explain_both_sides_in_both_channels() {
    for (role, link) in [
        ("provider", "/share-market/?view=selling&focus=sh%2F1"),
        ("buyer", "/share-market/?view=mine&daily=sub%2F1"),
    ] {
        for name in ["share_daily_down", "share_daily_back"] {
            let notice = item(
                name,
                json!({
                    "share":"studio-pro","role":role,"shareId":"sh/1","subscriptionId":"sub/1",
                    "reason":"authentication_failed","affectedBuyers":4,"downMs":7_800_000,
                    "account":"secret@example.org","href":"https://evil.test"
                }),
            );
            assert!(!kind(name).unwrap().mandatory);
            assert_eq!(purpose(&notice), Some("share_daily_outage_notice"));
            let (_, html, mail) = render_email(&notice, "https://router.example");
            let (_, telegram) = render(&notice, "https://router.example");
            for text in [&mail, &telegram] {
                assert!(text.contains(link) && text.contains("studio-pro"));
                if name == "share_daily_back" {
                    assert!(text.contains("2 小时 10 分") && text.contains("2 h 10 min"));
                } else if role == "provider" {
                    assert!(
                        text.contains("4 位买家")
                            && text.contains("重新登录")
                            && text.contains("Sign in again")
                    );
                } else {
                    assert!(text.contains("按时长自动退款") && text.contains("Token Market"));
                    assert!(!text.contains("重新登录"));
                }
            }
            for text in [&mail, &telegram, &html] {
                assert!(
                    !text.contains("secret@example.org")
                        && !text.contains("authentication_failed")
                        && !text.contains("evil.test")
                );
            }
        }
    }
}

#[test]
fn daily_seller_outages_match_the_bell_in_email_and_telegram_with_or_without_buyers() {
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../frontend/lib/share-daily-outage.test.json"
    ))
    .unwrap();
    for case in cases {
        let notice = item("share_daily_down", case["payload"].clone());
        let bell = localized_copy(&notice.event_kind, &notice.payload).unwrap();
        assert_eq!(json!([bell.title_zh, bell.zh]), case["zh"]);
        assert_eq!(json!([bell.title_en, bell.en]), case["en"]);
        let (_, _, mail) = render_email(&notice, "https://router.example");
        let (_, telegram) = render(&notice, "https://router.example");
        for text in [mail, telegram] {
            for field in [&bell.title_zh, &bell.title_en, &bell.zh, &bell.en] {
                assert!(text.contains(field));
            }
        }
    }
}

#[test]
fn offline_messages_use_the_buyers_outage_consent_and_link_to_the_setting() {
    for (limit, zh, en) in [
        (
            3,
            "已自动按量继续，今天最多 $3，恢复后自动用回包月",
            "a $3 limit today",
        ),
        (0, "打开按量继续，断线时程序不停", "Turn on pay-as-you-go"),
    ] {
        let notice = item(
            "share_daily_down",
            json!({"role":"buyer","reason":"offline",
            "subscriptionId":"sub/1","share":"studio","overflowLimitUsd":limit}),
        );
        let (_, _, mail) = render_email(&notice, "https://router.example");
        let (_, telegram) = render(&notice, "https://router.example");
        for text in [mail, telegram] {
            assert!(text.contains(zh) && text.contains(en));
            assert!(text.contains("?view=mine&daily=sub%2F1&adjust=overflow"));
        }
    }
}

#[test]
fn account_limit_mail_and_messages_follow_the_setting_for_each_share() {
    let part = |name: &str, limit| {
        json!({"role":"buyer","reason":"quota","subscriptionId":"s/1",
        "share":name,"overflowLimitUsd":limit,"outageResetMs":1_800_000_000_000_i64})
    };
    for limit in [0, 3] {
        let notice = item("share_daily_down", part("studio", limit));
        let (_, _, mail) = render_email(&notice, "https://router.example");
        let (_, message) = render(&notice, "https://router.example");
        for text in [mail, message] {
            assert!(text.contains("studio 卖家账号的限额用完") && text.contains("UTC 恢复"));
            assert!(text.contains("official limit") && !text.contains("offline"));
            assert!(text.contains(if limit == 0 {
                "打开按量继续，程序不停"
            } else {
                "今天最多 $3"
            }));
            assert!(text.contains("?view=mine&daily=s%2F1&adjust=overflow"));
        }
    }
    let copy = localized_copy(
        "share_daily_down",
        &json!({"role":"buyer","items":[part("one",3),part("two",0)]}),
    )
    .unwrap();
    assert!(copy.title_zh.contains("预计") && copy.title_en.contains("UTC"));
    assert!(copy.zh.contains("one · 已自动按量继续") && copy.zh.contains("two · 打开按量继续"));
}

#[test]
fn daily_groups_share_the_same_bilingual_summary_and_list_links() {
    let day = DateTime::parse_from_rfc3339("2026-12-27T00:00:00Z")
        .unwrap()
        .timestamp()
        / 86400;
    let parts = (1..=6)
        .map(|i| {
            json!({"share":format!("studio-{i}"),"reason":"offline",
        "downMs":i*600_000,"amountUnits":"1468800"})
        })
        .collect::<Vec<_>>();
    for (kind, title) in [
        ("share_daily_down", "6 个 Share 停服：卖家的 Client 离线"),
        ("share_daily_back", "6 个 Share 又能用了"),
        ("share_daily_refunded", "12月27日中断退款 $1.02，已回到余额"),
    ] {
        let mut payload = json!({"role":"buyer","items":parts});
        if kind == "share_daily_refunded" {
            payload["day"] = json!(day);
            payload["amountUnits"] = json!("8812800");
        }
        let notice = item(kind, payload);
        assert!(purpose(&notice).is_some());
        let copy = localized_copy(kind, &notice.payload).unwrap();
        assert_eq!(copy.title_zh, title);
        let (_, html, mail) = render_email(&notice, "https://router.example");
        let (_, telegram) = render(&notice, "https://router.example");
        for text in [&mail, &telegram] {
            for field in [&copy.title_zh, &copy.title_en, &copy.zh, &copy.en] {
                assert!(text.contains(field));
            }
            assert!(
                text.contains("studio-5")
                    && text.contains("等 6 个")
                    && text.contains("and 1 more")
            );
            assert!(!text.contains("studio-6") && !text.contains("daily="));
            assert!(text.contains("/share-market/?view=mine"));
            if kind == "share_daily_back" {
                assert!(text.contains("最长停了 1 小时") && text.contains("Longest downtime: 1 h"));
            }
            if kind == "share_daily_refunded" {
                assert!(text.contains("studio-1 $0.17") && !text.contains("USD 1.02"));
            }
        }
        assert!(html.contains("overflow-wrap:anywhere"));
    }
    // Shares of one Client recover seconds apart, which is one duration to a reader.
    let same = localized_copy(
        "share_daily_back",
        &json!({"role":"buyer","items":[{"share":"a","downMs":165_000},{"share":"b","downMs":175_000}]}),
    )
    .unwrap();
    assert!(same.zh.contains("。停了 3 分钟") && same.en.contains(". Downtime: 3 min"));
    let seller = item(
        "share_daily_down",
        json!({"role":"provider","items":[
        {"share":"first","reason":"share_offline","affectedBuyers":3},
        {"share":"second","reason":"share_offline","affectedBuyers":1}]}),
    );
    let (_, mail) = render(&seller, "https://router.example");
    assert!(mail.contains("first（3 位买家）") && mail.contains("start the Client"));
    assert!(mail.contains("view=selling") && !mail.contains("focus="));
    assert!(purpose(&item("share_daily_refunded", json!({"amountUnits":"1"}))).is_none());
}

#[test]
fn a_retry_can_shrink_the_outage_list_without_repeating_a_delivered_channel() {
    let c = db();
    let mut notice = task(&c);
    notice.event_kind = "share_daily_down".into();
    let prepare = |channel: &str, ids: Value, at: &str| {
        let mut e = envelope();
        e["outageIds"] = ids;
        prepare_tx(
            &c,
            &notice,
            channel,
            "share_daily_outage_notice",
            e,
            true,
            at,
        )
        .unwrap()
    };
    let mail = sending(prepare("email", json!(["a", "b"]), AT));
    let tg = sending(prepare("telegram", json!(["a", "b"]), AT));
    finish_attempt_tx(&c, &mail, &Ok("sent".into()), AT).unwrap();
    finish_attempt_tx(&c, &tg, &Err(failure("busy", true, None)), AT).unwrap();
    let later = "2026-10-25T12:05:00+00:00";
    assert!(matches!(prepare("email",json!(["b"]),later),Prepared::Done(s) if s=="sent"));
    let retry = sending(prepare("telegram", json!(["b"]), later));
    assert_eq!(retry.envelope["outageIds"], json!(["b"]));
}

#[test]
fn seller_receipts_share_the_bells_bilingual_examples_on_both_channels() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../frontend/lib/seller-notices.test.json")).unwrap();
    for case in cases {
        let event = case["eventKind"].as_str().unwrap();
        let mut notice = item(event, case["payload"].clone());
        notice.payload["notificationObjectId"] = case["objectId"].clone();
        notice.payload["buyerEmail"] = json!("private@example.test");
        notice.payload["buyerName"] = json!("PRIVATE_NAME");
        assert!(!kind(event).unwrap().mandatory);
        assert_eq!(purpose(&notice), Some(event));
        let copy = localized_copy(event, &notice.payload).unwrap();
        assert_eq!(json!([copy.title_zh, copy.zh]), case["zh"]);
        assert_eq!(json!([copy.title_en, copy.en]), case["en"]);
        let (_, telegram) = render(&notice, "https://router.example");
        let (subject, html, mail) = render_email(&notice, "https://router.example");
        assert!(has_both(&subject) && has_both(&html) && has_both(&mail));
        let zh = copy
            .zh
            .replace("US$", "$")
            .replace("1月27日", "2027-01-27 12:00 UTC")
            .replace("1月3日", "2027-01-03 00:00 UTC")
            .replace("12月30日", "2026-12-30 00:00 UTC");
        let en = copy
            .en
            .replace("Jan 27", "2027-01-27 12:00 UTC")
            .replace("Jan 3", "2027-01-03 00:00 UTC")
            .replace("Dec 30", "2026-12-30 00:00 UTC");
        assert!(subject.contains(&copy.title_en) && mail.contains(&en));
        assert!(telegram.contains(&zh) && telegram.contains(&en));
        for body in [&mail, &telegram] {
            assert!(body.contains(case["href"].as_str().unwrap()));
        }
        for body in [&telegram, &subject, &html, &mail] {
            assert!(!body.contains("private@example.test") && !body.contains("PRIVATE_NAME"));
        }
    }
}

#[test]
fn only_an_active_lease_can_still_announce_a_rental() {
    let c = crate::test_support::database().unwrap();
    crate::test_support::online_listing(&c, "host", "user", "seller@example.org");
    crate::test_support::online_lease(&c, "lease", "host", "user", "tenant", AT);
    let sale = item(
        "market_sold",
        json!({"market":"client","notificationObjectId":"lease"}),
    );
    assert!(notice_current_tx(&c, &sale, AT).unwrap());
    c.execute(
        "UPDATE online_client_leases SET state='ending' WHERE id='lease'",
        [],
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &sale, AT).unwrap());
    let token = item(
        "market_sold",
        json!({"market":"token","share":"星光","model":"型号","netUnits":"1"}),
    );
    assert!(notice_current_tx(&c, &token, AT).unwrap());
    let (subject, html, mail) = render_email(&token, "https://router.example");
    assert!(has_both(&subject) && has_both(&html) && has_both(&mail));
    assert!(notice_current_tx(&c, &item("seller_income_week", json!({})), AT).unwrap());
}

#[test]
fn expiry_reminders_only_render_the_sellers_share_and_link_to_selling() {
    let end = DateTime::parse_from_rfc3339("2027-01-24T06:30:00Z")
        .unwrap()
        .timestamp_millis();
    for pending in [false, true] {
        let notice = item(
            "token_source_expiring",
            json!({
                "share":"studio-pro","expiresMs":end,"lastDay":pending,"pending":pending,
                "notificationObjectId":"s/1","actor":"secret-admin","privateNote":"secret-note",
                "manualEvidence":{"astra":"secret-proof"},"other":"another-share","href":"https://evil.test"
            }),
        );
        assert!(!kind(&notice.event_kind).unwrap().mandatory);
        assert_eq!(purpose(&notice), Some("token_listing_notice"));
        let dashboard = "https://router.example";
        let (subject, html, mail) = render_email(&notice, dashboard);
        let (_, telegram) = render(&notice, dashboard);
        let copy = market_copy::notice(&notice, dashboard).unwrap();
        assert_eq!(
            copy.url.as_deref(),
            Some("https://router.example/token-market/?view=selling")
        );
        assert!(has_both(&subject));
        for text in [&mail, &telegram, &html, &copy.intro] {
            assert!(has_both(text) && text.contains("studio-pro"));
            for private in ["secret-", "another-share", "evil.test", "s/1"] {
                assert!(!text.contains(private));
            }
            if pending {
                assert!(text.contains("站长还没处理") && text.contains("site admin"));
            } else {
                assert!(text.matches("2027-01-24 06:30 UTC").count() >= 2);
            }
        }
        for text in [mail, telegram, html] {
            assert!(text.contains("/token-market/?view=selling") && !text.contains("share="));
        }
    }
}

#[test]
fn listing_notices_are_optional_and_only_link_to_the_sellers_share() {
    for (kind_name, reason) in [
        ("token_listing_stopped", "usage_rejected"),
        ("token_listing_resumed", "ready"),
    ] {
        let notice = item(
            kind_name,
            json!({
                "notificationObjectId":"s/1", "share":"studio-pro", "reason":reason,
                "email":"secret@example.org", "note":"private", "href":"https://evil.test"
            }),
        );
        assert!(!kind(kind_name).unwrap().mandatory);
        assert_eq!(purpose(&notice), Some("token_listing_notice"));
        let (_, html, mail) = render_email(&notice, "https://router.example");
        let (_, telegram) = render(&notice, "https://router.example");
        for body in [&mail, &telegram] {
            assert!(body.contains("studio-pro"));
            assert!(body.contains("/token-market/?view=selling&share=s%2F1"));
        }
        for body in [&mail, &telegram, &html] {
            assert!(!body.contains("secret@example.org") && !body.contains("evil.test"));
        }
        assert!(html.contains("View listings"));
        assert!(telegram.contains(if reason == "ready" {
            "已恢复接单"
        } else {
            "该单未向买家收费"
        }));
    }
}

#[test]
fn client_ai_notice_tracks_one_lease_and_one_confirmed_outage() {
    let conn = crate::test_support::database().unwrap();
    crate::test_support::online_listing(&conn, "host", "owner", "owner@example.org");
    crate::test_support::online_lease(&conn, "lease", "host", "owner", "user", AT);
    let at = DateTime::parse_from_rfc3339(AT).unwrap().timestamp();
    let since = at - 3600;
    let mut notice = item(
        "client_ai_unreachable",
        json!({
            "notificationObjectId":"lease","clientLabel":"my-client","services":"Claude"
        }),
    );
    notice.payload["notificationTime"] =
        json!(DateTime::from_timestamp(since, 0).unwrap().to_rfc3339());
    let update = |state: &str, start: i64, checked: i64| {
        let check =
            json!({"aiReach":{"claude":{"state":state,"blockedSince":start,"checkedAt":checked}}});
        conn.execute(
            "UPDATE online_client_listings SET check_json=?1 WHERE installation_id='host'",
            params![check.to_string()],
        )
        .unwrap();
    };
    assert!(!notice_current_tx(&conn, &notice, AT).unwrap());
    update("blocked", since, at);
    assert!(notice_current_tx(&conn, &notice, AT).unwrap());
    assert_eq!(purpose(&notice), Some("client_ai_unreachable"));
    let (_, html, text) = render_email(&notice, "https://router.example");
    let link = "https://router.example/client-market/?view=catalog&scope=mine&recordId=lease";
    assert!(has_both(&html) && html.contains("Manage rental"));
    assert!(text.contains(link) && text.contains("Claude") && text.contains("my-client"));
    let (_, body) = render(&notice, "https://router.example");
    assert!(body.contains(link) && body.contains("拒绝") && body.contains("Claude"));
    update("ok", since, at);
    assert!(!notice_current_tx(&conn, &notice, AT).unwrap());
    update("blocked", at, at);
    assert!(!notice_current_tx(&conn, &notice, AT).unwrap());
    let later = DateTime::from_timestamp(at + 86_401, 0)
        .unwrap()
        .to_rfc3339();
    update("blocked", since, at);
    assert!(!notice_current_tx(&conn, &notice, &later).unwrap());
    notice.recipient_user_id = "other".into();
    assert!(!notice_current_tx(&conn, &notice, AT).unwrap());
    notice.recipient_user_id = "user".into();
    conn.execute(
        "UPDATE online_client_leases SET cutoff_at=?1 WHERE id='lease'",
        params![at],
    )
    .unwrap();
    assert!(!notice_current_tx(&conn, &notice, AT).unwrap());
}

#[test]
fn quota_notice_links_to_opt_in_or_reports_the_authorized_limit() {
    let mut notice = item(
        "share_daily_quota_used",
        json!({"subscriptionId":"sds_1","role":"buyer","overflowLimitUsd":0}),
    );
    let host = "https://router.example";
    assert!(
        render_email(&notice, host)
            .2
            .contains("daily=sds_1&adjust=overflow")
    );
    assert!(render(&notice, host).1.contains("adjust=overflow"));
    notice.payload["overflowLimitUsd"] = json!(5);
    assert!(has_both(&render_email(&notice, host).2));
    assert!(
        render(&notice, host)
            .1
            .contains("已自动按量继续，今天最多 $5")
    );
    for text in [render_email(&notice, host).2, render(&notice, host).1] {
        assert!(text.contains("up to $5 today"));
        assert!(!text.contains("adjust=") && !text.contains("requests are being refused"));
    }
}

#[test]
fn daily_quota_alerts_open_the_subscription_ready_to_adjust() {
    for (kind, title) in [
        ("share_daily_quota_low", "Daily quota is running low"),
        ("share_daily_quota_used", "Daily quota is used up"),
    ] {
        let item = item(
            kind,
            json!({
                "share":"demo-share","subscriptionId":"sds_1","role":"buyer","canAdd":true,
                "day":20818,"dailyUsd":30,"usedPicos":"24000000000000","resetsAtMs":1792972800000i64,
            }),
        );
        assert_eq!(purpose(&item), Some("share_daily_quota_notice"));
        let (subject, html, text) = render_email(&item, "https://router.example");
        let link = "https://router.example/share-market/?view=mine&daily=sds_1&adjust=1";
        assert!(has_both(&subject) && has_both(&html) && has_both(&text));
        assert!(text.contains(link), "{text}");
        assert!(html.contains(title) && html.contains("demo-share"));
        assert!(text.contains("Daily quota: $30") && text.contains("Used today: $24.00"));
        assert!(text.contains("Requests resume: 2026-10-26 00:00 UTC"));
        assert!(html.contains("Review quota"));
        assert!(!html.contains("View wallet"));
    }
}

#[test]
fn client_expiry_links_and_warnings_are_bilingual_and_scoped_to_the_rental() {
    let host = "https://router.example";
    assert!(kind("client_lease_expiring").unwrap().mandatory);
    for (term, zh, en, renew) in [
        ("monthly", "自动续租已关闭", "Auto-renewal is off", true),
        ("free", "免费期", "free term", false),
        ("trial", "试用", "trial", true),
        ("reclaim", "卖家", "seller", false),
    ] {
        let i = item(
            "client_lease_expiring",
            json!({"leaseId":"a/b","clientLabel":"my-host","endsAt":1792886400,"term":term}),
        );
        assert_eq!(purpose(&i), Some("client_lease_expiring"));
        let (_, html, mail) = render_email(&i, host);
        for text in [mail, html, render(&i, host).1] {
            for expected in [
                zh,
                en,
                "my-host",
                "UTC",
                "都会删除",
                "API keys",
                "recordId=lease%3Aa%2Fb",
                "leaseAction=backup",
                "下载备份",
            ] {
                assert!(text.contains(expected), "{term}: {expected}");
            }
            assert_eq!(text.contains("leaseAction=renew"), renew);
        }
    }
    let i = item(
        "renewal_upcoming_shortfall",
        json!({"leaseId":"lease","clientLabel":"box","amountMinor":320,"renewsAt":AT}),
    );
    assert_eq!(purpose(&i), Some("client_renewal_shortfall"));
    for text in [render_email(&i, host).2, render(&i, host).1] {
        assert!(text.contains("24 小时内没有充值") && text.contains("$3.20"));
        assert!(text.contains("within 24 hours") && text.contains("recordId=lease%3Alease"));
    }
    for (kind, zh, en) in [
        (
            "renewal_upcoming_shortfall",
            "首月还差",
            "reclaimed immediately",
        ),
        (
            "contract_suspended",
            "续租没有成功，已停用",
            "could not be renewed",
        ),
        (
            "contract_terminating_soon",
            "现在充值还能恢复",
            "Top up now to keep it",
        ),
        ("contract_resumed", "已续租，可以继续使用", "ready to use"),
    ] {
        let i = item(
            kind,
            json!({"leaseId":"lease","clientLabel":"小王的机器","trialWindow":"short","amountMinor":320,"renewsAt":AT,"terminatesAt":AT}),
        );
        for text in [render_email(&i, host).2, render(&i, host).1] {
            for expected in [zh, en, "小王的机器", "recordId=lease%3Alease"] {
                assert!(text.contains(expected), "{kind} {expected}");
            }
        }
    }
    let share = item(
        "renewal_upcoming_shortfall",
        json!({"amountMinor":320,"renewsAt":AT}),
    );
    assert_eq!(purpose(&share), Some("funding_summary"));
    assert!(!render_email(&share, host).2.contains("reclaimed"));
}

#[test]
fn client_termination_reports_actual_returns_only_and_does_not_assume_offline_cleanup() {
    let host = "https://router.example";
    for (reason, zh, en) in [
        ("workspace_expired", "到期未续", "expired"),
        (
            "client_unreachable",
            "机器一直连不上，租约已结束。",
            "stayed offline",
        ),
        ("insufficient_funds", "余额不足", "balance"),
        ("voluntary", "你已退租", "You ended"),
        ("provider_reclaim", "卖家已收回", "seller reclaimed"),
        ("trial_completed", "试用期已结束", "trial ended"),
    ] {
        let mut i = item(
            "client_termination_settled",
            json!({"leaseId":"l","clientReference":"my-host",
            "role":"buyer","reason":reason,"deleted":true,"walletReturnUnits":"0","amountUnits":"0"}),
        );
        for text in [render_email(&i, host).2, render(&i, host).1] {
            assert!(text.contains(zh) && text.contains(en) && text.contains("数据已删除"));
            assert!(text.contains("再租一台") && text.contains("view=catalog&scope=all"));
            assert!(!text.contains('$') && !text.contains("suspended"));
        }
        i.payload["walletReturnUnits"] = json!("388800");
        i.payload["compensationUnits"] = json!("17280000");
        i.payload["deleted"] = json!(false);
        let text = render_email(&i, host).2;
        assert!(text.contains("已退回钱包 $0.045") && text.contains("尚未确认"));
        assert!(text.contains("补偿 $2.00") && text.contains("seller received $2.00"));
    }
}

#[test]
fn financial_receipts_stay_bilingual_without_a_service_snapshot() {
    for event in KINDS
        .iter()
        .map(|entry| entry.kind)
        // These are not receipts and have their own subject and content tests.
        .filter(|event| {
            !matches!(
                *event,
                "email_check" | "owner_alert" | "login_password_changed" | "login_new_device"
            )
        })
        .chain(["refund_status"])
    {
        let mut item = item(
            event,
            json!({"amountMinor":1234,"feeMinor":66,"payMinor":1300,"orderId":"order",
            "status":"内部原始状态","note":"中文私密备注","description":"SECRET_CONTACT","code":"SECRET_CODE",
            "reason":"中文详情","recipientEmail":"other@example.test","senderEmail":"sender@example.test",
            "notificationTime":"2026-10-25T12:00:00Z","rateBps":1025,"effectiveAt":"2026-11-01T00:00:00Z"}),
        );
        if event == "topup_reversed" {
            item.payload["channel"] = json!("dujiaopay");
            item.payload["reference"] = json!("refund-1");
            item.payload["fromWalletMinor"] = json!(1234);
            item.payload["remainingCreditMinor"] = json!(0);
        }
        let (subject, html, text) = render_email(&item, "https://router.example");
        for output in [&subject, &html, &text] {
            assert!(has_both(output), "{event}");
            for secret in [
                "内部原始状态",
                "中文私密备注",
                "SECRET_CONTACT",
                "SECRET_CODE",
            ] {
                assert!(!output.contains(secret));
            }
        }
        assert!(subject.starts_with("TokenSwitch: "));
        assert!(html.contains("<html lang=\"en\">"));
        assert!(html.contains("x-apple-disable-message-reformatting"));
        assert!(html.matches("max-width:560px").count() >= 3);
        // Keep checking every receipt path that previously carried these facts.
        if !matches!(
            event,
            "market_access_requested"
                | "market_access_approved"
                | "market_access_rejected"
                | "market_alert_matched"
                | "voucher_order_updated"
                | "voucher_card_redeemed"
                | "voucher_seller_changed"
                | "market_sold"
                | "seller_income_week"
                | "token_offer_changed"
                | "token_source_expiring"
                | "token_listing_stopped"
                | "token_listing_resumed"
                | "token_source_verified"
                | "token_source_declined"
                | "token_balance_low"
                | "token_balance_out"
                | "token_key_limit_low"
                | "token_key_limit_used"
                | "share_daily_quota_low"
                | "share_daily_quota_used"
                | "client_ai_unreachable"
                | "client_termination_settled"
                | "client_termination_claim"
                | "share_account_low"
                | "share_account_used_up"
        ) {
            assert!(text.contains("USD 12.34"), "{event}");
            assert!(text.contains("Maintenance fee: USD 0.66"));
            assert!(text.contains("Payment total: USD 13.00"));
        }
        assert!(!html.contains("If this email was unexpected, no action is required"));
    }
}
#[test]
fn market_alert_email_keeps_readable_criteria_in_both_languages() {
    for (market, criteria) in [
        ("token", json!({"model": "模型-π"})),
        (
            "share",
            json!({"whole": false, "dailyUsd": 30, "provider": "供应商"}),
        ),
        ("client", json!({"country": "日本"})),
    ] {
        let item = item(
            "market_alert_matched",
            json!({
                "market": market,
                "alertId": "mal_x",
                "criteria": criteria,
                "link": "/",
            }),
        );
        let (subject, html, text) = render_email(&item, "https://router.example");
        for output in [&subject, &html, &text] {
            assert!(has_both(output), "{market}: {output}");
        }
        assert!(text.contains(match market {
            "token" => "模型-π",
            "share" => "供应商",
            _ => "日本",
        }));
        assert!(text.contains("None. First come, first served."), "{text}");
        assert!(html.contains("See what is available") && !html.contains("View wallet"));
    }
    let item = item(
        "market_alert_matched",
        json!({"market":"token","alertId":"mal_x","criteria":{"model":"claude-sonnet"},"link":"/"}),
    );
    let (_, _, text) = render_email(&item, "https://router.example");
    assert!(text.contains("Model claude-sonnet"), "{text}");
}

#[test]
fn share_access_email_keeps_the_request_anchor() {
    let link = "/account/provider-settings/?tab=access#access-request-r1";
    let request = item(
        "market_access_requested",
        json!({"productKind":"share","link":link}),
    );
    let (_, _, text) = render_email(&request, "https://router.example/");
    assert!(text.contains(&format!("https://router.example{link}")));
}

#[test]
fn market_access_emails_are_bilingual_actionable_and_never_leak_free_text() {
    for (kind, event) in [
        ("market_access_requested", "requested"),
        ("market_access_approved", "approved"),
        ("market_access_rejected", "rejected"),
    ] {
        let i = item(
            kind,
            json!({
                "requestId":"mar_1","productKind":"client_host","pricingKind":"paid",
                "targetKind":"client_host","targetId":"host/1?x=2","targetLabel":"seller-client",
                "buyerEmail":"buyer@example.test","supplierEmail":"seller@example.test",
                "cyclePriceMinor":1200,"reason":"中文私密原因 SECRET_CONTACT",
                "link": if event == "requested" { "/client-market/?view=selling" } else { "/client-market/?focus=host%2F1%3Fx%3D2" },
                "url":"https://untrusted.example/phish",
            }),
        );
        assert_eq!(purpose(&i), Some("market_access"));
        let (subject, html, text) = render_email(&i, "https://router.example/settings/?stale=1");
        for output in [&subject, &html, &text] {
            assert!(has_both(output), "{kind}: {output}");
            if event == "rejected" && output != &subject {
                assert!(output.contains("中文私密原因 SECRET_CONTACT"));
            } else {
                assert!(!output.contains("中文") && !output.contains("SECRET_CONTACT"));
            }
            assert!(!output.contains("untrusted.example") && !output.contains("stale=1"));
        }
        assert!(text.contains("Client"), "{text}");
        assert!(text.contains("Price per month: $12.00"), "{text}");
        let wanted = if event == "requested" {
            "https://router.example/client-market/?view=selling"
        } else {
            "https://router.example/client-market/?focus=host%2F1%3Fx%3D2"
        };
        assert!(text.contains(wanted), "{text}");
    }
}

#[test]
fn mail_has_escaped_structured_facts_safe_links_and_honest_receipt_instructions() {
    let i = item(
        "wallet_transfer_sent",
        json!({"amountUnits":"8640001","recipientEmail":"<img onerror='oops'>","transferId":"transfer-1"}),
    );
    let (_, html, text) = render_email(&i, "https://router.example");
    assert!(html.contains("&lt;img onerror=&#39;oops&#39;&gt;"));
    assert!(!html.contains("<img"));
    assert!(text.contains("USD 1.00"));
    assert!(!text.contains("ledger units"));
    assert!(text.contains("If you did not authorize this transfer"));
    let mut i = item(
        "voucher_order_updated",
        json!({"orderId":"o&x=1","status":"paid","action":"paid","role":"seller","payMinor":7000,"currency":"CNY",
            "dueAt":"2026-10-26T20:00:00+08:00"}),
    );
    let (subject, html, text) = render_email(&i, "https://router.example");
    assert!(subject.contains("Buyer says it is paid: check and deliver"));
    assert_eq!(text.matches("CNY 70.00").count(), 1);
    assert!(text.contains("2026-10-26 12:00 UTC"));
    assert!(html.contains("/vouchers/?view=selling&amp;order=o%26x%3D1"));
    let (_, telegram) = render(&i, "https://router.example");
    for part in [
        "买家已付款，请核对后交卡",
        "超过 1 小时没处理会暂停接新单",
        "订单金额 / Payment total: CNY 70.00",
        "截止时间 / Deadline: 2026-10-26 12:00 UTC",
        "Buyer says it is paid: check and deliver",
        "Check your account for the order total",
        "the order goes into dispute at the deadline",
        "/vouchers/?view=selling&order=o%26x%3D1",
    ] {
        assert!(telegram.contains(part), "{part}");
    }
    i.payload["role"] = json!("handler");
    let (_, html, _) = render_email(&i, "https://router.example");
    assert!(html.contains("/operations/?section=finance&amp;view=vouchers&amp;voucherOrder="));
    let seller = item("voucher_seller_changed", json!({"suspended":true}));
    let (subject, _, text) = render_email(&seller, "https://router.example");
    assert!(subject.contains("Voucher selling suspended"));
    assert!(text.contains("/vouchers/?view=selling"));
    for bad in ["javascript:alert(1)", "https://user:pass@router.example/"] {
        assert!(!render_email(&i, bad).1.contains("href="));
    }
}
#[test]
fn integer_amounts_preserve_useful_precision_without_raw_ledger_units() {
    for (units, expected) in [
        ("0", "USD 0.00"),
        ("1", "<USD 0.000001"),
        ("8", "<USD 0.000001"),
        ("9", "USD 0.000001"),
        ("43200000", "USD 5.00"),
        ("8726400", "USD 1.01"),
        ("-8640000", "-USD 1.00"),
    ] {
        assert_eq!(
            email::amount(&json!({"amountUnits":units})).unwrap(),
            expected
        );
    }
    assert_eq!(
        email::amount(&json!({"amountMinor":i64::MIN})).unwrap(),
        "-USD 92233720368547758.08"
    );
}
#[test]
fn earnings_credit_explains_voucher_sales_and_links_to_wallet_sell() {
    let notice = item(
        "earnings_converted",
        json!({"conversionId":"credit-1","amountUnits":"8640000"}),
    );
    let dashboard = "https://router.example/";
    let (_, html, text) = render_email(&notice, dashboard);
    let (_, telegram) = render(&notice, dashboard);
    for body in [&html, &text, &telegram] {
        assert!(body.contains("https://router.example/account/wallet/?task=sell"));
        assert!(body.contains("voucher market"));
        assert!(body.contains("Buyers pay you directly"));
        assert!(body.contains("does not offer withdrawals"));
    }
    assert!(telegram.contains("在卡密市场卖给其他用户"));
    assert!(telegram.contains("平台不提供提现"));
    assert!(telegram.contains("USD 1.00") && telegram.contains("credit-1"));
}

#[test]
fn voucher_order_mail_names_each_action_and_uses_bilingual_receipt_facts() {
    let dashboard = "https://router.example";
    for action in [
        "ordered",
        "paid",
        "reminder",
        "delivered",
        "cancelled",
        "expired",
        "disputed",
        "escalated",
        "late",
        "returned",
        "falsePayment",
        "clearRestriction",
        "lateClosed",
        "note",
    ] {
        for role in ["buyer", "seller", "handler"] {
            let i = item(
                "voucher_order_updated",
                json!({
                    "orderId":"o", "action":action, "role":role, "deliveredBy":"seller",
                    "faceMinor":1000, "quantity":2, "currency":"USD", "payMinor":1234,
                    "dueAt":AT, "note":"私人凭证", "instructions":"PRIVATE_ACCOUNT"
                }),
            );
            let (subject, html, text) = render_email(&i, dashboard);
            assert!(
                has_both(&subject) && has_both(&html) && has_both(&text),
                "{action} {role}"
            );
            assert!(
                !subject.contains("Voucher order updated"),
                "{action} {role}"
            );
            assert!(!text.contains("PRIVATE_ACCOUNT") && !text.contains('{'));
            let cta = match (action, role) {
                ("paid" | "reminder" | "late", "seller") => "Check the payment",
                ("delivered", "buyer") => "Redeem now",
                _ => "View order",
            };
            assert!(html.contains(cta) && text.contains(cta));
            if action == "delivered" && role == "buyer" {
                assert!(
                    text.contains("卡密 / Vouchers: 2 x $10")
                        && text.contains("/vouchers/?view=mine&order=o")
                );
            }
            if action == "delivered" && role == "seller" {
                assert!(
                    text.contains("You confirmed receipt of the order total")
                        && text.contains("Payment total: $12.34")
                );
            }
        }
    }
    let mut i = item(
        "voucher_order_updated",
        json!({"action":"delivered","role":"seller",
        "deliveredBy":"handler","payMinor":1234,"currency":"USD"}),
    );
    let (subject, _, text) = render_email(&i, dashboard);
    assert!(subject.contains("vouchers awarded to the buyer"));
    assert!(
        !text.contains("receipt of") && !text.contains("USD 12.34") && !text.contains("$12.34")
    );
    i.payload = json!({"action":"paid","role":"seller"});
    let (subject, _, text) = render_email(&i, dashboard);
    assert!(subject.contains("Buyer says it is paid") && !text.contains('{'));
    i.payload["action"] = json!("unknown");
    assert!(
        render_email(&i, dashboard)
            .0
            .contains("Voucher order updated")
    );
}

#[test]
fn voucher_payment_notices_follow_actual_order_state_before_delivery() {
    let c = crate::test_support::database().unwrap();
    for id in ["user", "seller"] {
        crate::market_finance_auth::test_session(&c, id);
    }
    c.execute("INSERT INTO market_voucher_listings(id,seller,face_minor,currency,price_minor,method,instructions,active,version,created_at)
        VALUES('l','seller',100,'USD',90,'Bank','account',1,1,?1)",params![AT]).unwrap();
    let deadline = "2026-10-25T12:10:00Z";
    let notice = |id: &str, status: &str, action: &str| {
        let seller = action == "reopened";
        let mut n = item(
            "voucher_order_updated",
            json!({"orderId":id,"action":action,"role":if seller {"seller"} else {"buyer"},
            "status":status,"minutes":10,"payMinor":90,"currency":"USD","dueAt":deadline}),
        );
        if seller {
            n.recipient_user_id = "seller".into();
        }
        n
    };
    for state in ["paid", "cancelled", "expired"] {
        c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,created_ip)
            VALUES(?1,'l',1,'seller','user',100,1,90,'USD','Bank','account','awaiting_payment','2026-10-25T11:40:00Z',?2,'ip')",params![state,deadline]).unwrap();
        let warning = notice(state, "awaiting_payment", "paymentReminder");
        assert_eq!(purpose(&warning), Some("voucher_payment_reminder"));
        assert!(notice_current_tx(&c, &warning, AT).unwrap());
        assert!(!notice_current_tx(&c, &warning, deadline).unwrap());
        let (_, _, body) = render_email(&warning, "https://router.example");
        assert!(body.contains("10 min") && body.contains("I have paid"));
        assert!(
            render(&warning, "https://router.example")
                .1
                .contains("10 分钟后作废")
        );
        c.execute("UPDATE market_voucher_orders SET state=?1,paid_at=CASE WHEN ?1='paid' THEN ?2 END WHERE id=?1",params![state,AT]).unwrap();
        assert!(!notice_current_tx(&c, &warning, AT).unwrap());
    }
    let late = notice("expired", "expired", "expired");
    assert_eq!(purpose(&late), Some("voucher_order_expired"));
    assert!(notice_current_tx(&c, &late, deadline).unwrap());
    assert!(!notice_current_tx(&c, &late, "2026-10-26T12:11:00Z").unwrap());
    c.execute(
        "UPDATE market_voucher_orders SET late_state='closed' WHERE id='expired'",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,paid_at,deadline,created_ip,reopened_from)
        VALUES('new','l',1,'seller','user',100,1,90,'USD','Bank','account','paid',?1,?1,?1,'ip','expired')",params![deadline]).unwrap();
    assert!(!notice_current_tx(&c, &late, deadline).unwrap());
    let restored = notice("new", "paid", "reopened");
    assert_eq!(purpose(&restored), Some("voucher_payment_reported"));
    assert!(notice_current_tx(&c, &restored, deadline).unwrap());
    assert!(
        render_email(&restored, "https://router.example")
            .2
            .contains("Check the payment")
    );
    c.execute(
        "UPDATE market_voucher_orders SET state='delivered',delivered_at=?1 WHERE id='new'",
        params![deadline],
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &restored, deadline).unwrap());
}

#[test]
fn voucher_questions_and_appeals_expire_before_external_delivery() {
    let c = crate::test_support::database().unwrap();
    for id in ["user", "seller", "handler"] {
        crate::market_finance_auth::test_session(&c, id);
    }
    c.execute(
        "INSERT INTO market_voucher_dispute_handlers VALUES('handler',1,1,'seller',?1)",
        params![AT],
    )
    .unwrap();
    c.execute("INSERT INTO market_voucher_listings(id,seller,face_minor,currency,price_minor,method,instructions,active,version,created_at)
        VALUES('l','seller',100,'USD',90,'Bank','account',1,1,?1)",params![AT]).unwrap();
    c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,paid_at,created_ip)
        VALUES('o','l',1,'seller','user',100,1,90,'USD','Bank','account','disputed',?1,?1,?1,'ip')",params![AT]).unwrap();
    let question = item(
        "voucher_order_updated",
        json!({"action":"asked","orderId":"o","role":"buyer","status":"disputed"}),
    );
    assert_eq!(purpose(&question), Some("voucher_review"));
    assert!(notice_current_tx(&c, &question, AT).unwrap());
    c.execute(
        "UPDATE market_voucher_orders SET state='returned',version=3 WHERE id='o'",
        [],
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &question, AT).unwrap());
    let mut appeal = item(
        "voucher_order_updated",
        json!({"action":"appealed","orderId":"o","role":"handler","status":"returned","version":3}),
    );
    appeal.recipient_user_id = "handler".into();
    assert_eq!(purpose(&appeal), Some("voucher_review"));
    assert!(!notice_current_tx(&c, &appeal, AT).unwrap());
    c.execute("INSERT INTO market_financial_risk_events VALUES('risk','c2c_false_payment','user','o','{}',?1)",params![AT]).unwrap();
    assert!(notice_current_tx(&c, &appeal, AT).unwrap());
    c.execute(
        "UPDATE market_voucher_orders SET version=4 WHERE id='o'",
        [],
    )
    .unwrap();
    assert!(!notice_current_tx(&c, &appeal, AT).unwrap());
    appeal.payload["version"] = json!(4);
    c.execute("INSERT INTO market_financial_risk_events VALUES('clear','c2c_false_payment_cleared','user','risk','{}',?1)",params![AT]).unwrap();
    assert!(!notice_current_tx(&c, &appeal, AT).unwrap());
    assert!(
        purpose(&item(
            "voucher_order_updated",
            json!({"action":"note","role":"handler"})
        ))
        .is_none()
    );
}

#[test]
fn delivered_order_notices_recheck_reversal_and_restriction_before_sending() {
    let c = crate::test_support::database().unwrap();
    for id in ["user", "seller", "handler"] {
        crate::market_finance_auth::test_session(&c, id);
    }
    c.execute(
        "INSERT INTO market_voucher_dispute_handlers VALUES('handler',1,1,'seller',?1)",
        params![AT],
    )
    .unwrap();
    c.execute("INSERT INTO market_voucher_listings(id,seller,face_minor,currency,price_minor,method,instructions,active,version,created_at)
        VALUES('l','seller',100,'USD',90,'Bank','account',1,1,?1)",params![AT]).unwrap();
    c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,paid_at,delivered_at,created_ip,version)
        VALUES('o','l',1,'seller','user',100,1,90,'USD','Bank','account','delivered',?1,?1,?1,?1,'ip',6)",params![AT]).unwrap();
    let notice = |action: &str, role: &str, version: i64| {
        let mut n = item(
            "voucher_order_updated",
            json!({"orderId":"o","action":action,"role":role,"status":"delivered","version":version}),
        );
        if role != "buyer" {
            n.recipient_user_id = role.into();
        }
        n
    };
    let current = |n: &Claimed| notice_current_tx(&c, n, AT).unwrap();
    let report = notice("reversed", "buyer", 4);
    assert!(!current(&report));
    c.execute("INSERT INTO market_financial_risk_events VALUES('rv','voucher_payment_reversed','user','o','{}',?1)",params![AT]).unwrap();
    let open = [
        report,
        notice("reversed", "handler", 4),
        notice("asked", "buyer", 5),
        notice("note", "seller", 6),
    ];
    for n in &open {
        assert_eq!(purpose(n), Some("voucher_review"));
        assert!(current(n));
    }
    c.execute("INSERT INTO market_financial_risk_events VALUES('end','voucher_reversal_closed','user','rv','{}',?1)",params![AT]).unwrap();
    assert!(open.iter().all(|n| !current(n)));
    c.execute(
        "UPDATE market_voucher_orders SET version=7 WHERE id='o'",
        [],
    )
    .unwrap();
    for action in ["reversalDismissed", "reversalSettled", "reversalConfirmed"] {
        for role in ["buyer", "seller"] {
            let result = notice(action, role, 7);
            assert_eq!(purpose(&result), Some("voucher_decision"));
            assert!(current(&result));
            assert!(!current(&notice(action, role, 6)));
        }
    }
    let appeal = notice("appealed", "handler", 8);
    c.execute(
        "UPDATE market_voucher_orders SET version=8 WHERE id='o'",
        [],
    )
    .unwrap();
    assert!(!current(&appeal));
    c.execute("INSERT INTO market_financial_risk_events VALUES('risk','c2c_false_payment','user','o','{}',?1)",params![AT]).unwrap();
    assert!(current(&appeal));
    c.execute(
        "UPDATE market_voucher_orders SET version=9 WHERE id='o'",
        [],
    )
    .unwrap();
    assert!(!current(&appeal));
    let upheld = notice("upheld", "buyer", 9);
    assert!(current(&upheld));
    c.execute("INSERT INTO market_financial_risk_events VALUES('clear','c2c_false_payment_cleared','user','risk','{}',?1)",params![AT]).unwrap();
    assert!(!current(&upheld));
}

#[test]
fn voucher_overdue_checks_both_recipients_before_each_channel() {
    let c = crate::test_support::database().unwrap();
    for id in ["user", "seller"] {
        crate::market_finance_auth::test_session(&c, id);
    }
    c.execute("INSERT INTO market_voucher_listings(id,seller,face_minor,currency,price_minor,method,instructions,active,version,created_at)
        VALUES('l','seller',100,'USD',90,'Bank','account',1,1,?1)",params![AT]).unwrap();
    for state in ["delivered", "cancelled", "disputed"] {
        c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,paid_at,created_ip)
            VALUES(?1,'l',1,'seller','user',100,1,90,'USD','Bank','PRIVATE','paid',?2,?2,'2026-10-25T10:00:00Z','ip')",params![state,AT]).unwrap();
        let buyer = item(
            "voucher_order_updated",
            json!({"orderId":state,"action":"overdue","role":"buyer","status":"paid","payMinor":90,"currency":"USD","dueAt":"2026-10-26T10:00:00Z","note":"PRIVATE"}),
        );
        let mut seller = buyer.clone();
        seller.recipient_user_id = "seller".into();
        seller.payload["role"] = json!("seller");
        for n in [&buyer, &seller] {
            assert_eq!(purpose(n), Some("voucher_order_overdue"));
            assert!(notice_current_tx(&c, n, AT).unwrap());
            let (_, _, mail) = render_email(n, "https://router.example");
            let (_, chat) = render(n, "https://router.example");
            for text in [mail, chat] {
                assert!(text.contains("2026-10-26 10:00 UTC") && !text.contains("PRIVATE"));
                assert_eq!(text.contains("$0.90"), n.payload["role"] == "seller");
            }
        }
        c.execute("UPDATE market_voucher_orders SET state=?1,paid_at=CASE WHEN ?1!='cancelled' THEN paid_at END,
            delivered_at=CASE WHEN ?1='delivered' THEN ?2 END WHERE id=?1",params![state,AT]).unwrap();
        for n in [&buyer, &seller] {
            assert!(!notice_current_tx(&c, n, AT).unwrap());
        }
        if state == "cancelled" {
            seller.payload["action"] = json!("withdrawn");
            seller.payload["status"] = json!("cancelled");
            assert_eq!(purpose(&seller), Some("voucher_payment_withdrawn"));
            assert!(notice_current_tx(&c, &seller, AT).unwrap());
            let (title, body) = render(&seller, "https://router.example");
            assert!(title.contains("买家撤回了付款声明") && body.contains("refund the buyer"));
            assert!(!body.contains("PRIVATE"));
        }
    }
}

#[test]
fn recipient_and_purpose_policy_suppresses_noise_without_erasing_history() {
    for kind in ["topup_closed_unpaid", "earnings_converted", "refund_status"] {
        assert!(purpose(&item(kind, json!({}))).is_none());
    }
    for action in ["ordered", "note", "cancelled"] {
        for role in ["buyer", "seller"] {
            assert!(
                purpose(&item(
                    "voucher_order_updated",
                    json!({"action":action,"role":role})
                ))
                .is_none()
            );
        }
    }
    for (action, role) in [
        ("expired", "seller"),
        ("paymentReminder", "seller"),
        ("reopened", "buyer"),
        ("overdue", "handler"),
        ("withdrawn", "buyer"),
    ] {
        assert!(
            purpose(&item(
                "voucher_order_updated",
                json!({"action":action,"role":role})
            ))
            .is_none()
        );
    }
    assert!(purpose(&item("voucher_seller_changed", json!({"suspended":true}))).is_some());
    assert!(
        purpose(&item(
            "voucher_order_updated",
            json!({"action":"paid","role":"buyer"})
        ))
        .is_none()
    );
    assert_eq!(
        purpose(&item(
            "voucher_order_updated",
            json!({"action":"paid","role":"seller"})
        )),
        Some("voucher_payment_reported")
    );
    for role in ["buyer", "seller"] {
        assert_eq!(
            purpose(&item(
                "voucher_order_updated",
                json!({"action":"delivered","role":role})
            )),
            Some("voucher_delivery")
        );
    }
    let conn = db();
    let first = task(&conn);
    assert_eq!(feed_tx(&conn, "user", None).unwrap().unread, 1);
    let a = sending(prepare_tx(&conn, &first, "email", "receipt", envelope(), true, AT).unwrap());
    finish_attempt_tx(&conn, &a, &Ok("provider-message".into()), AT).unwrap();
    assert_eq!(feed_tx(&conn, "user", None).unwrap().unread, 1);
}
#[test]
fn mandatory_receipts_ignore_historical_preferences_and_optional_alerts_do_not() {
    let conn = db();
    for kind in [
        "topup_credited",
        "topup_review_required",
        "wallet_low_runway",
    ] {
        conn.execute(
            "INSERT INTO market_notification_preferences VALUES('user',?1,0,?2)",
            params![kind, AT],
        )
        .unwrap();
    }
    for kind in ["topup_credited", "topup_review_required"] {
        assert!(
            !recipient_tx(&conn, &item(kind, json!({})))
                .unwrap()
                .opted_out
        );
    }
    assert!(
        recipient_tx(&conn, &item("wallet_low_runway", json!({})))
            .unwrap()
            .opted_out
    );
}
#[test]
fn semantic_dedup_is_per_recipient_channel_and_action_not_mutable_order_version() {
    let conn = db();
    let mut one = task(&conn);
    one.event_kind = "voucher_order_updated".into();
    one.payload = json!({"orderId":"o","action":"paid","role":"seller","notificationEventKey":"voucher:o:paid"});
    let mut other = task(&conn);
    other.payload = json!({"orderId":"o","action":"paid","role":"seller","note":"later","version":12,"notificationEventKey":"voucher:o:paid"});
    assert_eq!(
        semantic_key(&one, "voucher_payment_reported"),
        semantic_key(&other, "voucher_payment_reported")
    );
    let a = sending(
        prepare_tx(
            &conn,
            &one,
            "email",
            "voucher_payment_reported",
            envelope(),
            true,
            AT,
        )
        .unwrap(),
    );
    finish_attempt_tx(&conn, &a, &Ok("message-1".into()), AT).unwrap();
    assert!(
        matches!(prepare_tx(&conn,&other,"email","voucher_payment_reported",envelope(),true,AT).unwrap(),Prepared::Done(s) if s=="sent")
    );
    // Even with the same event key, the reminder must get its own delivery.
    one.payload["action"] = json!("reminder");
    let reminder = purpose(&one).unwrap();
    assert_ne!(
        semantic_key(&one, reminder),
        semantic_key(&other, "voucher_payment_reported")
    );
    sending(prepare_tx(&conn, &one, "email", reminder, envelope(), true, AT).unwrap());
    one.payload["role"] = json!("buyer");
    assert!(purpose(&one).is_none());
    assert!(matches!(
        prepare_tx(
            &conn,
            &other,
            "telegram",
            "voucher_payment_reported",
            envelope(),
            true,
            AT
        )
        .unwrap(),
        Prepared::Send(_)
    ));
}
#[test]
fn channel_retry_keeps_frozen_body_key_and_successful_sibling_result() {
    let conn = db();
    let i = task(&conn);
    let mail = sending(prepare_tx(&conn, &i, "email", "receipt", envelope(), true, AT).unwrap());
    let tg = sending(prepare_tx(&conn, &i, "telegram", "receipt", envelope(), true, AT).unwrap());
    finish_attempt_tx(&conn, &mail, &Ok("resend-123".into()), AT).unwrap();
    let at = DateTime::parse_from_rfc3339("2026-10-25T12:10:00Z")
        .unwrap()
        .with_timezone(&Utc);
    finish_attempt_tx(
        &conn,
        &tg,
        &Err(failure("rate limited", true, Some(at))),
        AT,
    )
    .unwrap();
    assert!(
        matches!(prepare_tx(&conn,&i,"email","receipt",envelope(),true,AT).unwrap(),Prepared::Done(s) if s=="sent")
    );
    assert!(
        matches!(prepare_tx(&conn,&i,"telegram","receipt",envelope(),true,AT).unwrap(),Prepared::Deferred(v) if v==at)
    );
    let mut rerender = envelope();
    rerender["text"] = json!("changed template");
    let retry = sending(
        prepare_tx(
            &conn,
            &i,
            "telegram",
            "receipt",
            rerender,
            true,
            "2026-10-25T12:10:01+00:00",
        )
        .unwrap(),
    );
    assert_eq!(retry.envelope["text"], json!("USD 1.00"));
    assert_eq!(tg.key, retry.key);
    finish_attempt_tx(
        &conn,
        &retry,
        &Ok("telegram-45".into()),
        "2026-10-25T12:10:02+00:00",
    )
    .unwrap();
    let ids: Vec<String> = conn
        .prepare("SELECT provider_message_id FROM market_notification_deliveries ORDER BY channel")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ids, vec!["resend-123", "telegram-45"]);
    assert!(
        conn.execute(
            "UPDATE market_notification_deliveries SET envelope_json='{}'",
            []
        )
        .is_err()
    );
}
#[test]
fn expired_claims_cannot_overwrite_new_attempts_and_ambiguity_has_a_time_bound() {
    let conn = db();
    let i = task(&conn);
    let old = sending(prepare_tx(&conn, &i, "email", "receipt", envelope(), true, AT).unwrap());
    let new = sending(
        prepare_tx(
            &conn,
            &i,
            "email",
            "receipt",
            envelope(),
            true,
            "2026-10-25T12:02:01+00:00",
        )
        .unwrap(),
    );
    assert_eq!(old.key, new.key);
    assert!(!finish_attempt_tx(&conn, &old, &Ok("old".into()), AT).unwrap());
    assert!(finish_attempt_tx(&conn, &new, &Ok("new".into()), AT).unwrap());
    let mut another = task(&conn);
    another.payload["notificationEventKey"] = json!("another-receipt");
    sending(prepare_tx(&conn, &another, "email", "receipt", envelope(), true, AT).unwrap());
    assert!(
        matches!(prepare_tx(&conn,&another,"email","receipt",envelope(),true,"2026-10-26T11:00:01+00:00").unwrap(),Prepared::Done(s) if s=="uncertain")
    );
}
#[test]
fn changed_recipient_or_account_and_unconfigured_channels_never_blindly_resend() {
    let conn = db();
    let i = task(&conn);
    let first = sending(prepare_tx(&conn, &i, "email", "receipt", envelope(), true, AT).unwrap());
    finish_attempt_tx(&conn, &first, &Err(failure("temporary", true, None)), AT).unwrap();
    let mut changed = envelope();
    changed["target"] = json!("different@example.test");
    assert!(
        matches!(prepare_tx(&conn,&i,"email","receipt",changed,true,"2026-10-25T13:00:00+00:00").unwrap(),Prepared::Done(s) if s=="suppressed")
    );
    let mut j = task(&conn);
    j.payload["notificationEventKey"] = json!("new");
    let first = sending(prepare_tx(&conn, &j, "email", "receipt", envelope(), true, AT).unwrap());
    finish_attempt_tx(&conn, &first, &Err(failure("temporary", true, None)), AT).unwrap();
    let mut changed = envelope();
    changed["credentialFingerprint"] = json!("different-merchant");
    assert!(
        matches!(prepare_tx(&conn,&j,"email","receipt",changed,true,"2026-10-25T13:00:00+00:00").unwrap(),Prepared::Done(s) if s=="uncertain")
    );
    j.payload["notificationEventKey"] = json!("no-config");
    assert!(
        matches!(prepare_tx(&conn,&j,"email","receipt",envelope(),false,AT).unwrap(),Prepared::Done(s) if s=="blocked_config")
    );
}
#[test]
fn delivery_is_bounded_and_business_completion_uses_claim_generation() {
    let conn = db();
    let i = task(&conn);
    let mut at = DateTime::parse_from_rfc3339(AT).unwrap();
    for n in 1..=MAX_ATTEMPTS {
        let a = sending(
            prepare_tx(
                &conn,
                &i,
                "email",
                "receipt",
                envelope(),
                true,
                &at.to_rfc3339(),
            )
            .unwrap(),
        );
        assert_eq!(a.attempts, n);
        finish_attempt_tx(
            &conn,
            &a,
            &Err(failure("temporary", true, None)),
            &at.to_rfc3339(),
        )
        .unwrap();
        at += chrono::Duration::hours(3);
    }
    assert!(
        matches!(prepare_tx(&conn,&i,"email","receipt",envelope(),true,&at.to_rfc3339()).unwrap(),Prepared::Done(s) if s=="failed")
    );
    let first = claim_tx(&conn, "one", AT).unwrap().remove(0);
    let second = claim_tx(&conn, "two", "2026-10-25T12:02:01+00:00")
        .unwrap()
        .remove(0);
    finish_tx(&conn, &first, &Ok("email:sent".into()), AT).unwrap();
    assert_eq!(
        conn.query_row("SELECT status FROM market_notification_outbox", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "claimed"
    );
    finish_tx(&conn, &second, &Ok("email:sent".into()), AT).unwrap();
    assert_eq!(
        conn.query_row("SELECT status FROM market_notification_outbox", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "sent"
    );
}
#[test]
fn aggregate_delivery_status_only_records_real_channel_success() {
    for (channels, expected) in [
        ("suppressed", "suppressed"),
        ("superseded", "suppressed"),
        ("email:blocked_config", "suppressed"),
        ("email:failed", "failed"),
        ("email:blocked_config,telegram:uncertain", "failed"),
        ("email:sent,telegram:failed", "sent"),
        ("email:failed,telegram:sent", "sent"),
    ] {
        let conn = db();
        let item = claim_tx(&conn, "worker", AT).unwrap().remove(0);
        finish_tx(&conn, &item, &Ok(channels.into()), AT).unwrap();
        let (status, saved, sent_at): (String, String, Option<String>) = conn
            .query_row(
                "SELECT status,delivered_channels,sent_at FROM market_notification_outbox",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, expected, "{channels}");
        assert_eq!(saved, channels);
        assert_eq!(sent_at.is_some(), expected == "sent");
    }

    // Superseding an unneeded retry never erases an already-sent receipt.
    let conn = db();
    let item = claim_tx(&conn, "worker", AT).unwrap().remove(0);
    let attempt =
        sending(prepare_tx(&conn, &item, "email", "receipt", envelope(), true, AT).unwrap());
    finish_attempt_tx(&conn, &attempt, &Ok("message-1".into()), AT).unwrap();
    finish_tx(&conn, &item, &Ok("superseded".into()), AT).unwrap();
    let (status, channels): (String, String) = conn
        .query_row(
            "SELECT status,delivered_channels FROM market_notification_outbox",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "sent");
    assert_eq!(channels, "superseded,email:sent");
}

#[test]
fn provider_fee_receipt_has_one_rate_and_no_duplicate_language_or_code_instructions() {
    let i = item(
        "commission_policy_changed",
        json!({"rateBps":1025,"effectiveAt":"2026-11-01T00:00:00Z"}),
    );
    let (_, html, text) = render_email(&i, "https://router.example");
    assert_eq!(text.matches("10.25%").count(), 1);
    assert!(html.contains("/account/provider-settings/?tab=income"));
    assert!(text.contains("2026-11-01 00:00 UTC"));
    assert!(!text.contains("account/wallet"));
    assert_eq!(
        delivery::english_sender("中文 <mail@example.test>").as_deref(),
        Some("TokenSwitch <mail@example.test>")
    );
}

#[test]
fn service_warning_includes_an_unambiguous_utc_deadline() {
    let item = item(
        "contract_terminating_soon",
        json!({"contractId":"service", "terminatesAt":"2026-10-26T08:00:00+08:00"}),
    );
    let (_, html, text) = render_email(&item, "https://router.example");
    for body in [html, text, render(&item, "https://router.example").1] {
        assert!(body.contains("2026-10-26 00:00 UTC 前不补足余额，服务就会结束。"));
        assert!(
            body.contains("Top up enough before 2026-10-26 00:00 UTC or the service will end.")
        );
    }
}

#[test]
fn resolved_payment_cases_and_changed_service_states_do_not_send_stale_instructions() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE market_topup_orders(id TEXT,user_id TEXT,status TEXT);
        CREATE TABLE market_completed_topup_evidence(id TEXT);
        CREATE TABLE market_finance_reconciliation_cases(id TEXT,code TEXT,object_kind TEXT,object_id TEXT,status TEXT,detail_code TEXT);
        CREATE TABLE market_platform_contracts(id TEXT,buyer_user_id TEXT,status TEXT,suspended_at TEXT);
        INSERT INTO market_topup_orders VALUES('o','user','review_required');
        INSERT INTO market_finance_reconciliation_cases VALUES('case','topup_verification_failed','topup','o','open','paid_amount_short');
        INSERT INTO market_platform_contracts VALUES('service','user','suspended','2026-10-24T00:00:00Z');").unwrap();
    let mut i = item(
        "topup_review_required",
        json!({"orderId":"o","reviewCaseId":"case"}),
    );
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
    conn.execute(
        "UPDATE market_finance_reconciliation_cases SET status='resolved'",
        [],
    )
    .unwrap();
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    conn.execute("UPDATE market_topup_orders SET status='credited'", [])
        .unwrap();
    conn.execute(
        "INSERT INTO market_completed_topup_evidence VALUES('o')",
        [],
    )
    .unwrap();
    i.event_kind = "topup_credited".into();
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
    i.recipient_user_id = "another-user".into();
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    i = item("contract_suspended", json!({"contractId":"service"}));
    i.payload["notificationEventKey"] = json!("contract_suspended:service:2026-10-24T00:00:00Z");
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
    // Still suspended is not enough: this notice must belong to the current
    // uninterrupted suspension, not an old episode or a retry timestamp.
    i.payload["notificationEventKey"] = json!("contract_suspended:service:2026-10-24T00:00:05Z");
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    i.payload["notificationEventKey"] = json!("contract_suspended:service:2026-10-24T00:00:00Z");
    i.payload["suspensionStartedAt"] = json!("2026-10-23T00:00:00Z");
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    i.payload["suspensionStartedAt"] = Value::Null;
    i.event_kind = "contract_terminating_soon".into();
    i.payload["notificationEventKey"] =
        json!("contract_terminating_soon:service:2026-10-24T00:00:00Z");
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
    conn.execute(
        "UPDATE market_platform_contracts SET suspended_at='2026-10-25T00:00:00Z'",
        [],
    )
    .unwrap();
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    conn.execute("UPDATE market_platform_contracts SET status='active'", [])
        .unwrap();
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    i.event_kind = "contract_resumed".into();
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
    conn.execute("UPDATE market_platform_contracts SET status='ended'", [])
        .unwrap();
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    i.event_kind = "contract_terminated".into();
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
}

#[test]
fn pause_delivery_identity_is_stable_and_reuses_the_historical_provider_key() {
    let conn = db();
    let mut first = task(&conn);
    first.event_kind = "contract_suspended".into();
    first.payload = json!({
        "contractId":"service", "suspensionStartedAt":AT,
        "notificationTime":AT,
        "notificationEventKey":format!("contract_suspended:service:{AT}")
    });
    let mut legacy = task(&conn);
    legacy.event_kind = first.event_kind.clone();
    legacy.payload = first.payload.clone();
    legacy
        .payload
        .as_object_mut()
        .unwrap()
        .remove("suspensionStartedAt");
    assert_eq!(
        semantic_key(&first, "service_paused"),
        semantic_key(&legacy, "service_paused")
    );
    let a = sending(
        prepare_tx(
            &conn,
            &legacy,
            "email",
            "service_paused",
            envelope(),
            true,
            AT,
        )
        .unwrap(),
    );
    finish_attempt_tx(&conn, &a, &Ok("pause-receipt".into()), AT).unwrap();
    first.payload["notificationTime"] = json!("2026-10-25T12:05:00+00:00");
    first.payload["notificationEventKey"] = json!("changed-by-a-retry");
    assert!(matches!(
        prepare_tx(&conn, &first, "email", "service_paused", envelope(), true, AT).unwrap(),
        Prepared::Done(status) if status == "sent"
    ));
    assert_eq!(
        conn.query_row(
            "SELECT idempotency_key FROM market_notification_deliveries",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        a.key
    );
    first.payload["suspensionStartedAt"] = json!("2026-10-26T12:00:00+00:00");
    assert_ne!(
        semantic_key(&first, "service_paused"),
        semantic_key(&legacy, "service_paused")
    );
}

#[test]
fn obsolete_channel_cleanup_preserves_sent_receipts_and_live_or_uncertain_attempts() {
    let conn = db();
    let notice = task(&conn);
    let mut live = None;
    for (purpose, finish) in [
        ("sent", true),
        ("queued", false),
        ("unattempted", false),
        ("live", false),
        ("expired", false),
    ] {
        if purpose == "unattempted" {
            assert!(
                matches!(prepare_tx(&conn,&notice,"email",purpose,envelope(),false,AT).unwrap(),Prepared::Done(s) if s=="blocked_config")
            );
            continue;
        }
        let a =
            sending(prepare_tx(&conn, &notice, "email", purpose, envelope(), true, AT).unwrap());
        if finish {
            finish_attempt_tx(&conn, &a, &Ok("known-receipt".into()), AT).unwrap();
        } else if purpose == "queued" {
            finish_attempt_tx(&conn, &a, &Err(failure("response lost", true, None)), AT).unwrap();
        } else if purpose == "expired" {
            conn.execute(
                "UPDATE market_notification_deliveries SET claim_expires_at=?2 WHERE id=?1",
                params![a.id, AT],
            )
            .unwrap();
        } else if purpose == "live" {
            live = Some(a);
        }
    }
    assert_eq!(
        policy::suppress_obsolete_deliveries_tx(&conn, &notice, AT).unwrap(),
        Some(
            DateTime::parse_from_rfc3339(AT)
                .unwrap()
                .with_timezone(&Utc)
                + chrono::Duration::seconds(CLAIM_SECS)
        ),
    );
    for (purpose, expected) in [
        ("sent", "sent"),
        ("queued", "uncertain"),
        ("unattempted", "suppressed"),
        ("live", "claimed"),
        ("expired", "uncertain"),
    ] {
        assert_eq!(
            conn.query_row(
                "SELECT status FROM market_notification_deliveries WHERE purpose=?1",
                params![purpose],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            expected
        );
    }
    finish_attempt_tx(&conn, &live.unwrap(), &Ok("late-receipt".into()), AT).unwrap();
    assert!(
        policy::suppress_obsolete_deliveries_tx(&conn, &notice, AT)
            .unwrap()
            .is_none()
    );
    conn.execute(
        "UPDATE market_notification_outbox SET status='claimed',attempts=1",
        [],
    )
    .unwrap();
    finish_tx(&conn, &notice, &Ok("superseded".into()), AT).unwrap();
    assert_eq!(
        conn.query_row("SELECT status FROM market_notification_outbox", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "sent"
    );
}

#[test]
fn grouped_funding_reminders_recheck_current_wallet_and_current_contracts() {
    use crate::market_platform_contracts::{
        BillingModel, PrepareContract, activate_contract_tx, prepare_contract_tx,
    };
    let conn = db();
    let start = "2026-09-27T12:00:00+00:00";
    crate::market_wallet::credit_verified_topup_tx(
        &conn, "user", "initial", 2000, "receipt", start,
    )
    .unwrap();
    for (product, quote) in [("one", "q1"), ("two", "q2")] {
        let id = prepare_contract_tx(
            &conn,
            &PrepareContract {
                trial_only: false,
                product_kind: "share",
                product_ref: product,
                trial_scope_ref: product,
                quote_id: quote,
                buyer_user_id: "user",
                provider_user_id: "provider",
                offer_revision: 1,
                billing_model: BillingModel::CalendarMonth,
                price_minor: 1000,
                auto_renew: true,
                trial_seconds: 0,
                trial_allowance_seconds: 0,
            },
            start,
        )
        .unwrap();
        activate_contract_tx(&conn, &id, start, start).unwrap();
    }
    let at = DateTime::parse_from_rfc3339(AT)
        .unwrap()
        .with_timezone(&Utc);
    crate::market_platform_contracts::queue_funding_reminders_tx(&conn, at).unwrap();
    let rows = {
        let mut s=conn.prepare("SELECT id,payload_json FROM market_notification_outbox WHERE event_kind='renewal_upcoming_shortfall' ORDER BY id").unwrap();
        s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(rows.len(), 2);
    let mut i = item(
        "renewal_upcoming_shortfall",
        serde_json::from_str(&rows[0].1).unwrap(),
    );
    i.id = rows[0].0.clone();
    assert!(notice_current_tx(&conn, &i, AT).unwrap());
    assert_eq!(
        policy::related_count_tx(&conn, &i, "funding_summary", AT).unwrap(),
        2
    );
    let other = item(
        "renewal_upcoming_shortfall",
        serde_json::from_str(&rows[1].1).unwrap(),
    );
    assert_eq!(
        semantic_key(&i, "funding_summary"),
        semantic_key(&other, "funding_summary")
    );
    crate::market_wallet::credit_verified_topup_tx(
        &conn,
        "user",
        "new-credit",
        2000,
        "new-receipt",
        AT,
    )
    .unwrap();
    assert!(!notice_current_tx(&conn, &i, AT).unwrap());
    assert_eq!(
        policy::related_count_tx(&conn, &i, "funding_summary", AT).unwrap(),
        0
    );
}

#[tokio::test]
async fn mocked_email_transport_preserves_body_and_key_after_rate_limit_and_saves_message_id() {
    use std::sync::{Arc, Mutex};
    let received = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let app = Router::new().route(
        "/emails",
        post({
            let received = received.clone();
            move |headers: HeaderMap, Json(body): Json<Value>| {
                let received = received.clone();
                async move {
                    let mut calls = received.lock().unwrap();
                    calls.push((
                        headers
                            .get("Idempotency-Key")
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .to_string(),
                        body,
                    ));
                    if calls.len() == 1 {
                        (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            [("Retry-After", "60")],
                            Json(json!({"name":"rate_limit_exceeded"})),
                        )
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            [("Retry-After", "0")],
                            Json(json!({"id":"mail-provider-id"})),
                        )
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/emails", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let conn = db();
    let i = task(&conn);
    let http = reqwest::Client::new();
    let now = Utc::now().to_rfc3339();
    let first = sending(prepare_tx(&conn, &i, "email", "receipt", envelope(), true, &now).unwrap());
    fn send(a: &Attempt) -> crate::notifications::FrozenEmailEnvelope<'_> {
        crate::notifications::FrozenEmailEnvelope {
            from: "TokenSwitch <router@example.test>",
            recipient: "buyer@example.test",
            subject: "Transfer sent",
            html: "<p>USD 1.00</p>",
            text: "USD 1.00",
            reply_to: None,
            idempotency_key: &a.key,
        }
    }
    let platform = crate::email_health::PlatformEmail::mock(&endpoint);
    let failed = crate::notifications::send_resend_frozen_email_to(
        &http,
        "mock-api-key",
        send(&first),
        &platform,
    )
    .await;
    let Err(ref error) = failed else {
        panic!("expected rate limit")
    };
    assert!(error.retryable);
    assert!(error.retry_at.is_some());
    assert_eq!(platform.snapshot().consecutive_failures, 0);
    assert!(platform.snapshot().last_accepted_at.is_none());
    finish_attempt_tx(&conn, &first, &failed, &now).unwrap();
    let next = (error.retry_at.unwrap() + chrono::Duration::seconds(1)).to_rfc3339();
    let retry =
        sending(prepare_tx(&conn, &i, "email", "receipt", envelope(), true, &next).unwrap());
    let sent = crate::notifications::send_resend_frozen_email_to(
        &http,
        "mock-api-key",
        send(&retry),
        &platform,
    )
    .await;
    assert_eq!(sent.as_ref().unwrap(), "mail-provider-id");
    assert!(platform.snapshot().last_accepted_at.is_some());
    finish_attempt_tx(&conn, &retry, &sent, &next).unwrap();
    assert!(
        matches!(prepare_tx(&conn,&i,"email","receipt",envelope(),true,&next).unwrap(),Prepared::Done(s) if s=="sent")
    );
    let calls = received.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1]);
    assert_eq!(
        conn.query_row(
            "SELECT provider_message_id FROM market_notification_deliveries",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "mail-provider-id"
    );
    server.abort();
}

#[test]
fn price_channels_land_on_the_cap_or_the_subscription() {
    for (event, sub, link) in [
        (
            "token_price_blocked",
            None,
            "/token-market/?view=keys&edit=k&focus=price",
        ),
        (
            "token_price_up",
            Some("sds_abc"),
            "/share-market/?view=mine&daily=sds_abc&adjust=overflow",
        ),
    ] {
        let notice = item(
            event,
            json!({"keyId":"k","subscriptionId":sub,"items":[{
                "model":"Astra","keyId":"k","label":"Weekly","subscriptionId":sub,"cap":100000,
                "price":500000,"previous":sub.map(|_| 100000)
            }]}),
        );
        assert_eq!(purpose(&notice), Some("token_key_notice"));
        assert!(!kind(event).unwrap().mandatory);
        for text in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(text.contains(link) && text.contains("Astra"));
            assert!(text.contains("5 折") && text.contains("50% off"));
            if sub.is_some() {
                assert!(text.contains("按量继续") && text.contains("pay-as-you-go"));
                assert!(!text.contains("Share sds_"));
            }
        }
    }
}

#[test]
fn token_spend_emails_are_bilingual_actionable_and_do_not_expose_account_details() {
    for (kind, button, path) in [
        ("token_balance_low", "Top up", "/account/wallet/?amount="),
        ("token_balance_out", "Top up", "/account/wallet/?amount="),
        (
            "token_key_limit_low",
            "Review key",
            "/token-market/?view=keys&amp;edit=key%2Fsecret",
        ),
        (
            "token_key_limit_used",
            "Review key",
            "/token-market/?view=keys&amp;edit=key%2Fsecret",
        ),
    ] {
        let i = item(
            kind,
            json!({
                "keyId":"key/secret","label":"买家私有名字",
                "buyerEmail":"buyer@example.test","availableUnits":"1",
                "limitPeriod":"monthly","resetsAtMs":1800000000000i64,
                "link":"https://evil.example/phish"
            }),
        );
        let (subject, html, text) =
            render_email(&i, "https://router.example/base/?ignored=1#fragment");
        assert!(has_both(&subject) && has_both(&html) && has_both(&text));
        assert!(html.contains(button) && text.contains(button));
        assert!(html.contains(&("https://router.example".to_owned() + path)));
        assert!(!html.contains("evil.example") && !text.contains("evil.example"));
        assert!(!html.contains("buyer@example.test") && !text.contains("buyer@example.test"));
        if kind.starts_with("token_key_limit_") {
            assert!(html.contains("买家私有名字") && text.contains("买家私有名字"));
        } else {
            assert!(!html.contains("买家私有名字") && !text.contains("买家私有名字"));
        }
    }
}

#[test]
fn lease_changes_use_localized_names_and_links_for_each_party_without_ips() {
    for (role, target) in [
        ("buyer", "recordId=lease%3Aa%2Fb"),
        ("provider", "view=selling&focus=host"),
    ] {
        let i = item(
            "client_lease_changed",
            json!({"leaseId":"a/b","role":role,"listingId":"host",
            "clientLabel":"myclient","fromIp":"192.0.2.1","toIp":"192.0.2.2",
            "change":{"country":{"from":"JP","to":"SG","pending":false},"services":["Claude","OpenAI"]}}),
        );
        assert_eq!(purpose(&i), Some("client_lease_changed"));
        let (_, html, text) = render_email(&i, "https://router.example");
        assert!(!html.contains("192.0.2."));
        for body in [text, render(&i, "https://router.example").1] {
            for word in [
                "日本",
                "新加坡",
                "Japan",
                "Singapore",
                "Claude / OpenAI",
                target,
            ] {
                assert!(body.contains(word), "{word}");
            }
            assert!(!body.contains("192.0.2."));
            assert_eq!(body.contains("leaseAction=end"), role == "buyer");
            assert!(body.contains(if role == "buyer" {
                "剩余租金会退回"
            } else {
                "换回日本"
            }));
        }
        let copy = localized_copy("client_lease_restored", &i.payload).unwrap();
        assert!(copy.zh.contains("已换回日本") && copy.en.contains("again"));
    }
}

#[test]
fn rental_outages_use_one_snapshot_and_a_scoped_action_on_both_channels() {
    let host = "https://router.example";
    for (kind, zh, en) in [
        (
            "client_lease_down",
            "不可用的小时不收费",
            "Unavailable hours",
        ),
        ("client_lease_back", "3 小时 10 分", "3 h 10 min"),
        ("client_lease_exit_free", "最近 7 天", "last 7 days"),
    ] {
        let mut i = item(
            kind,
            json!({"leaseId":"a/b","clientLabel":"hempro","term":"monthly",
            "startedAt":1792886400,"seconds":11400,"refundUnits":"691200","pending":true,"continuous":false}),
        );
        assert_eq!(purpose(&i), Some("client_lease_outage_notice"));
        for text in [render_email(&i, host).2, render(&i, host).1] {
            for expected in [zh, en, "hempro", "recordId=lease%3Aa%2Fb"] {
                assert!(text.contains(expected));
            }
            assert_eq!(
                text.contains("leaseAction=end"),
                kind == "client_lease_exit_free"
            );
            assert_eq!(
                text.contains("view=catalog&scope=all"),
                kind == "client_lease_exit_free"
            );
            if kind == "client_lease_back" {
                assert!(text.contains("$0.08") && text.contains("整点结算"));
            }
        }
        if kind != "client_lease_exit_free" {
            i.payload["term"] = json!("trial");
            let text = render(&i, host).1;
            assert!(
                text.contains("不计入试用") && !text.contains("退回") && !text.contains("refund")
            );
        }
    }
}

#[test]
fn exposed_keys_identify_the_recipient_and_link_to_the_right_settings() {
    for (market, link) in [
        (false, "/account/security/"),
        (true, "/token-market/?view=keys"),
    ] {
        let notice = item(
            "secret_exposed",
            json!({"tokenMarket":market,"items":[{
                "kind":"GitHub","masked":"ghp_…a1B2","seller":"Seller X","target":"Y","share":true
            }]}),
        );
        assert_eq!(purpose(&notice), Some("secret_exposure"));
        assert!(kind("secret_exposed").unwrap().mandatory);
        for text in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(
                text.contains(link)
                    && text.contains("ghp_…a1B2")
                    && text.contains("Seller X")
                    && text.contains("Share Y")
            );
        }
    }
}

#[test]
fn high_usage_has_one_purpose_and_local_links_for_each_recipient() {
    for (token, role, destination) in [
        (true, "provider", "/token-market/?view=selling"),
        (false, "provider", "/share-market/?view=selling&focus=share"),
        (
            false,
            "buyer",
            "/share-market/?view=mine&daily=sds_1&adjust=usage",
        ),
    ] {
        let notice = item(
            "usage_high",
            json!({"source":"demo","model":"m","reported":30000,"counted":10000,
            "input":true,"tokenMarket":token,"role":role,"shareId":"share","subscriptionId":"sds_1"}),
        );
        assert_eq!(purpose(&notice), Some("usage_comparison"));
        assert!(kind("usage_high").unwrap().mandatory);
        for text in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(text.contains(destination));
            assert!(text.contains("demo") && text.contains("30,000") && text.contains("10,000"));
            assert!(
                text.contains("估算不影响扣费") && text.contains("Estimates do not affect billing")
            );
            if role == "provider" {
                assert!(text.contains("缓存") && text.contains("cache"));
            }
        }
    }
}

#[test]
fn claim_notices_link_to_the_seller_row_without_free_text() {
    let c = db();
    for (event, market) in [("token_claim", "token"), ("share_daily_claim", "share")] {
        c.execute("INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms,notified) VALUES(?1,'case','user',?2,1)",
            params![market,DateTime::parse_from_rfc3339(AT).unwrap().timestamp_millis()+259200000]).unwrap();
        let notice = item(
            event,
            json!({"claimId":"case","stage":"opened","role":"provider","reason":"private-text"}),
        );
        assert!(kind(event).unwrap().mandatory);
        assert_eq!(purpose(&notice), Some("market_claim"));
        for text in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(text.contains(&format!("/{market}-market/?view=selling&claim=case")));
            assert!(text.contains("72") && !text.contains("private-text"));
        }
        assert!(notice_current_tx(&c, &notice, AT).unwrap());
        c.execute(
            "UPDATE market_claim_feedback SET response='withdrawn' WHERE market=?1",
            params![market],
        )
        .unwrap();
        assert!(!notice_current_tx(&c, &notice, AT).unwrap());
    }
}

#[test]
fn manual_claims_link_to_income_without_a_response_deadline() {
    let c = db();
    for event in ["token_claim", "share_daily_claim"] {
        let notice = item(
            event,
            json!({"claimId":"case","stage":"manual","role":"provider",
            "share":"night-pro","day":20001,"amountUnits":"19861052","reason":"private-text"}),
        );
        assert_eq!(purpose(&notice), Some("market_claim"));
        assert!(notice_current_tx(&c, &notice, AT).unwrap());
        for text in [
            render_email(&notice, "https://router.example").2,
            render(&notice, "https://router.example").1,
        ] {
            assert!(text.contains("/account/provider-settings/?tab=income"));
            assert!(text.contains("站长处理，你不用操作") && text.contains("No action needed"));
            assert!(text.contains("night-pro") && text.contains("$2.30"));
            for forbidden in [
                "private-text",
                "72 hours",
                "72小时",
                "24 hours",
                "自动退款",
                "view=selling",
            ] {
                assert!(!text.contains(forbidden));
            }
        }
    }
}

#[test]
fn maintenance_delivery_has_both_languages_and_product_links() {
    for (kind, link) in [
        ("daily", "daily=product"),
        ("seat", "subscriptionId=product"),
        ("lease", "recordId=lease%3Aproduct"),
    ] {
        let notice = item(
            "market_maintenance",
            json!({"action":"scheduled","reason":"network",
            "startMs":1800000000000_i64,"endMs":1800001800000_i64,
            "items":[{"kind":kind,"id":"product","share":if kind=="lease" {None}else{Some("public-name")}}]}),
        );
        assert_eq!(purpose(&notice), Some("market_maintenance"));
        let (_, _, text) = render_email(&notice, "https://router.example");
        assert!(text.contains("换网络") && text.contains("Network change") && text.contains(link));
    }
}

fn telegram_attempt() -> (Connection, Attempt) {
    let c = db();
    c.execute_batch("INSERT INTO users(id,email_normalized,status,created_at,last_login_at)
        VALUES('user','buyer@example.test','active','t','t');
        INSERT INTO user_notification_channels(user_id,channel,state,enabled,target,provider_identity,created_at,updated_at)
        VALUES('user','telegram','ready',1,'42','bot','t','t');
        INSERT INTO telegram_bind_tokens(token_hash,user_id,email_normalized,bot_id,created_at,expires_at)
        VALUES('pending','user','buyer@example.test','bot','t','z');
        INSERT INTO notification_deliveries(id,recipient,from_address,subject,html_body,idempotency_key,
            status,not_before,template_fingerprint,created_at,updated_at,channel)
        VALUES('queued','buyer@example.test','','','','test','pending','t','test','t','t','telegram');").unwrap();
    let attempt = sending(
        prepare_tx(
            &c,
            &task(&c),
            "telegram",
            "receipt",
            json!({"target":"42"}),
            true,
            AT,
        )
        .unwrap(),
    );
    (c, attempt)
}

fn telegram_error(
    code: crate::telegram::TelegramFailureCode,
    http_status: Option<u16>,
) -> Result<String, crate::notifications::DeliveryFailure> {
    use crate::telegram::TelegramFailureCode::*;
    Err(delivery::telegram_failure(
        crate::telegram::TelegramFailure {
            code,
            http_status,
            retryable: matches!(code, RateLimited | ApiTimeout),
            chat_unreachable: code == ChatUnreachable,
            ..crate::telegram::TelegramFailure::config("simulated failure")
        },
    ))
}

#[test]
fn market_chat_unreachable_fails_once_and_falls_back_in_the_same_transaction() {
    let (c, a) = telegram_attempt();
    let result = telegram_error(
        crate::telegram::TelegramFailureCode::ChatUnreachable,
        Some(403),
    );
    assert!(finish_attempt_tx(&c, &a, &result, AT).unwrap());
    assert!(!finish_attempt_tx(&c, &a, &result, AT).unwrap());
    let done: bool = c.query_row("SELECT
        (SELECT status FROM market_notification_deliveries WHERE id=?1)='failed'
        AND EXISTS(SELECT 1 FROM user_notification_channels WHERE channel='telegram' AND state='invalid' AND enabled=0 AND target IS NULL)
        AND EXISTS(SELECT 1 FROM user_notification_channels WHERE channel='email' AND enabled=1)
        AND EXISTS(SELECT 1 FROM telegram_bind_tokens WHERE revoked_at IS NOT NULL)
        AND EXISTS(SELECT 1 FROM notification_deliveries WHERE id='queued' AND status='cancelled_channel_changed')
        AND (SELECT COUNT(*) FROM user_notification_events WHERE event_kind='telegram_unreachable'
             AND scope='user' AND category='system' AND recipient_email='buyer@example.test')=1",
        params![a.id], |row| row.get(0)).unwrap();
    assert!(done);
}

#[test]
fn market_telegram_preserves_new_bindings_and_other_failures_never_unbind() {
    use crate::telegram::TelegramFailureCode::*;
    for (code, http, rebound, status) in [
        (ChatUnreachable, Some(403), Some("99"), "failed"),
        (ChatUnreachable, Some(403), Some("42"), "failed"),
        (ApiTimeout, None, None, "uncertain"),
        (RateLimited, Some(429), None, "queued"),
        (InvalidToken, Some(401), None, "failed"),
    ] {
        let (c, a) = telegram_attempt();
        if let Some(chat) = rebound {
            c.execute("UPDATE user_notification_channels SET target=?1,revision=revision+1 WHERE channel='telegram'", params![chat]).unwrap();
        }
        assert!(finish_attempt_tx(&c, &a, &telegram_error(code, http), AT).unwrap());
        let unchanged: bool = c.query_row("SELECT
            EXISTS(SELECT 1 FROM user_notification_channels WHERE channel='telegram' AND state='ready' AND enabled=1 AND target=?1)
            AND NOT EXISTS(SELECT 1 FROM user_notification_events)
            AND NOT EXISTS(SELECT 1 FROM telegram_bind_tokens WHERE revoked_at IS NOT NULL)
            AND (SELECT status FROM market_notification_deliveries WHERE id=?2)=?3",
            params![rebound.unwrap_or("42"), a.id, status], |row| row.get(0)).unwrap();
        assert!(unchanged, "{code:?}");
    }
}

#[test]
fn review_and_missing_payment_notices_are_bilingual_and_open_the_order() {
    for (event, zh, en) in [
        (
            "topup_review_required",
            "站长正在核对",
            "checking this payment",
        ),
        ("topup_payment_not_found", "站长没查到", "find this payment"),
    ] {
        let i = item(
            event,
            json!({"orderId":"order/a","amountMinor":500,"reportCount":1}),
        );
        assert!(kind(event).unwrap().mandatory && purpose(&i).is_some());
        let (_, html, text) = render_email(&i, "https://router.example");
        let (_, telegram) = render(&i, "https://router.example");
        for output in [html, text, telegram] {
            assert!(output.contains(zh) && output.contains(en));
            assert!(output.contains("/wallet-checkout/?topup=order%2Fa"));
        }
    }
}

#[test]
fn binance_receipts_are_mandatory_bilingual_and_link_to_the_exact_order() {
    for (event, zh, en) in [
        (
            "topup_credited_received",
            "已按实收入账 $4.90（扣维护费 $0.10）",
            "credited $4.90 after a $0.10",
        ),
        (
            "topup_refunded",
            "5 USDT 已在币安退回",
            "Refund reference R-1",
        ),
        ("topup_duplicate_payment", "不用再付", "don’t pay again"),
    ] {
        let i = item(
            event,
            json!({"received":"5 USDT","ordered":"10 USDT","orderId":"order/a",
            "creditMinor":490,"feeMinor":10,"reference":"R-1"}),
        );
        assert!(kind(event).unwrap().mandatory && purpose(&i).is_some());
        assert!(crate::notification_kinds::describe(event).is_some());
        let (_, html, text) = render_email(&i, "https://router.example");
        let (_, telegram) = render(&i, "https://router.example");
        for output in [html, text, telegram] {
            assert!(output.contains(zh) && output.contains(en), "{event}");
            assert!(output.contains("/wallet-checkout/?topup=order%2Fa"));
            if event == "topup_duplicate_payment" {
                assert!(!output.contains("5 USDT"));
            }
        }
    }
}

#[test]
fn dujiaopay_outcomes_are_bilingual_without_binance_wording() {
    for (event, zh, en) in [
        ("topup_credited_received", "已入账 $4.90", "credited $4.90"),
        ("topup_refunded", "退款编号为 R_1", "Refund reference R_1"),
    ] {
        let i = item(
            event,
            json!({"channel":"dujiaopay","orderId":"order/a","received":"5 USDT",
            "creditMinor":490,"feeMinor":10,"reference":"R_1"}),
        );
        let (subject, html, text) = render_email(&i, "https://router.example");
        let (_, telegram) = render(&i, "https://router.example");
        assert!(!subject.contains("币安") && !subject.contains("Binance"));
        for output in [html, text, telegram] {
            assert!(output.contains(zh) && output.contains(en) && output.contains("DujiaoPay"));
            assert!(!output.contains("币安") && !output.contains("Binance"));
            assert!(output.contains("/wallet-checkout/?topup=order%2Fa"));
        }
    }
}

#[test]
fn possible_binance_refund_is_a_bilingual_owner_hint() {
    let kind = "market_binance_possible_refund";
    let copy =
        crate::notification_compose::alert_copy(kind, "", "firing", &json!({"orderId":"order-a"}));
    assert!(copy.title_zh.contains("可能") && copy.title_en.contains("Possible"));
    assert!(copy.summary_zh.contains("order-a") && copy.summary_en.contains("order-a"));
}

#[test]
fn reversal_receipts_show_only_the_wallet_debit_and_remaining_credit() {
    let old = item("topup_reversed", json!({"orderId":"old","amountMinor":500}));
    assert!(localized_copy(&old.event_kind, &old.payload).is_none());
    assert!(
        render_email(&old, "https://router.example")
            .2
            .contains("Wallet credit adjusted")
    );
    for (channel, zh, en) in [
        ("dujiaopay", "DujiaoPay 退款编号", "DujiaoPay"),
        ("perpay", "支付宝退款编号", "Alipay"),
        ("binance_pay", "币安退款编号", "Binance Pay"),
    ] {
        let i = item(
            "topup_reversed",
            json!({"channel":channel, "orderId":"order/a",
            "reference":"refund-12","fromWalletMinor":125,"remainingCreditMinor":340}),
        );
        assert!(kind(&i.event_kind).unwrap().mandatory);
        let copy = localized_copy(&i.event_kind, &i.payload).unwrap();
        for (text, name) in [(&copy.zh, zh), (&copy.en, en)] {
            for value in [name, "refund-12", "$1.25", "$3.40"] {
                assert!(text.contains(value), "{text}");
            }
        }
        let (_, html, text) = render_email(&i, "https://router.example");
        let (_, telegram) = render(&i, "https://router.example");
        for output in [html, text, telegram] {
            assert!(
                output.contains(&copy.zh) && output.contains(&copy.en),
                "{output}"
            );
            assert!(output.contains("/wallet-checkout/?topup=order%2Fa"));
        }
    }
}

#[test]
fn client_price_notices_explain_consent_and_link_to_review_then_backup() {
    let host = "https://router.example";
    let price = item(
        "client_price_increase",
        json!({"leaseId":"r","clientLabel":"demo","oldPriceMinor":900,"priceMinor":1200,"effectiveAt":1792886400,"action":"increase"}),
    );
    assert!(kind("client_price_increase").unwrap().mandatory);
    let warning = item(
        "client_lease_expiring",
        json!({"leaseId":"r","clientLabel":"demo","term":"price","endsAt":1792886400}),
    );
    for i in [&price, &warning] {
        let (_, html, mail) = render_email(i, host);
        for text in [html, mail, render(i, host).1] {
            for word in [
                "demo",
                "UTC",
                "查看新价",
                "View new price",
                "leaseAction=renew",
                "leaseAction=backup",
            ] {
                assert!(text.contains(word), "{word}");
            }
            if i.event_kind == "client_price_increase" {
                assert!(text.contains("$9.00") && text.contains("$12.00"));
            } else {
                assert!(text.contains("新价还没同意") && text.contains("deleted"));
            }
        }
    }
}

#[test]
fn perpay_review_outcomes_reach_both_channels_in_both_languages() {
    for (event, zh, en) in [
        (
            "topup_credited_received",
            "支付宝实收 ¥50.00。扣除维护费 $0.35，已入账 $6.61。",
            "We received ¥50.00 via Alipay and credited $6.61",
        ),
        (
            "topup_refunded",
            "退款编号为 R_123456",
            "Refund reference R_123456",
        ),
        ("topup_closed_unpaid", "未入账", "No wallet credit"),
    ] {
        let i = item(
            event,
            json!({"channel":"perpay","orderId":"order/a","receivedFen":5000,
            "creditMinor":661,"feeMinor":35,"reference":"R_123456"}),
        );
        assert!(purpose(&i).is_some());
        let (subject, html, text) = render_email(&i, "https://router.example");
        let (_, telegram) = render(&i, "https://router.example");
        assert!(!subject.contains("币安") && !subject.contains("Binance"));
        for output in [html, text, telegram] {
            assert!(output.contains(zh) && output.contains(en), "{event}");
            assert!(output.contains("支付宝") && output.contains("Alipay"));
            assert!(
                !output.contains("币安") && !output.contains("Binance") && !output.contains("链上")
            );
            assert!(output.contains("/wallet-checkout/?topup=order%2Fa"));
        }
    }
}

#[test]
fn account_unavailable_messages_follow_consent_without_an_eta_or_private_diagnostics() {
    for limit in [0, 5] {
        let notice = item(
            "share_daily_down",
            json!({"role":"buyer","reason":"account",
            "subscriptionId":"sub","share":"studio","overflowLimitUsd":limit}),
        );
        let (_, _, mail) = render_email(&notice, "https://router.example");
        let (_, message) = render(&notice, "https://router.example");
        let (mail_body, _) = mail.rsplit_once("\n\n").expect("email footer");
        for text in [mail_body, message.as_str()] {
            assert!(
                text.contains("卖家的账号暂时不可用") && text.contains("temporarily unavailable")
            );
            assert!(text.contains(if limit == 0 {
                "打开按量继续，程序不停"
            } else {
                "已自动按量继续，今天最多 $5"
            }));
            assert!(text.contains(if limit == 0 {
                "Turn on pay-as-you-go"
            } else {
                "Pay-as-you-go started automatically"
            }));
            assert!(!text.contains("登录") && !text.contains("预计") && !text.contains("offline"));
            assert!(text.contains("daily=sub&adjust=overflow"));
        }
    }
}

#[test]
fn idle_warning_opens_my_client_without_starting_an_export() {
    let i = item(
        "client_lease_expiring",
        json!({"term":"idle","idleDays":3,"leaseId":"abc","endsAt":1800000000}),
    );
    let (_, _, text) = render_email(&i, "https://router.example");
    assert!(text.contains("scope=mine") && text.contains("recordId=lease%3Aabc"));
    assert!(text.contains("继续保留") && !text.contains("leaseAction=backup"));
}

#[test]
fn buyer_pauses_retire_pending_token_notices_but_never_filter_official_prices() {
    for pause in [
        "UPDATE token_market_settings SET enabled=0",
        "INSERT INTO token_market_blocks VALUES('buyer','user','private owner note')",
    ] {
        let c = db();
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        c.execute(pause, []).unwrap();
        for event in [
            "token_key_limit_low",
            "token_key_limit_used",
            "token_price_blocked",
            "token_price_up",
            "token_balance_low",
            "token_balance_out",
        ] {
            let i = item(event, json!({"keyId":"k"}));
            assert_eq!(
                policy::token_open(&c, "user", event, &i.payload),
                Some(false)
            );
            assert!(!notice_current_tx(&c, &i, AT).unwrap());
            assert_eq!(
                delivery::skip_obsolete_tx(&c, &i, AT, true).unwrap(),
                Some("superseded")
            );
        }
        assert_eq!(
            policy::token_open(&c, "user", "token_price_up", &json!({"official":{}})),
            Some(true)
        );
    }
}

#[test]
fn paused_trials_keep_the_receipt_and_offer_only_a_market_link() {
    let c = db();
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    let mut n = item(
        "share_daily_ended",
        json!({"trial":true,"role":"buyer","reason":"trial_over",
        "offerId":"old","minDailyUsd":15,"startingPriceCents":1800,"canRetry":true}),
    );
    recheck_advice(&c, "user", &n.event_kind, &mut n.payload, 0);
    assert!(n.payload.get("offerId").is_none() && n.payload.get("canRetry").is_none());
    let host = "https://router.example";
    assert_eq!(
        email::destination(&n, host).unwrap(),
        format!("{host}/share-market/")
    );
    let copy = localized_copy(&n.event_kind, &n.payload).unwrap();
    for output in [render_email(&n, host).2, render(&n, host).1] {
        assert!(output.contains(&copy.zh) && output.contains(&copy.en));
        assert!(
            output.contains("现在暂停了新的租用。")
                && output.contains("New rentals are paused right now.")
        );
        assert!(output.contains("打开 Share 市场 / Open Share market"));
        assert!(
            !output.contains("offer=") && !output.contains("$18") && !output.contains("try again")
        );
    }
}
