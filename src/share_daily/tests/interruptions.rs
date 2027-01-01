use super::*;
use outage_notices::current_tx;

const DOWN: &str = "share_daily_down";
const BACK: &str = "share_daily_back";
const WAIT: i64 = 10 * MINUTE_MS;

fn stop(c: &Connection, ts: i64, reason: &str) {
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,reason) VALUES(?1,?2,?3)",
        params![SHARE, ts, reason],
    )
    .unwrap();
}

fn recover(c: &Connection, ts: i64) {
    c.execute(
        "UPDATE share_daily_outages SET ended_ms=?1 WHERE ended_ms IS NULL",
        params![ts],
    )
    .unwrap();
}

fn sweep(c: &Connection, ts: i64) {
    for client in outage_notices::due(c, ts, None).unwrap() {
        atomic(c, |c| outage_notices::sweep(c, &client, ts)).unwrap();
    }
}

pub(super) fn payload(c: &Connection, user: &str, kind: &str) -> Value {
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
        WHERE recipient_user_id=?1 AND event_kind=?2 ORDER BY rowid DESC LIMIT 1",
            params![user, kind],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn paid_buyers_and_one_seller_get_one_pair_across_restarts_and_short_gaps() {
    let (c, offer) = market();
    let ann = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let bob = subscribed(&c, &buyer("bob"), &offer, 30, T);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='renewing' WHERE id=?1",
        params![bob],
    )
    .unwrap();
    stop(&c, T, "authentication_failed");
    sweep(&c, T + WAIT - 1);
    assert_eq!(note_count(&c, "ann", DOWN), 0);
    assert_eq!(note_count(&c, "seller", DOWN), 0);
    for _ in 0..2 {
        sweep(&c, T + WAIT);
    }
    for who in ["ann", "bob", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 1);
    }
    let provider = payload(&c, "seller", DOWN);
    assert_eq!(provider["affectedBuyers"], 2);
    assert_eq!(provider["reason"], "authentication_failed");
    let p = payload(&c, "ann", DOWN);
    assert_eq!(p["subscriptionId"], ann);
    assert_eq!(p["reason"], "account");
    assert!(p.get("outageResetMs").is_none());
    assert!(!p.to_string().contains('@') && !p.to_string().contains("authentication_failed"));
    assert!(current_tx(&c, "ann", DOWN, &p).unwrap());
    assert!(current_tx(&c, "seller", DOWN, &provider).unwrap());
    assert!(!current_tx(&c, "bob", DOWN, &p).unwrap());
    let detail = views::detail(&c, &sub(&c, &ann).unwrap(), false, T + WAIT).unwrap();
    assert_eq!(detail["outageReason"], "account");
    assert!(detail.get("outageResetMs").is_none());
    assert_eq!(detail["outages"][0]["reason"], "account");
    let offer = &views::selling(&c, "seller", T + WAIT).unwrap()["items"][0];
    assert_eq!(offer["outageSinceMs"], T);
    assert_eq!(offer["affectedBuyers"], 2);
    assert_eq!(offer["outageReason"], "authentication_failed");

    recover(&c, T + 2 * WAIT);
    assert!(!current_tx(&c, "ann", DOWN, &p).unwrap());
    sweep(&c, T + 3 * WAIT - 1);
    assert_eq!(note_count(&c, "ann", BACK), 0);
    stop(&c, T + 3 * WAIT - 1, "requests_failing");
    sweep(&c, T + 4 * WAIT);
    assert_eq!(note_count(&c, "seller", DOWN), 1);
    assert_eq!(note_count(&c, "ann", DOWN), 1);
    recover(&c, T + 5 * WAIT);
    sweep(&c, T + 6 * WAIT - 1);
    assert_eq!(note_count(&c, "seller", BACK), 0);
    for _ in 0..2 {
        sweep(&c, T + 6 * WAIT);
    }
    for who in ["ann", "bob", "seller"] {
        assert_eq!(note_count(&c, who, BACK), 1);
    }
    let back = payload(&c, "ann", BACK);
    assert_eq!(back["downMs"], 4 * WAIT + 1);
    assert!(!current_tx(&c, "ann", BACK, &back).unwrap());
    c.execute(
        "UPDATE market_notification_outbox SET status='sent' WHERE event_kind=?1",
        params![DOWN],
    )
    .unwrap();
    assert!(current_tx(&c, "ann", BACK, &back).unwrap());
    stop(&c, T + 6 * WAIT + MINUTE_MS, outage::ROUTER_ENTRY);
    assert!(!current_tx(&c, "ann", BACK, &back).unwrap());
    recover(&c, T + 6 * WAIT + 2 * MINUTE_MS);
    stop(&c, T + 7 * WAIT, "share_offline");
    assert!(!current_tx(&c, "ann", BACK, &back).unwrap());
}

#[test]
fn platform_outages_never_trigger_or_extend_notices_or_overdue_maintenance() {
    for cause in outage::PLATFORM_REASONS {
        let (c, offer) = market();
        let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
        planned(&c, T, T + WAIT);
        stop(&c, T, cause);
        assert!(
            outage_notices::due(&c, T + 2 * WAIT, None)
                .unwrap()
                .is_empty()
        );
        let detail = views::buyer_detail(&c, "ann", &id, T + 2 * WAIT).unwrap();
        assert_eq!(detail["outageReason"], "platform");
        assert!(detail["maintenance"].is_null());
        outage::judge_for_test(&c, SHARE, Some(outage::ROUTER_ENTRY), None, 0, T + 2 * WAIT);
        assert_eq!(outage::current(&c, SHARE).unwrap(), Some((T, cause.into())));
        recover(&c, T + 3 * WAIT);
        sweep(&c, T + 3 * WAIT + 30_000);
        for who in ["ann", "seller"] {
            assert_eq!(note_count(&c, who, DOWN) + note_count(&c, who, BACK), 0);
        }
        // A later seller outage gets only its own time. Recheck its cause at delivery.
        let start = T + 3 * WAIT + MINUTE_MS;
        stop(&c, start, outage::OFFLINE);
        sweep(&c, start + WAIT);
        let down = payload(&c, "ann", DOWN);
        assert_eq!(down["outageSinceMs"], start);
        assert!(current_tx(&c, "ann", DOWN, &down).unwrap());
        c.execute(
            "UPDATE share_daily_outages SET reason=?1 WHERE ended_ms IS NULL",
            params![cause],
        )
        .unwrap();
        assert!(!current_tx(&c, "ann", DOWN, &down).unwrap());
        recover(&c, start + 2 * WAIT);
        sweep(&c, start + 3 * WAIT);
        assert_eq!(note_count(&c, "ann", BACK), 0);
    }
}

