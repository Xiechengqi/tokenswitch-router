use super::*;
use delivery::{Prepared, failure, finish_attempt_tx, prepare_tx};

const ROOT: &str = "https://router.example";
fn at(seconds: i64) -> String {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0)
        .unwrap()
        .to_rfc3339()
}

fn send(
    c: &Connection,
    user: &str,
    role: &str,
    event: &str,
    key: &str,
    mut p: Value,
    seconds: i64,
) {
    p["role"] = json!(role);
    let (object, id) = if event == HOLD {
        p["orderId"] = json!(key);
        ("token_order", key)
    } else {
        p["subscriptionId"] = json!(key);
        ("share_daily", key)
    };
    enqueue_user_notification_tx(c, role, user, event, object, id, key, p, &at(seconds)).unwrap();
}

fn end(c: &Connection, key: &str, seconds: i64) {
    send(
        c,
        "u",
        "buyer",
        ENDED,
        key,
        json!({"shareId":key,"share":key,"reason":"balance"}),
        seconds,
    )
}

fn count(c: &Connection) -> i64 {
    c.query_row("SELECT count(*) FROM market_notification_outbox", [], |r| {
        r.get(0)
    })
    .unwrap()
}

fn channel_copy(n: &Claimed, path: &str, action: &str) -> LocalizedCopy {
    let bell = localized_copy(&n.event_kind, &n.payload).unwrap();
    let url = format!("{ROOT}{path}");
    let mut tg = json!({});
    delivery::telegram_content(n, ROOT, &mut tg);
    let (subject, html, mail) = render_email(n, ROOT);
    assert!(subject.contains(&bell.title_zh) && subject.contains(&bell.title_en));
    assert!(html.contains(&escape_html(&url)) && html.contains(action));
    assert_eq!(email::destination(n, ROOT).as_deref(), Some(url.as_str()));
    for text in [&mail, tg["text"].as_str().unwrap()] {
        assert!(text.contains(&bell.zh) && text.contains(&bell.en), "{text}");
        assert!(text.contains(action) && text.contains(&url));
        assert!(!text.contains("private@") && !text.contains("unsafe"));
    }
    if n.payload["items"].is_array() {
        assert_eq!(tg["button"], action);
        assert_eq!(tg["url"], url);
    }
    bell
}

#[test]
fn the_first_deadline_and_all_keys_survive_delivery_and_replay() {
    let c = crate::test_support::database().unwrap();
    end(&c, "first", 0);
    end(&c, "first", 1);
    assert_eq!(count(&c), 1);
    end(&c, "second", 89);
    end(&c, "second", 89);
    end(&c, "first", 89);
    assert!(claim_tx(&c, "early", &at(89)).unwrap().is_empty());
    let n = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
    assert_eq!(n.payload["notificationObjectId"], "first");
    assert_eq!(n.payload["notificationEventKey"], "first");
    assert_eq!(n.payload["items"].as_array().unwrap().len(), 2);
    for (i, key) in ["first", "second"].iter().enumerate() {
        assert_eq!(n.payload["items"][i]["dedupeKey"], *key);
    }
    let copy = channel_copy(
        &n,
        "/share-market/?view=mine",
        "查看订阅 / View subscriptions",
    );
    assert_eq!(
        copy.zh,
        "余额不够，没有续订。不会再扣续订费。\nfirst、second"
    );
    assert!(
        copy.en.contains(
            "Your balance was too low to renew. There will be no further renewal charges."
        )
    );
    finish_tx(&c, &n, &Ok("email:sent".into()), &at(91)).unwrap();
    for key in ["second", "first"] {
        end(&c, key, 86_400);
    }
    send(
        &c,
        "u",
        "buyer",
        ENDED,
        "second",
        json!({"reason":"exit"}),
        86_401,
    );
    assert_eq!(count(&c), 1);
    assert!(
        !feed_tx(&c, "u", None).unwrap().items[0]
            .payload
            .to_string()
            .contains("dedupeKey")
    );
}

