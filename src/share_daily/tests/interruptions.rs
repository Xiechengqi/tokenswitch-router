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
    for share in outage_notices::due(c, ts).unwrap() {
        atomic(c, |c| outage_notices::sweep(c, &share, ts)).unwrap();
    }
}

fn payload(c: &Connection, user: &str, kind: &str) -> Value {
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
    assert!(!p.to_string().contains('@') && !p.to_string().contains("authentication_failed"));
    assert!(current_tx(&c, "ann", DOWN, &p).unwrap());
    assert!(current_tx(&c, "seller", DOWN, &provider).unwrap());
    assert!(!current_tx(&c, "bob", DOWN, &p).unwrap());
    let detail = views::detail(&c, &sub(&c, &ann).unwrap(), false, T + WAIT).unwrap();
    assert_eq!(detail["outageReason"], "account");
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
    stop(&c, T + 7 * WAIT, "share_offline");
    assert!(!current_tx(&c, "ann", BACK, &back).unwrap());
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
    c.execute(
        "UPDATE share_daily_subscriptions SET status='ended' WHERE id=?1",
        params![ann],
    )
    .unwrap();
    assert!(!current_tx(&c, "ann", DOWN, &p).unwrap());
    let provider = payload(&c, "seller", DOWN);
    assert_eq!(provider["outageResetMs"], reset);
    assert!(p.get("outageResetMs").is_none());
    assert!(current_tx(&c, "seller", DOWN, &provider).unwrap());
    recover(&c, T + 6 * WAIT);
    sweep(&c, T + 7 * WAIT);
    assert_eq!(note_count(&c, "ann", BACK), 1);
    assert_eq!(note_count(&c, "bob", BACK), 1);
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
    for who in ["seller", "ann", "bob"] {
        for kind in [DOWN, BACK] {
            assert_eq!(note_count(&c, who, kind), 0);
        }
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