#[test]
fn a_restart_is_private_and_changes_only_seller_quality() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    crate::market_provider_rank::tests::daily_listing(&c, "hidden-seller", "hidden-client");
    c.execute(
        "UPDATE share_daily_offers SET status='paused' WHERE id='hidden-client'",
        [],
    )
    .unwrap();
    let start = T + 5 * MINUTE_MS;
    let end = start + 5 * MINUTE_MS;
    let at = T + HOUR_MS;
    for share in [SHARE, "hidden-client"] {
        outage::judge_for_test(&c, share, None, None, 0, T);
    }
    let mut tracker = restart::Tracker::new(start);
    tracker.before_evaluation(&c, start).unwrap();
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_events WHERE kind='router_started'
        AND json_extract(detail_json,'$.online.hidden-client')='hidden-seller'"
        ),
        1
    );
    for share in [SHARE, "hidden-client"] {
        outage::judge_for_test(&c, share, None, None, 0, start);
        outage::judge_for_test(&c, share, Some("share_offline"), None, 0, start + MINUTE_MS);
        outage::judge_for_test(&c, share, None, None, 0, end);
    }
    let spans = outage::spans(&c, SHARE, T).unwrap();
    assert_eq!(outage::uptime(&c, SHARE, T, at).unwrap(), Some(933));
    tracker.after_evaluation(&c, end).unwrap();
    assert_eq!(outage::spans(&c, SHARE, T).unwrap(), spans);
    alive(&c, at);
    let catalog = views::catalog(&c, None, 30, None, at).unwrap();
    let item = &catalog["items"][0];
    assert_eq!(item["uptimeMilli"], 1000);
    assert_eq!(item["uptimeDays"][6], 1000);
    assert_eq!(item["steady"], true);
    let detail = views::buyer_detail(&c, "ann", &id, at).unwrap();
    let outages = detail["outages"].as_array().unwrap();
    assert_eq!(outages.len(), 2);
    assert!(
        outages
            .iter()
            .all(|o| o["reason"] == "platform" && o.as_object().unwrap().len() == 3)
    );
    let evidence = views::evidence(&c, &id, at).unwrap();
    assert_eq!(evidence["outages"][0]["reason"], outage::ROUTER_RESTART);
    assert_eq!(evidence["outages"][1]["reason"], outage::ROUTER_GAP);
    // Both renderers read the shared catalog, even though no platform alert is sent.
    let buyer_copy = crate::market_notifications::localized_copy(
        DOWN,
        &json!({"role":"buyer","reason":outages[0]["reason"]}),
    )
    .unwrap();
    assert!(buyer_copy.zh.starts_with("平台停机或重启。"));
    assert!(
        buyer_copy
            .en
            .starts_with("The platform was down or restarting.")
    );
    let seller_copy = crate::market_notifications::localized_copy(
        DOWN,
        &json!({"role":"provider","reason":outage::ROUTER_RESTART}),
    )
    .unwrap();
    assert!(
        seller_copy
            .title_zh
            .contains("Router 重启，Client 还没连上")
    );
    assert!(
        seller_copy
            .title_en
            .contains("The Router restarted and the Client was reconnecting")
    );
    sweep(&c, at);
    assert_eq!(note_count(&c, "ann", DOWN), 0);
    stop(&c, at, "authentication_failed");
    sweep(&c, at + WAIT);
    for response in [
        catalog,
        detail,
        views::mine(&c, &ann, at).unwrap(),
        evidence,
        views::admin(&c).unwrap(),
        views::selling(&c, "seller", at).unwrap(),
        payload(&c, "ann", DOWN),
        payload(&c, "seller", DOWN),
    ] {
        let body = response.to_string();
        for secret in [
            "hidden-client",
            "hidden-seller",
            "router_started",
            "router_start_checked",
            "lastSeenMs",
        ] {
            assert!(!body.contains(secret));
        }
    }
}

#[test]
fn a_later_blip_never_hides_the_recovery_of_an_announced_outage() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    stop(&c, T, "requests_failing");
    sweep(&c, T + WAIT);
    recover(&c, T + 2 * WAIT);
    // The Router itself was away when the recovery notice came due.
    stop(&c, T + 3 * WAIT - 1, "router_gap");
    recover(&c, T + 4 * WAIT);
    stop(&c, T + 4 * WAIT, outage::ROUTER_RESTART);
    let blip = T + 4 * WAIT + MINUTE_MS;
    recover(&c, blip);
    stop(&c, blip, "requests_failing");
    recover(&c, blip + MINUTE_MS);
    sweep(&c, blip + WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 0);
    for _ in 0..2 {
        sweep(&c, blip + MINUTE_MS + WAIT);
    }
    for who in ["ann", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 1);
        assert_eq!(note_count(&c, who, BACK), 1);
    }
    assert_eq!(payload(&c, "ann", BACK)["downMs"], 2 * WAIT + MINUTE_MS);
    // The next one is a new incident with its own pair.
    let next = blip + 4 * WAIT;
    stop(&c, next, "requests_failing");
    sweep(&c, next + WAIT);
    recover(&c, next + 2 * WAIT);
    sweep(&c, next + 3 * WAIT);
    assert_eq!(note_count(&c, "ann", DOWN), 2);
    assert_eq!(note_count(&c, "ann", BACK), 2);
}

#[test]
fn limit_counts_incidents_and_a_skipped_one_stays_quiet_after_the_window_moves() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    for start in [T, T + 3 * WAIT] {
        stop(&c, start, "requests_failing");
        sweep(&c, start + WAIT);
        recover(&c, start + 2 * WAIT);
        sweep(&c, start + 3 * WAIT);
    }
    stop(&c, T + 6 * WAIT, "requests_failing");
    sweep(&c, T + 7 * WAIT);
    sweep(&c, T + DAY_MS + WAIT);
    recover(&c, T + DAY_MS + 2 * WAIT);
    sweep(&c, T + DAY_MS + 3 * WAIT);
    for who in ["ann", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 2);
        assert_eq!(note_count(&c, who, BACK), 2);
    }
    stop(&c, T + DAY_MS + 3 * WAIT, "requests_failing");
    sweep(&c, T + DAY_MS + 4 * WAIT);
    assert_eq!(note_count(&c, "seller", DOWN), 3);
}

#[test]
fn an_outage_dated_before_the_last_recovery_notice_is_still_announced() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    stop(&c, T, "authentication_failed");
    sweep(&c, T + WAIT);
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    // Three failures in a row date it back to the first one.
    let start = T + 3 * WAIT - 4 * MINUTE_MS;
    stop(&c, start, "requests_failing");
    sweep(&c, start + WAIT - 1);
    assert_eq!(note_count(&c, "ann", DOWN), 1);
    for _ in 0..2 {
        sweep(&c, start + WAIT);
    }
    recover(&c, start + 2 * WAIT);
    for _ in 0..2 {
        sweep(&c, start + 3 * WAIT);
    }
    for who in ["ann", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 2);
        assert_eq!(note_count(&c, who, BACK), 2);
    }
    assert_eq!(payload(&c, "ann", BACK)["downMs"], 2 * WAIT);
}

pub(super) fn block_account(c: &Connection, until: Option<i64>) {
    let runtime = json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true,
        "quota":{"status":"ok","blockedUntil":until.map(|at|time(at).unwrap())}}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1",
        params![runtime.to_string()],
    )
    .unwrap();
}

#[test]
fn account_continuation_needs_a_current_block_and_an_open_interval() {
    let (c, _) = market();
    let limit = |ts| {
        limits::account_limit_tx(&c, SHARE, ts)
            .unwrap()
            .filter(|l| l.interrupted)
    };
    block_account(&c, Some(T + HOUR_MS));
    assert!(limit(T).is_none());
    stop(&c, T, "share_offline");
    assert_eq!(limit(T).unwrap().reset, Some(T + HOUR_MS));
    assert!(limit(T + HOUR_MS).is_none());
    assert!(limit(T + HOUR_MS + 1).is_none());
    block_account(&c, None);
    assert_eq!(limit(T).unwrap().reset, None);
    recover(&c, T + 1);
    assert!(limit(T + 2).is_none());
    stop(&c, T + 3, "share_tokens_exhausted");
    c.execute("UPDATE shares SET token_limit=1,tokens_used=1", [])
        .unwrap();
    assert!(limit(T + 4).is_none());
    c.execute(
        "UPDATE shares SET token_limit=-1,app_runtimes_json='{}'",
        [],
    )
    .unwrap();
    assert!(limit(T + 4).is_none());
    let runtime = json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true,
        "quota":{"status":"ok","queriedAt":T,"tiers":[{"label":"5h","utilization":100,
        "resetsAt":time(T+5).unwrap()}]}}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1",
        params![runtime.to_string()],
    )
    .unwrap();
    assert_eq!(limit(T + 4).unwrap().reset, Some(T + 5));
    assert!(limit(T + 6).is_none());
}