#[test]
fn eligibility_boundaries_do_not_reopen_an_existing_notice() {
    for (change, second) in [
        ("status='claimed'", 1),
        ("status='sent'", 1),
        ("attempts=1", 1),
        ("read_at='read'", 1),
        ("status='queued'", 90),
    ] {
        let c = crate::test_support::database().unwrap();
        end(&c, "a", 0);
        c.execute(
            &format!("UPDATE market_notification_outbox SET {change}"),
            [],
        )
        .unwrap();
        end(&c, "b", second);
        assert_eq!(count(&c), 2, "{change}");
    }
    let c = crate::test_support::database().unwrap();
    end(&c, "a", 0);
    for (user, role, key, reason) in [
        ("other", "buyer", "b", "balance"),
        ("u", "provider", "c", "balance"),
        ("u", "buyer", "d", "cancelled"),
    ] {
        send(&c, user, role, ENDED, key, json!({"reason":reason}), 1);
    }
    send(&c, "u", "buyer", EXIT, "e", json!({"reason":"balance"}), 1);
    end(&c, "f", 2);
    assert_eq!(count(&c), 5);
    let p = claim_tx(&c, "sender", &at(90)).unwrap().remove(0).payload;
    assert_eq!(p["items"][1]["subscriptionId"], "f");
}

#[test]
fn trial_and_voluntary_exit_keep_their_single_immediate_actions() {
    let c = crate::test_support::database().unwrap();
    for (role, trial, reason, purpose) in [
        ("buyer", true, "trial_over", Some(ENDED)),
        ("buyer", false, "exit", None),
        ("provider", false, "exit", Some(ENDED)),
    ] {
        for i in 0..2 {
            let key = format!("{role}{reason}{i}");
            send(
                &c,
                "u",
                role,
                ENDED,
                &key,
                json!({"trial":trial,"reason":reason,"shareId":"one"}),
                0,
            );
            let n = claim_tx(&c, "sender", &at(0)).unwrap().remove(0);
            assert_eq!(delivery::purpose(&n), purpose);
            assert_eq!(n.payload["subscriptionId"], key);
            assert!(n.payload.get("items").is_none() && n.payload.get("dedupeKey").is_none());
        }
    }
}