#[test]
fn account_consent_is_separate_preserved_on_edit_and_rechecked_at_purchase() {
    use crate::token_market::{KeyVault, overflow};
    let (c, offer) = market();
    let who = buyer("ann");
    let id = subscribed(&c, &who, &offer, 30, T);
    let vault = KeyVault::for_test();
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    let configure = |v| {
        overflow::configure_tx(
            &c,
            &vault,
            "ann",
            &id,
            sub(&c, &id).unwrap().overflow_key.as_deref(),
            serde_json::from_value(v).unwrap(),
            T,
        )
        .unwrap()
    };
    let get = || {
        usage::overflow_tx(&c, SHARE, "ann", &who.email, usage::Reason::Account, T)
            .unwrap()
            .grant
    };
    assert!(!sub(&c, &id).unwrap().overflow_account);
    configure(json!({"limitUsd":3,"revision":0,"acceptPaidThirdParty":true}));
    assert!(sub(&c, &id).unwrap().overflow_outage);
    assert!(!sub(&c, &id).unwrap().overflow_account);
    block_account(&c, None);
    stop(&c, T, "quota_blocked");
    assert!(get().is_none());
    configure(json!({"limitUsd":3,"revision":1,"account":true}));
    let grant = get().unwrap();
    configure(json!({"limitUsd":5,"revision":2,"outage":false}));
    assert_eq!(get().unwrap().key, grant.key);
    let quota = usage::overflow_tx(&c, SHARE, "ann", &who.email, usage::Reason::Quota, T)
        .unwrap()
        .grant
        .unwrap();
    assert_eq!(quota.key, grant.key);
    recover(&c, T + 1);
    c.execute("UPDATE shares SET app_runtimes_json='{}'", [])
        .unwrap();
    assert!(get().is_none());
    grant.verify(&c, T + 2).unwrap();
    configure(json!({"limitUsd":5,"revision":3,"account":false}));
    assert!(grant.verify(&c, T + 3).is_err());
    configure(json!({"limitUsd":5,"revision":4,"account":true,"outage":true}));
    overflow::revoke_tx(&c, "ann", &grant.key, T + 4).unwrap();
    let s = sub(&c, &id).unwrap();
    assert!(!s.overflow_account && !s.overflow_outage && s.overflow_key.is_none());
    assert!(grant.verify(&c, T + 5).is_err());
}

#[test]
fn token_pauses_keep_configured_limits_but_hide_them_from_both_notices() {
    use crate::token_market::{KeyVault, overflow};
    for pause in [
        "UPDATE token_market_settings SET enabled=0",
        "INSERT INTO token_market_blocks VALUES('buyer','ann','private owner note')",
    ] {
        let (c, offer) = market();
        let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        let input = serde_json::from_value(json!({
            "limitUsd":5, "revision":0, "acceptPaidThirdParty":true, "outage":true
        }))
        .unwrap();
        overflow::configure_tx(&c, &KeyVault::for_test(), "ann", &id, None, input, T).unwrap();
        let key = sub(&c, &id).unwrap().overflow_key.unwrap();
        c.execute(
            "INSERT INTO token_market_daily VALUES('key',?1,'','model',?2,?2,1,1,0,0,0,NULL,0,1,0,123,0,123,0,0)",
            params![key, day_of(T)],
        ).unwrap();
        c.execute(pause, []).unwrap();
        let view = overflow::view(&c, "ann", &id, Some(&key), T).unwrap();
        assert_eq!(view["limitUsd"], 5);
        assert_eq!(view["revision"], 1);
        assert_eq!(view["spentUnits"], "123");
        assert!(!view.to_string().contains("private owner note"));
        assert!(overflow::view(&c, "ann", &id, None, T).unwrap().is_null());

        snapshot(&c, &id, quota_picos(24), T, 1);
        snapshot(&c, &id, quota_picos(30), T, 2);
        stop(&c, T, "share_offline");
        sweep(&c, T + WAIT);
        for kind in ["share_daily_quota_low", "share_daily_quota_used", DOWN] {
            let notice = payload(&c, "ann", kind);
            assert!(notice.get("overflowLimitUsd").is_none(), "{notice}");
            assert!(!notice.to_string().contains("private owner note"));
        }
        let off = serde_json::from_value(json!({"limitUsd":null, "revision":1})).unwrap();
        overflow::configure_tx(&c, &KeyVault::for_test(), "ann", &id, Some(&key), off, T).unwrap();
        assert!(
            views::overflow(&c, &sub(&c, &id).unwrap(), T)
                .unwrap()
                .is_null()
        );
    }
}

#[test]
fn notices_only_report_the_limit_authorized_for_the_current_cause() {
    use crate::token_market::{KeyVault, overflow};
    for account in [false, true] {
        let (c, offer) = market();
        user(&c, "cat", T);
        fund(&c, "cat", 1000);
        subscribed(&c, &buyer("cat"), &offer, 30, T);
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        for name in ["ann", "bob"] {
            let id = subscribed(&c, &buyer(name), &offer, 30, T);
            let input = serde_json::from_value(json!({"limitUsd":3, "revision":0,
            "acceptPaidThirdParty":true, "outage":name=="ann", "account":name=="bob"}))
            .unwrap();
            overflow::configure_tx(&c, &KeyVault::for_test(), name, &id, None, input, T).unwrap();
            assert_eq!(
                views::overflow(&c, &sub(&c, &id).unwrap(), T).unwrap()["outage"],
                name == "ann"
            );
        }
        stop(&c, T, "share_offline");
        if account {
            block_account(&c, Some(T + HOUR_MS));
        }
        sweep(&c, T + WAIT);
        for name in ["ann", "bob", "cat"] {
            let p = payload(&c, name, DOWN);
            let enabled = if account {
                name == "bob"
            } else {
                name == "ann"
            };
            assert_eq!(p["overflowLimitUsd"], if enabled { 3 } else { 0 });
            assert_eq!(p["reason"], if account { "quota" } else { "offline" });
            let view = &views::mine(&c, &buyer(name), T + WAIT).unwrap()["items"][0];
            assert_eq!(view["overflow"]["accountLimited"], account);
            assert_eq!(view["overflow"]["account"], name == "bob");
            if account {
                assert_eq!(view["outageResetMs"], T + HOUR_MS);
                assert_eq!(p["outageResetMs"], T + HOUR_MS);
            }
        }
    }
}

#[test]
fn recovery_can_be_disabled_after_receiving_the_outage() {
    let (c, offer) = market();
    for who in ["ann", "bob"] {
        subscribed(&c, &buyer(who), &offer, 30, T);
    }
    stop(&c, T, "share_offline");
    sweep(&c, T + WAIT);
    assert_eq!(note_count(&c, "ann", DOWN), 1);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('ann',?1,0,?2)",
        params![BACK, time(T + WAIT).unwrap()],
    )
    .unwrap();
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 0);
    assert_eq!(note_count(&c, "bob", BACK), 1);
}

#[test]
fn offline_and_opt_out_gate_both_halves_and_ended_buyers_expire() {
    let (c, offer) = market();
    let ann = subscribed(&c, &buyer("ann"), &offer, 30, T);
    subscribed(&c, &buyer("bob"), &offer, 30, T);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('bob',?1,0,?2)",
        params![DOWN, time(T).unwrap()],
    )
    .unwrap();
    stop(&c, T, "share_offline");
    sweep(&c, T + WAIT);
    let p = payload(&c, "ann", DOWN);
    assert_eq!(p["reason"], "offline");
    c.execute("UPDATE market_notification_preferences SET enabled=1", [])
        .unwrap();
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 1);
    for who in ["seller", "bob"] {
        for kind in [DOWN, BACK] {
            assert_eq!(note_count(&c, who, kind), 0);
        }
    }
    let reset = T + HOUR_MS;
    let providers = json!({"codex": [{"id":"p","app":"codex","name":"p","kind":"official","enabled":true,
        "quotaBlocked": true, "quota":{"status":"ok","blockedUntil":time(reset).unwrap()}}]});
    c.execute(
        "UPDATE shares SET app_providers_json=?1",
        params![providers.to_string()],
    )
    .unwrap();
    stop(&c, T + 4 * WAIT, "quota_blocked");
    sweep(&c, T + 5 * WAIT);
    let p = payload(&c, "ann", DOWN);
    assert_eq!(p["reason"], "quota");
    assert_eq!(p["outageResetMs"], reset);
    let mine = views::mine(&c, &buyer("ann"), T + 5 * WAIT).unwrap();
    assert_eq!(mine["items"][0]["outageResetMs"], reset);
    let copy = crate::market_notifications::localized_copy(DOWN, &p).unwrap();
    assert!(copy.zh.contains("账号额度用完，预计") && copy.zh.contains("11:00 UTC 恢复"));
    assert!(copy.en.contains("11:00 UTC"));
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE id=?1",
        params![ann],
    )
    .unwrap();
    assert!(!current_tx(&c, "ann", DOWN, &p).unwrap());
    let provider = payload(&c, "seller", DOWN);
    assert_eq!(provider["outageResetMs"], reset);
    assert!(current_tx(&c, "seller", DOWN, &provider).unwrap());
    recover(&c, T + 6 * WAIT);
    sweep(&c, T + 7 * WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 1);
    assert_eq!(note_count(&c, "bob", BACK), 1);
}

#[test]
fn merged_quota_notices_only_give_a_shared_recovery_time() {
    let (c, _) = renewals::purchases(2, 0);
    for (share, hours) in [(SHARE, 1), ("extra-1", 2)] {
        let runtime = json!({"codex":{"app":"codex","kind":"official","quotaBlocked":true,
            "quota":{"status":"ok","blockedUntil":time(T + hours * HOUR_MS).unwrap()}}});
        c.execute(
            "UPDATE shares SET app_runtimes_json=?2 WHERE share_id=?1",
            params![share, runtime.to_string()],
        )
        .unwrap();
        c.execute("INSERT INTO share_daily_outages(share_id,started_ms,reason) VALUES(?1,?2,'quota_blocked')",
            params![share,T]).unwrap();
    }
    sweep(&c, T + WAIT);
    let mut p = payload(&c, "cat", DOWN);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    let mixed = crate::market_notifications::localized_copy(DOWN, &p).unwrap();
    assert!(!mixed.title_zh.contains("预计"));
    assert!(!mixed.title_en.contains("UTC"));
    p["items"][1]["outageResetMs"] = p["items"][0]["outageResetMs"].clone();
    let same = crate::market_notifications::localized_copy(DOWN, &p).unwrap();
    assert!(same.title_zh.contains("预计"));
    assert!(same.title_en.contains("UTC"));
}

#[test]
fn rollout_and_eligibility_do_not_notify_about_old_gaps_trials_or_ended_subscriptions() {
    let (c, offer) = market();
    let ann = subscribed(&c, &buyer("ann"), &offer, 30, T);
    orders::trial(&c, &buyer("bob"), &offer, T).unwrap();
    client(&c, true, T);
    stop(&c, T, "authentication_failed");
    let now = T + DAY_MS + 1;
    sweep(&c, now);
    recover(&c, now);
    sweep(&c, now + WAIT);
    stop(&c, now + WAIT, "router_gap");
    sweep(&c, now + 2 * WAIT);
    recover(&c, now + 3 * WAIT);
    assert_eq!(note_count(&c, "seller", DOWN), 0);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE id=?1",
        params![ann],
    )
    .unwrap();
    stop(&c, now + 4 * WAIT, "requests_failing");
    sweep(&c, now + 5 * WAIT);
    let offer = &views::selling(&c, "seller", now + 5 * WAIT).unwrap()["items"][0];
    assert_eq!(offer["affectedBuyers"], 0);
    assert_eq!(offer["outageReason"], "requests_failing");
    assert_eq!(note_count(&c, "seller", DOWN), 1);
    assert_eq!(payload(&c, "seller", DOWN)["affectedBuyers"], 0);
    assert_eq!(note_count(&c, "seller", BACK), 0);
    for who in ["ann", "bob"] {
        for kind in [DOWN, BACK] {
            assert_eq!(note_count(&c, who, kind), 0);
        }
    }
}

#[test]
fn an_unsold_offer_gets_one_pair_at_exactly_ten_minutes() {
    let (c, _) = market();
    stop(&c, T, "authentication_failed");
    sweep(&c, T + WAIT - 1);
    assert_eq!(note_count(&c, "seller", DOWN), 0);
    for _ in 0..2 {
        sweep(&c, T + WAIT);
    }
    assert_eq!(note_count(&c, "seller", DOWN), 1);
    let down = payload(&c, "seller", DOWN);
    assert_eq!(down["affectedBuyers"], 0);
    assert_eq!(down["shareId"], SHARE);
    assert!(current_tx(&c, "seller", DOWN, &down).unwrap());
    assert!(!current_tx(&c, "ann", DOWN, &down).unwrap());
    assert!(outage_notices::due(&c, T + WAIT, None).unwrap().is_empty());
    recover(&c, T + 2 * WAIT);
    assert!(!current_tx(&c, "seller", DOWN, &down).unwrap());
    sweep(&c, T + 3 * WAIT - 1);
    assert_eq!(note_count(&c, "seller", BACK), 0);
    for _ in 0..2 {
        sweep(&c, T + 3 * WAIT);
    }
    assert_eq!(note_count(&c, "seller", BACK), 1);
    let back = payload(&c, "seller", BACK);
    assert_eq!(back["downMs"], 2 * WAIT);
    assert!(!current_tx(&c, "seller", BACK, &back).unwrap());
    c.execute(
        "UPDATE market_notification_outbox SET read_at=created_at WHERE event_kind=?1",
        params![DOWN],
    )
    .unwrap();
    assert!(current_tx(&c, "seller", BACK, &back).unwrap());
}

#[test]
fn paused_and_closed_offers_only_notify_with_paying_buyers() {
    for state in ["paused", "closed"] {
        let (c, offer) = market();
        c.execute("UPDATE share_daily_offers SET status=?1", params![state])
            .unwrap();
        stop(&c, T, "model_unavailable");
        assert!(outage_notices::due(&c, T + WAIT, None).unwrap().is_empty());
        recover(&c, T + 2 * WAIT);
        c.execute("UPDATE share_daily_offers SET status='active'", [])
            .unwrap();
        subscribed(&c, &buyer("ann"), &offer, 30, T + 3 * WAIT);
        c.execute("UPDATE share_daily_offers SET status=?1", params![state])
            .unwrap();
        stop(&c, T + 4 * WAIT, "quota_blocked");
        sweep(&c, T + 5 * WAIT);
        for who in ["ann", "seller"] {
            assert_eq!(note_count(&c, who, DOWN), 1);
            assert!(current_tx(&c, who, DOWN, &payload(&c, who, DOWN)).unwrap());
        }
    }
}

#[test]
fn unsold_offline_quota_and_platform_outages_never_enter_the_queue() {
    let (c, _) = market();
    let mut at = T;
    for reason in [outage::OFFLINE, "quota_blocked"]
        .into_iter()
        .chain(outage::PLATFORM_REASONS)
    {
        stop(&c, at, reason);
        for client in [None, Some("client-a")] {
            assert!(
                outage_notices::due(&c, at + WAIT, client)
                    .unwrap()
                    .is_empty()
            );
        }
        recover(&c, at + 2 * WAIT);
        at += 3 * WAIT;
        sweep(&c, at);
    }
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_events WHERE subject LIKE 'outage:%'"
        ),
        0
    );
    assert_eq!(
        note_count(&c, "seller", DOWN) + note_count(&c, "seller", BACK),
        0
    );
}