#[test]
fn malformed_snapshots_and_failed_appends_keep_the_outer_transaction() {
    for damage in [
        "UPDATE market_notification_outbox SET payload_json='{'",
        "UPDATE market_notification_outbox SET payload_json='{}'",
        "CREATE TRIGGER fail_append BEFORE UPDATE OF payload_json ON market_notification_outbox
          BEGIN SELECT RAISE(ABORT,'cannot merge'); END",
    ] {
        let c = crate::test_support::database().unwrap();
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        end(&tx, "a", 0);
        tx.execute_batch(damage).unwrap();
        end(&tx, "b", 1);
        tx.commit().unwrap();
        assert_eq!(count(&c), 2);
        let p: String = c
            .query_row(
                "SELECT payload_json FROM market_notification_outbox WHERE dedupe_key='b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let p: Value = serde_json::from_str(&p).unwrap();
        assert_eq!(p["subscriptionId"], "b");
        assert!(p.get("items").is_none());
    }
}

#[test]
fn append_uses_the_recipient_time_range_and_stops_at_two_hundred() {
    let c = crate::test_support::database().unwrap();
    let seen = c
        .prepare(&format!("EXPLAIN QUERY PLAN {SEEN}"))
        .unwrap()
        .query_map(
            params!["key", "u", ENDED, "buyer", "\"key\"", at(-90)],
            |r| r.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        seen.contains(
            "idx_market_notification_outbox_recipient (recipient_user_id=? AND created_at>?)"
        ),
        "{seen}"
    );
    assert!(
        seen.contains("dedupe_key=?") && !seen.contains("SCAN market_notification_outbox"),
        "{seen}"
    );
    let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {APPEND}")).unwrap();
    let plan = stmt
        .query_map(
            params!["u", "buyer", ENDED, "balance", at(-90), at(0), "{}"],
            |r| r.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains(
            "idx_market_notification_outbox_recipient (recipient_user_id=? AND created_at>?)"
        ),
        "{plan}"
    );
    assert!(!plan.contains("SCAN market_notification_outbox"), "{plan}");
    for i in 0..201 {
        end(&c, &format!("s{i}"), 0);
    }
    end(&c, "s199", 1);
    assert_eq!(count(&c), 2);
    let p = feed_tx(&c, "u", None).unwrap();
    let group = p.items.iter().find(|n| n.object_id == "s0").unwrap();
    assert_eq!(group.payload["items"].as_array().unwrap().len(), 200);
    assert!(
        p.items
            .iter()
            .any(|n| n.payload["subscriptionId"] == "s200")
    );
}

#[test]
fn a_single_paid_end_keeps_the_link_and_seller_removal_names_the_share() {
    for (role, reason, path, action) in [
        (
            "buyer",
            "seller_declined",
            "/share-market/?view=mine&daily=sub",
            "查看订阅 / View subscription",
        ),
        (
            "provider",
            "client_gone",
            "/share-market/?view=selling&focus=one&buyer=sub",
            "查看挂售 / View listings",
        ),
    ] {
        let c = crate::test_support::database().unwrap();
        send(
            &c,
            "u",
            role,
            ENDED,
            "sub",
            json!({"shareId":"one","share":"first","reason":reason}),
            0,
        );
        let n = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
        assert!(n.payload.get("items").is_none());
        let copy = channel_copy(&n, path, action);
        if role == "buyer" {
            assert_eq!(copy.title_zh, "每日额度订阅已结束");
            assert_eq!(copy.zh, "卖家不再续订。这份订阅不会再扣续订费。");
            assert_eq!(
                copy.en,
                "The seller declined renewal. There will be no further renewal charges."
            );
        } else {
            assert_eq!(copy.title_zh, "挂售已下架");
            assert!(copy.zh.contains("first") && copy.en.contains("first"));
        }
    }
}

#[test]
fn unsold_first_listing_does_not_focus_the_group_on_that_listing() {
    let c = crate::test_support::database().unwrap();
    let unsold = |share: &str, kind: &str, seconds| {
        enqueue_user_notification_tx(
            &c,
            "provider",
            "seller",
            ENDED,
            kind,
            share,
            &format!("client_gone:{share}:{}", at(0)),
            json!({"role":"provider","reason":"client_gone","shareId":share,"share":share}),
            &at(seconds),
        )
        .unwrap();
    };
    unsold("alpha", "token_listing", 0);
    unsold("beta", "share_daily", 0);
    let n = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
    let copy = channel_copy(
        &n,
        "/share-market/?view=selling",
        "查看挂售 / View listings",
    );
    assert_eq!(copy.title_zh, "2 份挂售已下架");
    assert_eq!(
        copy.zh,
        "Client 连续 7 天没有上线，这些挂售已下架。\nalpha、beta"
    );
    assert!(!copy.en.contains("subscription") && !copy.en.contains('$'));
    finish_tx(&c, &n, &Ok("email:sent".into()), &at(91)).unwrap();
    unsold("beta", "share_daily", 86_400);
    assert_eq!(count(&c), 1);
}

#[test]
fn seller_counts_subscriptions_but_lists_each_share_once_and_no_buyer() {
    let c = crate::test_support::database().unwrap();
    for (key, share, name) in [
        ("a", "1", "alpha"),
        ("b", "1", "alpha"),
        ("c", "2", "unsafe@example.org"),
    ] {
        send(
            &c,
            "seller",
            "provider",
            ENDED,
            key,
            json!({"share":name,"shareId":share,"reason":"cancelled",
            "refundUnits":"4320000","buyerEmail":"private@example.org"}),
            0,
        );
    }
    let n = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
    assert!(!n.payload.to_string().contains("buyerEmail"));
    let copy = channel_copy(
        &n,
        "/share-market/?view=selling",
        "查看挂售 / View listings",
    );
    assert_eq!(copy.title_zh, "3 份订阅已结束");
    assert_eq!(copy.title_en, "3 subscriptions have ended");
    assert_eq!(
        copy.zh,
        "买家取消了续订。剩余时间的费用共 $1.50 已退给买家。\nalpha、Share"
    );
    assert!(copy.en.ends_with("alpha, Share"));
}

#[test]
fn only_live_exits_are_offered_and_a_telegram_retry_does_not_repeat_mail() {
    let c = crate::test_support::database().unwrap();
    c.execute_batch("INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
        app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
        VALUES('o','one','client','seller','s@example.org','codex','codex_oauth',100,30,50,'active',1,1)").unwrap();
    for key in ["a", "b", "c"] {
        c.execute("INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,
            provider_user_id,entitlement_id,status,exit_notice_ms,created_ms,updated_ms)
            VALUES(?1,'paid','o',?1,'client','u','u@example.org','seller',?1,'active',1,1,1)",params![key]).unwrap();
        send(
            &c,
            "u",
            "buyer",
            EXIT,
            key,
            json!({"shareId":key,"share":format!("share-{key}"),"reason":"outage"}),
            0,
        );
    }
    let n = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
    let copy = channel_copy(
        &n,
        "/share-market/?view=mine",
        "查看订阅 / View subscriptions",
    );
    assert_eq!(copy.title_zh, "3 份订阅可以提前退出并退款");
    assert_eq!(copy.title_en, "You can leave 3 subscriptions with a refund");
    let purpose = delivery::purpose(&n).unwrap();
    let prepare = |channel: &str, e: &Value, seconds| {
        prepare_tx(&c, &n, channel, purpose, e.clone(), true, &at(seconds)).unwrap()
    };
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE id='a'",
        [],
    )
    .unwrap();
    let mut envelope = json!({"target":"u"});
    let mut current = n.clone();
    assert!(delivery::refresh_exits_tx(&c, &mut current, &mut envelope).unwrap());
    assert_eq!(envelope["exitIds"], json!(["b", "c"]));
    let copy = channel_copy(
        &current,
        "/share-market/?view=mine",
        "查看订阅 / View subscriptions",
    );
    assert!(copy.zh.ends_with("share-b、share-c") && !copy.en.contains("share-a"));
    let Prepared::Send(mail) = prepare("email", &envelope, 90) else {
        panic!()
    };
    let Prepared::Send(tg) = prepare("telegram", &envelope, 90) else {
        panic!()
    };
    finish_attempt_tx(&c, &mail, &Ok("accepted".into()), &at(91)).unwrap();
    finish_attempt_tx(&c, &tg, &Err(failure("busy", true, None)), &at(91)).unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET exit_notice_ms=NULL WHERE id='b'",
        [],
    )
    .unwrap();
    let mut current = n.clone();
    assert!(delivery::refresh_exits_tx(&c, &mut current, &mut envelope).unwrap());
    assert_eq!(envelope["exitIds"], json!(["c"]));
    assert_eq!(current.payload["subscriptionId"], "c");
    let copy = channel_copy(
        &current,
        "/share-market/?view=mine&daily=c",
        "查看订阅 / View subscription",
    );
    assert_eq!(copy.title_zh, "当前订阅可提前退出并退款");
    assert_eq!(
        copy.zh,
        "Share 长时间不可用。你可以继续使用，也可以提前退出，退回剩余天数的费用。"
    );
    assert!(matches!(prepare("email",&envelope,400),Prepared::Done(s) if s=="sent"));
    let Prepared::Send(retry) = prepare("telegram", &envelope, 400) else {
        panic!()
    };
    assert_eq!(retry.envelope["exitIds"], json!(["c"]));
    assert_ne!(retry.key, tg.key);
    finish_attempt_tx(&c, &retry, &Err(failure("busy", true, None)), &at(401)).unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET exit_notice_ms=NULL",
        [],
    )
    .unwrap();
    assert!(!delivery::refresh_exits_tx(&c, &mut n.clone(), &mut envelope).unwrap());
    assert_eq!(
        delivery::skip_obsolete_tx(&c, &n, &at(810), true).unwrap(),
        Some("superseded")
    );
    finish_tx(&c, &n, &Ok("superseded".into()), &at(810)).unwrap();
    assert_eq!(
        c.query_row("SELECT status FROM market_notification_outbox", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "sent"
    );
}