#[test]
fn an_offline_buyer_exit_neither_writes_a_skip_nor_blocks_a_later_unsold_outage() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    stop(&c, T, outage::OFFLINE);
    sweep(&c, T + WAIT);
    c.execute("UPDATE share_daily_subscriptions SET status='ended'", [])
        .unwrap();
    recover(&c, T + 2 * WAIT);
    let due = outage_notices::due(&c, T + 3 * WAIT, None).unwrap();
    assert!(due.is_empty());
    stop(&c, T + 3 * WAIT, "model_unavailable");
    sweep(&c, T + 4 * WAIT);
    assert_eq!(note_count(&c, "seller", DOWN), 1);
    assert_eq!(payload(&c, "seller", DOWN)["affectedBuyers"], 0);
    recover(&c, T + 5 * WAIT);
    sweep(&c, T + 6 * WAIT);
    stop(&c, T + 6 * WAIT, "runtime_stale");
    sweep(&c, T + 7 * WAIT);
    assert_eq!(note_count(&c, "seller", DOWN), 1);
}

#[test]
fn unsold_offers_ignore_earlier_and_finished_outages_but_notice_an_ongoing_one_at_rollout() {
    let (c, _) = market();
    stop(&c, T - 1, "model_unavailable");
    assert!(outage_notices::due(&c, T + WAIT, None).unwrap().is_empty());
    let (c, _) = market();
    stop(&c, T, "authentication_failed");
    recover(&c, T + 2 * WAIT);
    stop(&c, T + 3 * WAIT, "runtime_stale");
    sweep(&c, T + 2 * DAY_MS);
    assert_eq!(note_count(&c, "seller", DOWN), 1);
    assert_eq!(payload(&c, "seller", DOWN)["outageSinceMs"], T + 3 * WAIT);
    assert_eq!(note_count(&c, "seller", BACK), 0);
}

#[test]
fn trial_only_offers_notify_just_the_seller_after_maintenance() {
    let (c, offer) = market();
    orders::trial(&c, &buyer("ann"), &offer, T).unwrap();
    client(&c, true, T);
    planned(&c, T, T + 2 * WAIT);
    stop(&c, T, "model_unavailable");
    for at in [T + WAIT, T + 3 * WAIT - 1] {
        assert!(outage_notices::due(&c, at, None).unwrap().is_empty());
    }
    sweep(&c, T + 3 * WAIT);
    let p = payload(&c, "seller", DOWN);
    assert_eq!(p["affectedBuyers"], 0);
    assert_eq!(p["overdue"], true);
    recover(&c, T + 4 * WAIT);
    sweep(&c, T + 5 * WAIT);
    for kind in [DOWN, BACK] {
        assert_eq!(note_count(&c, "seller", kind), 1);
        assert_eq!(note_count(&c, "ann", kind), 0);
    }
}

#[test]
fn unsold_outages_do_not_use_either_paid_notice_in_the_rolling_day() {
    let (c, offer) = market();
    for n in 0..5 {
        let at = T + n * 3 * WAIT;
        if n == 2 {
            subscribed(&c, &buyer("ann"), &offer, 30, at);
        }
        stop(&c, at, "model_unavailable");
        sweep(&c, at + WAIT);
        recover(&c, at + 2 * WAIT);
        sweep(&c, at + 3 * WAIT);
        for kind in [DOWN, BACK] {
            assert_eq!(note_count(&c, "seller", kind), (n + 1).min(4));
            assert_eq!(note_count(&c, "ann", kind), (n - 1).clamp(0, 2));
        }
    }
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_events WHERE kind='share_daily_down'
        AND detail_json->>'noPaidBuyers'=1"
        ),
        2
    );
}

#[test]
fn a_purchase_in_a_five_minute_gap_adds_only_the_buyer_and_keeps_both_recoveries() {
    let (c, offer) = market();
    stop(&c, T, "authentication_failed");
    sweep(&c, T + WAIT);
    recover(&c, T + 2 * WAIT);
    subscribed(&c, &buyer("ann"), &offer, 30, T + 2 * WAIT + MINUTE_MS);
    let again = T + 2 * WAIT + 5 * MINUTE_MS;
    stop(&c, again, "authentication_failed");
    sweep(&c, again + WAIT - 1);
    assert_eq!(note_count(&c, "ann", DOWN), 0);
    for _ in 0..2 {
        sweep(&c, again + WAIT);
    }
    assert_eq!(payload(&c, "ann", DOWN)["outageSinceMs"], again);
    assert!(
        outage_notices::due(&c, again + 2 * WAIT, None)
            .unwrap()
            .is_empty()
    );
    c.execute(
        "UPDATE market_notification_outbox SET status='sent' WHERE event_kind=?1",
        params![DOWN],
    )
    .unwrap();
    recover(&c, again + 2 * WAIT);
    sweep(&c, again + 3 * WAIT);
    for who in ["seller", "ann"] {
        assert_eq!(note_count(&c, who, DOWN), 1);
        assert_eq!(note_count(&c, who, BACK), 1);
        assert!(current_tx(&c, who, BACK, &payload(&c, who, BACK)).unwrap());
    }
}

#[test]
fn an_opted_out_new_buyer_does_not_cancel_the_unsold_sellers_recovery() {
    let (c, offer) = market();
    stop(&c, T, "model_unavailable");
    sweep(&c, T + WAIT);
    recover(&c, T + 2 * WAIT);
    subscribed(&c, &buyer("ann"), &offer, 30, T + 2 * WAIT);
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('ann',?1,0,?2)",
        params![DOWN, time(T).unwrap()],
    )
    .unwrap();
    stop(&c, T + 2 * WAIT + MINUTE_MS, "model_unavailable");
    sweep(&c, T + 4 * WAIT);
    assert!(
        outage_notices::due(&c, T + 4 * WAIT, None)
            .unwrap()
            .is_empty()
    );
    recover(&c, T + 5 * WAIT);
    sweep(&c, T + 6 * WAIT);
    for kind in [DOWN, BACK] {
        assert_eq!(note_count(&c, "ann", kind), 0);
        assert_eq!(note_count(&c, "seller", kind), 1);
    }
}

#[test]
fn the_seller_still_gets_recovery_after_the_last_paid_buyer_leaves() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    stop(&c, T, "authentication_failed");
    sweep(&c, T + WAIT);
    c.execute("UPDATE share_daily_subscriptions SET status='ended'", [])
        .unwrap();
    assert!(!current_tx(&c, "ann", DOWN, &payload(&c, "ann", DOWN)).unwrap());
    assert!(current_tx(&c, "seller", DOWN, &payload(&c, "seller", DOWN)).unwrap());
    c.execute(
        "UPDATE market_notification_outbox SET status='sent' WHERE event_kind=?1",
        params![DOWN],
    )
    .unwrap();
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 0);
    assert_eq!(note_count(&c, "seller", BACK), 1);
    assert!(current_tx(&c, "seller", BACK, &payload(&c, "seller", BACK)).unwrap());
}

#[test]
fn queued_unsold_notices_require_the_same_active_seller_and_open_outage() {
    let (c, _) = market();
    stop(&c, T, "runtime_stale");
    sweep(&c, T + WAIT);
    let p = payload(&c, "seller", DOWN);
    for state in ["paused", "closed"] {
        c.execute("UPDATE share_daily_offers SET status=?1", params![state])
            .unwrap();
        assert!(!current_tx(&c, "seller", DOWN, &p).unwrap());
    }
    c.execute(
        "UPDATE share_daily_offers SET status='active',provider_user_id='bob'",
        [],
    )
    .unwrap();
    assert!(!current_tx(&c, "seller", DOWN, &p).unwrap());
    c.execute(
        "UPDATE share_daily_offers SET provider_user_id='seller'",
        [],
    )
    .unwrap();
    assert!(current_tx(&c, "seller", DOWN, &p).unwrap());
    recover(&c, T + 2 * WAIT);
    assert!(!current_tx(&c, "seller", DOWN, &p).unwrap());
}

#[test]
fn mixed_offers_share_one_seller_notice_and_keep_the_paid_key_and_refund() {
    let (c, _) = renewals::purchases(2, 0);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE share_id='extra-1'",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,reason)
        SELECT share_id,?1,'authentication_failed' FROM shares",
        params![T],
    )
    .unwrap();
    sweep(&c, T + WAIT);
    assert_eq!(note_count(&c, "seller", DOWN), 1);
    assert_eq!(note_count(&c, "cat", DOWN), 1);
    assert!(payload(&c, "cat", DOWN)["items"].is_null());
    let p = payload(&c, "seller", DOWN);
    let items = p["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["shareId"], SHARE);
    assert_eq!(items[0]["affectedBuyers"], 1);
    assert_eq!(items[1]["shareId"], "extra-1");
    assert_eq!(items[1]["affectedBuyers"], 0);
    let key: String = c
        .query_row(
            "SELECT dedupe_key FROM market_notification_outbox
        WHERE recipient_user_id='seller' AND event_kind=?1",
            params![DOWN],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(key, format!("daily-outage:provider:{SHARE}:{T}:{DOWN}"));
    let copy = crate::market_notifications::localized_copy(DOWN, &p).unwrap();
    assert!(copy.zh.contains("extra-1（没有买家）") && copy.zh.contains("停服期间按时长退款"));
    assert!(copy.en.contains("extra-1 (no buyers)") && copy.en.contains("Refunds for downtime"));
    c.execute(
        "UPDATE share_daily_offers SET status='paused' WHERE share_id='extra-1'",
        [],
    )
    .unwrap();
    assert_eq!(
        outage_notices::current_items_tx(&c, "seller", DOWN, items).unwrap(),
        items[..1]
    );
}

#[test]
fn opting_out_of_down_silences_both_unsold_notices() {
    let (c, _) = market();
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('seller',?1,0,?2)",
        params![DOWN, time(T).unwrap()],
    )
    .unwrap();
    stop(&c, T, "authentication_failed");
    sweep(&c, T + WAIT);
    assert!(
        outage_notices::due(&c, T + 2 * WAIT, None)
            .unwrap()
            .is_empty()
    );
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    for kind in [DOWN, BACK] {
        assert_eq!(note_count(&c, "seller", kind), 0);
    }
}

#[test]
fn worker_replay_and_recovery_after_midnight_use_the_original_recipients() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    stop(&c, T, "requests_failing");
    for _ in 0..2 {
        pass(&c, T + WAIT);
    }
    assert_eq!(note_count(&c, "ann", DOWN), 1);
    recover(&c, T + DAY_MS);
    sweep(&c, T + DAY_MS + WAIT);
    assert_eq!(payload(&c, "ann", BACK)["downMs"], DAY_MS);
}

#[test]
fn an_offline_client_is_one_notice_for_the_buyer_and_none_for_the_seller() {
    let (c, _) = renewals::purchases(4, 0);
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,reason)
        SELECT share_id,?1,'share_offline' FROM shares",
        params![T],
    )
    .unwrap();
    sweep(&c, T + WAIT);
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    // The seller has the Client alert, so its Shares add nothing.
    for (who, n) in [("cat", 1), ("seller", 0)] {
        assert_eq!(note_count(&c, who, DOWN), n);
        assert_eq!(note_count(&c, who, BACK), n);
    }
}

#[test]
fn four_shares_recover_in_two_batches_for_the_original_recipients() {
    let (c, _) = renewals::purchases(4, 0);
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,reason)
        SELECT share_id,?1,'requests_failing' FROM shares",
        params![T],
    )
    .unwrap();
    for _ in 0..2 {
        sweep(&c, T + WAIT);
    }
    for who in ["cat", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 1);
        let p = payload(&c, who, DOWN);
        assert_eq!(p["items"].as_array().unwrap().len(), 4);
        assert!(current_tx(&c, who, DOWN, &p).unwrap());
        assert!(!current_tx(&c, "ann", DOWN, &p).unwrap());
    }
    let down = payload(&c, "cat", DOWN);
    c.execute(
        "UPDATE share_daily_outages SET ended_ms=?1 WHERE share_id IN ('share-a','extra-1')",
        params![T + 2 * WAIT],
    )
    .unwrap();
    let live = outage_notices::current_items_tx(&c, "cat", DOWN, down["items"].as_array().unwrap())
        .unwrap();
    assert_eq!(
        live.iter()
            .map(|p| p["share"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["extra-2", "extra-3"]
    );
    let offer: String = c
        .query_row(
            "SELECT id FROM share_daily_offers WHERE share_id=?1",
            params![SHARE],
            |r| r.get(0),
        )
        .unwrap();
    subscribed(&c, &buyer("bob"), &offer, 30, T + 2 * WAIT);
    c.execute(
        "UPDATE market_notification_outbox SET read_at=created_at WHERE event_kind=?1",
        params![DOWN],
    )
    .unwrap();
    sweep(&c, T + 3 * WAIT);
    for who in ["cat", "seller"] {
        let p = payload(&c, who, BACK);
        let parts = p["items"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["downId"], parts[1]["downId"]);
        assert_eq!(parts[0]["downMs"], 2 * WAIT);
        assert!(current_tx(&c, who, BACK, &p).unwrap());
    }
    recover(&c, T + 4 * WAIT);
    assert!(!current_tx(&c, "cat", DOWN, &down).unwrap());
    for _ in 0..2 {
        sweep(&c, T + 5 * WAIT);
    }
    for who in ["cat", "seller"] {
        assert_eq!(note_count(&c, who, BACK), 2);
        let p = payload(&c, who, BACK);
        assert_eq!(p["items"][0]["share"], "extra-2");
        assert_eq!(p["items"][1]["downMs"], 4 * WAIT);
    }
    assert_eq!(note_count(&c, "bob", BACK), 0);
}

#[test]
fn separate_clients_and_distinct_causes_remain_separate_even_with_one_buyer_label() {
    let (c, _) = renewals::purchases(4, 0);
    c.execute(
        "UPDATE share_daily_subscriptions SET installation_id='client-b' WHERE share_id='extra-3'",
        [],
    )
    .unwrap();
    c.execute("INSERT INTO share_daily_outages(share_id,started_ms,reason)
        SELECT share_id,?1,CASE WHEN share_id='extra-2' THEN 'requests_failing' ELSE 'authentication_failed' END FROM shares",params![T]).unwrap();
    sweep(&c, T + WAIT);
    recover(&c, T + 2 * WAIT);
    sweep(&c, T + 3 * WAIT);
    for who in ["cat", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 3);
        assert_eq!(note_count(&c, who, BACK), 3);
    }
    assert_eq!(
        total(
            &c,
            "SELECT COUNT(*) FROM market_notification_outbox WHERE recipient_user_id='cat'
        AND event_kind='share_daily_down' AND json_array_length(payload_json,'$.items')=2
        AND payload_json NOT LIKE '%authentication_failed%'"
        ),
        1
    );
}

const REFUND: &str = "share_daily_refunded";

#[test]
fn outage_labels_never_change_the_bill_or_the_exit_clock() {
    for whole in [false, true] {
        for (gap, offline) in [("test", "share_offline"), ("router_gap", "router_restart")] {
            let (c, id) = if whole {
                let (c, _, id) = whole_share::rented();
                (c, id)
            } else {
                let (c, offer) = market();
                let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
                used(&c, &id, day_of(T), 0, true);
                (c, id)
            };
            let s = sub(&c, &id).unwrap();
            let end = T + 7 * HOUR_MS;
            let split = end - MINUTE_MS;
            c.execute(
                "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason)
                VALUES(?1,?2,?3,?4),(?1,?3,?5,?6)",
                params![s.share, T, split, gap, end, offline],
            )
            .unwrap();
            assert_eq!(
                outage::spans(&c, &s.share, T).unwrap(),
                [
                    Span {
                        from: T,
                        to: Some(split)
                    },
                    Span {
                        from: split,
                        to: Some(end)
                    }
                ]
            );
            let clock = settle::exit_view(&c, &s, end).unwrap().unwrap();
            assert_eq!(
                (clock.continuous_ms, clock.week_ms),
                (7 * HOUR_MS, 7 * HOUR_MS)
            );
            assert!(!clock.allowed());
            let before = wallet_of(&c, "ann").0;
            pass(&c, (day_of(T) + 1) * DAY_MS + HOUR_MS);
            let bill = c
                .query_row(
                    "SELECT service_seconds,down_seconds,refund_units,commission_units
                FROM share_daily_settlements WHERE subscription_id=?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(bill, (50_400, 25_200, 6_480_000, 648_000));
            assert_eq!(wallet_of(&c, "ann").0 - before, 6_480_000);
            let uptime = outage::uptime(&c, &s.share, T, T + 14 * HOUR_MS).unwrap();
            let ranked = crate::market_provider_rank::seller_downtime(
                &c,
                "seller",
                DateTime::from_timestamp_millis(T + DAY_MS).unwrap(),
            )
            .unwrap();
            assert_eq!(uptime, Some(if gap == "test" { 500 } else { 1000 }));
            assert_eq!(ranked.is_empty(), gap != "test");
            sound(&c);
        }
    }
}

fn half_day(c: &Connection) -> i64 {
    // Service starts at 10:00. Seven of the remaining fourteen hours were lost.
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason)
        SELECT share_id,?1,?2,'test' FROM shares",
        params![T, T + 7 * HOUR_MS],
    )
    .unwrap();
    (day_of(T) + 1) * DAY_MS + HOUR_MS
}