#[test]
fn holds_wait_for_the_last_success_even_while_a_sibling_retries() {
    let c = crate::test_support::database().unwrap();
    let hold = |i, seconds, kind: &str| {
        send(
            &c,
            "seller",
            "provider",
            HOLD,
            &format!("o{i}"),
            json!({"amountUnits":"17280000","earningUnits":"8640000","restrictionKind":kind,"model":format!("m{}",i%6)}),
            seconds,
        )
    };
    for i in 0..30 {
        hold(i, i, "evidence");
    }
    assert_eq!(count(&c), 1);
    let first = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
    let copy = channel_copy(
        &first,
        "/token-market/?view=selling",
        "查看订单 / View orders",
    );
    assert_eq!(copy.title_zh, "30 笔 Token 订单收益已冻结");
    assert_eq!(copy.title_en, "Earnings on 30 Token orders are on hold");
    assert_eq!(
        copy.zh,
        "共 $30.00，暂不结算。平台在核对这些订单。\nm0 ×5、m1 ×5、m2 ×5、m3 ×5、m4 ×5 等 6 个模型"
    );
    assert!(copy.en.contains("$30.00") && copy.en.ends_with("m4 ×5 and 1 more"));
    let Prepared::Send(mail) = prepare_tx(
        &c,
        &first,
        "email",
        "token_earnings",
        json!({}),
        true,
        &at(90),
    )
    .unwrap() else {
        panic!()
    };
    finish_attempt_tx(&c, &mail, &Ok("accepted".into()), &at(92)).unwrap();
    hold(30, 100, "risk");
    finish_tx(&c, &first, &Ok("email:sent".into()), &at(101)).unwrap();
    hold(31, 3200, "evidence");
    hold(3, 3200, "evidence");
    assert_eq!(count(&c), 2);
    assert!(claim_tx(&c, "sender", &at(3691)).unwrap().is_empty());
    let second = claim_tx(&c, "sender", &at(3692)).unwrap().remove(0);
    assert_eq!(second.payload["items"].as_array().unwrap().len(), 2);
    let copy = channel_copy(
        &second,
        "/token-market/?view=selling",
        "查看订单 / View orders",
    );
    assert!(copy.zh.contains("请查看订单。") && !copy.zh.contains("平台在核对"));
    assert!(copy.en.contains("Check the orders"));
}

#[test]
fn single_hold_is_unchanged_and_buyers_only_see_the_bell() {
    let c = crate::test_support::database().unwrap();
    let p = json!({"amountUnits":"8640000","model":"alpha","restrictionKind":"risk"});
    send(&c, "u", "provider", HOLD, "one", p.clone(), 0);
    let n = claim_tx(&c, "sender", &at(90)).unwrap().remove(0);
    let copy = channel_copy(
        &n,
        "/token-market/?view=selling&order=one",
        "查看订单 / View order",
    );
    assert_eq!(copy.title_zh, "Token 市场订单收益已冻结");
    assert_eq!(
        copy.zh,
        "alpha 订单 ($1.00)，收益已冻结，暂不结算。请查看订单。"
    );
    for key in ["two", "three"] {
        send(&c, "u", "buyer", HOLD, key, p.clone(), 100);
    }
    let n = claim_tx(&c, "sender", &at(190)).unwrap().remove(0);
    assert_eq!(delivery::purpose(&n), None);
    assert_eq!(n.payload["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        email::destination(&n, ROOT).unwrap(),
        format!("{ROOT}/token-market/?view=usage")
    );
}