#[test]
fn opting_out_of_refund_receipts_keeps_the_refund_out_of_the_bell_only() {
    let (c, offer) = market();
    for who in ["ann", "bob"] {
        let id = subscribed(&c, &buyer(who), &offer, 30, T);
        used(&c, &id, day_of(T), 0, true);
    }
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('ann',?1,0,?2)",
        params![REFUND, time(T).unwrap()],
    )
    .unwrap();
    let before = wallet_of(&c, "ann").0;
    let ts = half_day(&c);
    pass(&c, ts);
    assert!(wallet_of(&c, "ann").0 - before >= USD / 100);
    assert_eq!(note_count(&c, "ann", REFUND), 0);
    assert_eq!(note_count(&c, "bob", REFUND), 1);
}

#[test]
fn exit_excludes_downtime_refunds_even_when_settled_at_the_same_instant() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let start = day_of(T) * DAY_MS;
    let id = subscribed(&c, &ann, &offer, 30, start);
    let paid = wallet_of(&c, "ann").0;
    down(&c, start, Some(start + 2 * DAY_MS));
    used(&c, &id, day_of(start), 0, true);
    pass(&c, start + 2 * DAY_MS + HOUR_MS);
    assert_eq!(note_count(&c, "ann", REFUND), 1);

    // The second day's statement arrives just as the buyer leaves.
    let at = start + 3 * DAY_MS;
    used(&c, &id, day_of(start) + 1, 0, true);
    pass(&c, at);
    let before = wallet_of(&c, "ann").0;
    atomic(&c, |c| settle::exit(c, &ann, &id, at)).unwrap();
    let refund = wallet_of(&c, "ann").0 - before;
    assert_eq!(refund, MONTH / 30 * 27);
    assert_paid_end(&c, "ann", "exit", refund);
    pass(&c, at + HOUR_MS);
    assert_eq!(note_count(&c, "ann", REFUND), 2);
    let receipts = total(
        &c,
        "SELECT SUM(CAST(payload_json->>'amountUnits' AS INTEGER))
         FROM market_notification_outbox WHERE event_kind='share_daily_refunded'",
    );
    assert_eq!(receipts, MONTH / 30 * 2);
    assert_eq!(receipts + refund, wallet_of(&c, "ann").0 - paid);
}

#[test]
fn daily_receipt_adds_expansions_and_matches_the_wallet() {
    let (c, ids) = renewals::purchases(2, 100);
    let cat = buyer("cat");
    let q = orders::expansion_quote(&c, &cat, &ids[0], 60, T).unwrap();
    orders::expand(&c, &cat, &ids[0], &q.id, "key-grow-003", None, T).unwrap();
    client(&c, true, T);
    let before = wallet_of(&c, "cat").0;
    let ts = half_day(&c);
    for id in &ids {
        used(&c, id, day_of(T), 0, true);
    }
    for _ in 0..2 {
        pass(&c, ts);
    }
    let p = payload(&c, "cat", REFUND);
    assert_eq!(note_count(&c, "cat", REFUND), 1);
    assert_eq!(note_count(&c, "seller", REFUND), 0);
    assert_eq!(p["items"].as_array().unwrap().len(), 2);
    assert_eq!(p["items"][0]["amountUnits"], units(3 * USD / 2));
    assert_eq!(p["items"][1]["amountUnits"], units(3 * USD / 4));
    assert_eq!(p["amountUnits"], units(wallet_of(&c, "cat").0 - before));
    assert_eq!(
        p["amountUnits"],
        units(total(
            &c,
            "SELECT SUM(refund_units) FROM share_daily_settlements"
        ))
    );
}

#[test]
fn waits_one_hour_and_pays_attention_to_each_late_lot_once() {
    let (c, ids) = renewals::purchases(4, 0);
    let ts = half_day(&c);
    let finish = |index: usize| used(&c, &ids[index], day_of(T), 0, true);
    finish(0);
    pass(&c, ts);
    pass(&c, ts + HOUR_MS - 1);
    assert_eq!(note_count(&c, "cat", REFUND), 0);
    pass(&c, ts + HOUR_MS);
    assert_eq!(note_count(&c, "cat", REFUND), 1);
    finish(1);
    pass(&c, ts + 2 * HOUR_MS);
    pass(&c, ts + 3 * HOUR_MS);
    assert_eq!(note_count(&c, "cat", REFUND), 2);
    assert_eq!(
        payload(&c, "cat", REFUND)["amountUnits"],
        units(3 * USD / 4)
    );
    finish(2);
    finish(3);
    pass(&c, ts + 4 * HOUR_MS);
    assert_eq!(note_count(&c, "cat", REFUND), 2);
    for _ in 0..2 {
        pass(&c, ts + DAY_MS);
    }
    assert_eq!(note_count(&c, "cat", REFUND), 3);
    assert_eq!(
        payload(&c, "cat", REFUND)["amountUnits"],
        units(3 * USD / 2)
    );
}

#[test]
fn tiny_and_previously_announced_refunds_stay_in_the_wallet_without_another_notice() {
    for legacy in [false, true] {
        let (c, offer) = market();
        let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
        let ts = (day_of(T) + 1) * DAY_MS + HOUR_MS;
        let day = day_of(T);
        down(&c, T, Some(T + if legacy { HOUR_MS } else { MINUTE_MS }));
        used(&c, &id, day, 0, true);
        if legacy {
            notify(
                &c,
                "buyer",
                "ann",
                REFUND,
                &sub(&c, &id).unwrap(),
                "old:day",
                json!({"day":day,"amountUnits":"100000"}),
                ts,
            )
            .unwrap();
        }
        let before = wallet_of(&c, "ann").0;
        for _ in 0..2 {
            pass(&c, ts);
        }
        let refund = wallet_of(&c, "ann").0 - before;
        assert!(refund > 0);
        assert_eq!(refund >= USD / 100, legacy);
        assert_eq!(note_count(&c, "ann", REFUND), i64::from(legacy));
    }
}

fn planned(c: &Connection, from: i64, to: i64) {
    c.execute("INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
        VALUES('plan','client-a','seller','planned-work',?1,?2,'upgrade','open',?1,?1)",params![from,to]).unwrap();
}

#[test]
fn maintenance_silences_both_roles_until_ten_minutes_past_the_end() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let end = T + HOUR_MS;
    planned(&c, T, end);
    stop(&c, T, "requests_failing");
    for at in [T + WAIT, end - 1, end, end + WAIT - 1] {
        sweep(&c, at);
        for who in ["ann", "seller"] {
            assert_eq!(note_count(&c, who, DOWN), 0);
        }
    }
    let detail = views::detail(&c, &sub(&c, &id).unwrap(), false, end + WAIT).unwrap();
    assert_eq!(detail["outageSinceMs"], T);
    assert_eq!(detail["maintenance"]["overdue"], true);
    for _ in 0..2 {
        sweep(&c, end + WAIT);
    }
    for who in ["ann", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 1);
        let notice = payload(&c, who, DOWN);
        assert_eq!(notice["outageSinceMs"], T);
        let copy = crate::market_notifications::localized_copy(DOWN, &notice).unwrap();
        assert!(copy.zh.contains("超过了计划的维护时间") && copy.en.contains("scheduled end"));
    }
    recover(&c, end + 2 * WAIT);
    sweep(&c, end + 3 * WAIT);
    for who in ["ann", "seller"] {
        assert_eq!(note_count(&c, who, BACK), 1);
    }
}

#[test]
fn recovery_inside_maintenance_does_not_replay_and_refunds_match_each_lot() {
    let run = |maintenance: bool| {
        let (c, ids) = renewals::purchases(2, 0);
        if maintenance {
            planned(&c, T, T + 8 * HOUR_MS);
        }
        let at = half_day(&c);
        for id in &ids {
            used(&c, id, day_of(T), 0, true);
        }
        pass(&c, at);
        let rows=rows(&c,"SELECT s.share_id,d.down_seconds,d.refund_units,d.fee_units,d.commission_units
            FROM share_daily_settlements d JOIN share_daily_subscriptions s ON s.id=d.subscription_id ORDER BY s.share_id",
            [],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?))).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.1 == 7 * 3600 && r.2 > 0));
        (rows, wallet_of(&c, "cat"), records::history(&c, at))
    };
    assert_eq!(run(false), run(true));

    let (c, offer) = market();
    subscribed(&c, &buyer("bob"), &offer, 30, T);
    planned(&c, T + 2 * WAIT, T + 8 * WAIT);
    stop(&c, T, "requests_failing");
    sweep(&c, T + WAIT);
    recover(&c, T + 3 * WAIT);
    sweep(&c, T + 4 * WAIT);
    sweep(&c, T + 10 * WAIT);
    for who in ["bob", "seller"] {
        assert_eq!(note_count(&c, who, DOWN), 1);
        assert_eq!(note_count(&c, who, BACK), 0);
    }
}

#[test]
fn an_already_announced_interruption_gets_a_single_overrun_notice() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    stop(&c, T, "requests_failing");
    sweep(&c, T + WAIT);
    planned(&c, T + 2 * WAIT, T + 5 * WAIT);
    sweep(&c, T + 6 * WAIT - 1);
    assert_eq!(note_count(&c, "ann", DOWN), 1);
    for _ in 0..2 {
        sweep(&c, T + 6 * WAIT);
    }
    assert_eq!(note_count(&c, "ann", DOWN), 2);
    assert_eq!(payload(&c, "ann", DOWN)["overdue"], true);
    recover(&c, T + 7 * WAIT);
    sweep(&c, T + 8 * WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 1);
}

pub(super) fn report_auth_failure(c: &Connection) {
    let runtime = json!({"codex":{"app":"codex","kind":"official",
        "health":{"healthy":false,"requests":1,"successes":0,"failures":1,
        "reason":"authentication_failed"}}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1",
        params![runtime.to_string()],
    )
    .unwrap();
}

#[test]
fn login_needs_a_fresh_refusal_or_matching_outage_evidence() {
    use limits::{AccountCheck::*, AccountReason};
    let (c, _) = market();
    // Use a unique Share for the process-local observations.
    let id = "account-evidence";
    share(&c, id);
    let check = |source| limits::account_tx(&c, id, T, source).unwrap();
    let first = check(Refusal(401)).unwrap();
    assert_eq!(first.reason, AccountReason::Login);
    assert!(!first.interrupted && first.reset.is_none());
    assert!(check(Refusal(403)).is_none());
    c.execute(
        "INSERT INTO share_daily_outages VALUES(?1,1,NULL,'requests_failing')",
        params![id],
    )
    .unwrap();
    // A surviving interval alone says nothing about the status after restart.
    assert!(check(Current).is_none() && check(UnauthorizedCooldown).is_none());
    outage::watch_test_buyer(id, "buyer");
    let see = |status| outage::observe(id, Some("buyer"), status, None, None, false);
    for _ in 0..3 {
        see(502);
    }
    assert!(check(Current).is_none());
    see(401);
    assert!(check(Current).unwrap().interrupted);
    assert!(check(UnauthorizedCooldown).unwrap().interrupted);
    assert!(check(Refusal(403)).is_none());
    assert!(check(Refusal(429)).is_none());
    // The interval keeps its first reason after the seller comes back online.
    c.execute("UPDATE share_daily_outages SET reason='share_offline'", [])
        .unwrap();
    for source in [Refusal(401), UnauthorizedCooldown, Current] {
        assert!(check(source).unwrap().interrupted);
    }
    see(503);
    assert!(check(Current).is_none() && check(UnauthorizedCooldown).is_none());
    see(401);
    see(200);
    assert!(check(Current).is_none() && check(UnauthorizedCooldown).is_none());
    report_auth_failure(&c);
    see(403);
    assert_eq!(check(Refusal(403)).unwrap().reason, AccountReason::Login);
    assert!(check(UnauthorizedCooldown).is_none());
    c.execute(
        "UPDATE share_daily_outages SET reason='model_unavailable'",
        [],
    )
    .unwrap();
    assert!(check(Current).is_none());
    c.execute(
        "UPDATE share_daily_outages SET reason='authentication_failed'",
        [],
    )
    .unwrap();
    assert!(check(Current).unwrap().interrupted);
    c.execute("UPDATE shares SET app_runtimes_json='{}'", [])
        .unwrap();
    assert!(check(Refusal(403)).is_none() && check(Current).is_none());
}

#[test]
fn buyer_views_and_down_notices_require_positive_account_evidence() {
    use crate::token_market::{KeyVault, overflow};
    for cause in [
        "authentication_failed",
        "model_unavailable",
        "requests_failing",
    ] {
        let (c, offer) = market();
        c.execute("UPDATE token_market_settings SET enabled=1", [])
            .unwrap();
        for who in ["ann", "bob"] {
            let id = subscribed(&c, &buyer(who), &offer, 30, T);
            let setting = serde_json::from_value(json!({"limitUsd":5,"revision":0,
                "acceptPaidThirdParty":true,"account":who=="ann","outage":who!="ann"}))
            .unwrap();
            overflow::configure_tx(&c, &KeyVault::for_test(), who, &id, None, setting, T).unwrap();
        }
        if cause == "authentication_failed" {
            report_auth_failure(&c);
        }
        stop(&c, T, cause);
        sweep(&c, T + WAIT);
        for who in ["ann", "bob"] {
            let v = &views::mine(&c, &buyer(who), T + WAIT).unwrap()["items"][0];
            let p = payload(&c, who, DOWN);
            assert_eq!(v["outageReason"], "account");
            assert_eq!(
                v["overflow"]["accountUnavailable"],
                cause == "authentication_failed"
            );
            assert_eq!(v["overflow"]["accountLimited"], false);
            assert_eq!(p["reason"], "account");
            if cause == "authentication_failed" {
                assert_eq!(p["overflowLimitUsd"], if who == "ann" { 5 } else { 0 });
            } else {
                assert!(p.get("overflowLimitUsd").is_none());
            }
            for value in [v, &p] {
                assert!(value.get("outageResetMs").is_none());
                assert!(!value.to_string().contains("authentication_failed"));
            }
        }
        let seller = payload(&c, "seller", DOWN);
        assert_eq!(seller["reason"], cause);
        assert!(seller.get("overflowLimitUsd").is_none());
    }
}
