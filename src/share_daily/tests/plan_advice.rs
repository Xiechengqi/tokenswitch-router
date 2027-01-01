use super::*;
use crate::share_daily::plan_advice::{recheck, review};
use std::sync::atomic::{AtomicI64, Ordering};

const PPM: i64 = 100_000;

/// `usd` paid at a tenth of the official price, `ago` finished days back.
fn order(c: &Connection, who: &str, ago: i64, model: &str, usd: f64) {
    paid(c, who, ago, model, usd, "credited");
}

fn paid(c: &Connection, who: &str, ago: i64, model: &str, usd: f64, payout: &str) {
    static SEQ: AtomicI64 = AtomicI64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let id = format!("order-{seq}");
    let at = (day_of(T) - ago) * DAY_MS + HOUR_MS;
    let hold = crate::market_wallet::reserve_wallet_tx(
        c,
        who,
        "token_order",
        &id,
        "generation",
        864_000,
        None,
        &time(T).unwrap(),
    )
    .unwrap();
    c.execute(
        "INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
         status,seller,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,settled_ms,paid_units,due_units,unlock_ms,payout)
         VALUES(?1,?2,'key',?1,'req',?3,?4,?5,?6,?6+10,'success','s',0,1,1,864000,?7,?6+5,?8,?8,?6+9,?9)",
        params![id, who, model, json!({ "coefficientPpm": PPM }).to_string(), hold, at, seq,
            (usd * USD as f64) as i64, payout],
    )
    .unwrap();
}

/// What the Share answers: any model, or only one.
fn models(c: &Connection, share: &str, policy: Value, list: &[&str]) {
    let list: Vec<Value> = (list.iter())
        .map(|m| json!({"slot": "main", "actualModel": m}))
        .collect();
    let runtime =
        json!({"codex": {"app": "codex", "kind": "openai", "modelPolicy": policy, "models": list}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id=?2",
        params![runtime.to_string(), share],
    )
    .unwrap();
}

/// $300 a day at 0.05 with at least $15, and ann as the Token buyer.
fn shop() -> (Connection, String) {
    let (c, offer) = market();
    c.execute("UPDATE share_daily_offers SET min_daily_usd=15", [])
        .unwrap();
    models(&c, SHARE, json!({"mode": "passthrough"}), &[]);
    (c, offer)
}

fn advice(c: &Connection) -> Value {
    review(c, &buyer("ann"), T).unwrap()
}

fn dollars(value: &Value) -> f64 {
    value.as_str().unwrap().parse::<i64>().unwrap() as f64 / USD as f64
}

#[test]
fn the_best_quota_is_found_by_replaying_every_day() {
    let (c, offer) = shop();
    // Official use: $20 a day for ten days, and $40 on two of them.
    for ago in 1..=10 {
        order(
            &c,
            "ann",
            ago,
            "gpt-6.3-astra",
            if ago < 3 { 4.0 } else { 2.0 },
        );
    }
    order(&c, "ann", 14, "openai/gpt-6.3-astra", 2.0);
    let got = advice(&c);
    // $26 in 14 days. $20 a day costs 30 x $1; the two larger days leave $2 each.
    assert_eq!(got["family"], "openai");
    assert_eq!(
        (&got["offerId"], &got["shareName"]),
        (&json!(offer), &json!(SHARE))
    );
    assert_eq!(
        (&got["days"], &got["dailyUsd"], &got["overDays"]),
        (&json!(14), &json!(20), &json!(2))
    );
    assert_eq!(
        (
            dollars(&got["tokenUnits"]),
            dollars(&got["monthlyPlanUnits"])
        ),
        (26.0, 30.0)
    );
    assert!((dollars(&got["monthlyExtraUnits"]) - 4.0 * 30.0 / 14.0).abs() < 1e-6);
    assert!((dollars(&got["savingUnits"]) - (22.0 * 30.0 / 14.0 - 30.0)).abs() < 1e-6);
    assert_eq!(got["uncoveredModels"], json!([]));
}

#[test]
fn a_custom_source_is_never_the_advice() {
    let (c, _) = shop();
    (1..=10).for_each(|ago| order(&c, "ann", ago, "gpt-6.3-astra", 2.0));
    assert!(!advice(&c).is_null());
    c.execute(
        "UPDATE shares SET market_source_json='{\"profile\":\"codex.custom_http\"}'",
        [],
    )
    .unwrap();
    assert!(advice(&c).is_null());
}

#[test]
fn light_new_or_irregular_use_gets_no_advice() {
    let silent = |orders: &[(i64, f64)]| {
        let (c, _) = shop();
        for (ago, usd) in orders {
            order(&c, "ann", *ago, "gpt-6.3-astra", *usd);
        }
        advice(&c).is_null()
    };
    let days =
        |range: std::ops::RangeInclusive<i64>, usd| range.map(|d| (d, usd)).collect::<Vec<_>>();
    assert!(silent(&[]));
    assert!(silent(&days(1..=14, 0.05)), "nothing to save");
    assert!(silent(&days(1..=6, 9.0)), "first order six days ago");
    assert!(!silent(&days(1..=7, 9.0)));
    assert!(
        silent(&[(1, 30.0), (2, 30.0), (3, 30.0), (13, 30.0)]),
        "four days of use"
    );
    assert!(silent(&days(15..=30, 9.0)), "stopped two weeks ago");
    assert!(silent(&days(0..=0, 90.0)), "today is not finished");
}

#[test]
fn refunds_overflow_and_other_buyers_do_not_count() {
    let (c, _) = shop();
    for ago in 1..=14 {
        paid(&c, "bob", ago, "gpt-6.3-astra", 9.0, "refunded");
        order(&c, "ann", ago, "gpt-6.3-astra", 9.0);
    }
    assert!(review(&c, &buyer("bob"), T).unwrap().is_null());
    assert!(!advice(&c).is_null());
    c.execute_batch(
        "INSERT INTO token_market_audit(actor,action,subject,details_json,created_ms)
         VALUES('ann','share_daily_overflow','key','{}',1)",
    )
    .unwrap();
    assert!(
        advice(&c).is_null(),
        "a larger quota is the answer to these"
    );
}

#[test]
fn models_the_share_does_not_answer_stay_at_their_token_price() {
    let (c, _) = shop();
    for ago in 1..=14 {
        order(&c, "ann", ago, "gpt-6.3-astra", 9.0);
        order(&c, "ann", ago, "gpt-old", 1.0);
        order(&c, "ann", ago, "claude-opus-5-6", 20.0);
    }
    let single = json!({"mode": "single", "upstreamModel": "gpt-6.3-astra"});
    let filtered = json!({"mode": "passthrough",
        "requestFilter": {"mode": "denylist", "models": ["gpt-old"]}});
    for (policy, list, left) in [
        (json!({"mode": "passthrough"}), &[][..], &[][..]),
        (
            json!({"mode": "passthrough"}),
            &["gpt-6.3-astra"][..],
            &["gpt-old"][..],
        ),
        (single, &["gpt-6.3-astra", "gpt-old"][..], &["gpt-old"][..]),
        (filtered, &[][..], &["gpt-old"][..]),
    ] {
        models(&c, SHARE, policy, list);
        let got = advice(&c);
        assert_eq!(got["family"], "openai", "Claude calls need a Claude Share");
        assert_eq!(got["tokenUnits"], units(140 * USD));
        assert_eq!(got["uncoveredModels"], json!(left));
        assert_eq!(dollars(&got["monthlyExtraUnits"]), 30.0 * left.len() as f64);
    }
    models(
        &c,
        SHARE,
        json!({"mode": "single", "upstreamModel": "gpt-none"}),
        &[],
    );
    assert!(advice(&c).is_null());
}

#[test]
fn only_a_share_this_buyer_can_pay_for_is_suggested() {
    let (c, dear) = shop();
    fund(&c, "seller", 10);
    for ago in 1..=14 {
        order(&c, "ann", ago, "gpt-6.3-astra", 9.0);
        order(&c, "seller", ago, "gpt-6.3-astra", 9.0);
    }
    assert!(
        review(&c, &buyer("seller"), T).unwrap().is_null(),
        "their own Share"
    );
    let cheap = another(&c, T);
    models(&c, "share-b", json!({"mode": "passthrough"}), &[]);
    let got = advice(&c);
    assert_eq!(got["offerId"], json!(cheap));
    let mut notice = json!({"availableUnits": "1", "planAdvice": got});
    recheck(&c, "ann", &mut notice, T).unwrap();
    assert_eq!(notice["planAdvice"]["offerId"], json!(cheap));
    // Nobody else's purchase changes that while enough is left.
    subscribed(&c, &buyer("bob"), &cheap, 30, T);
    recheck(&c, "ann", &mut notice, T).unwrap();
    assert!(!notice["planAdvice"].is_null());
    let mut paused = notice.clone();
    c.execute(
        "UPDATE share_daily_offers SET status='paused' WHERE id=?1",
        params![cheap],
    )
    .unwrap();
    recheck(&c, "ann", &mut paused, T).unwrap();
    assert!(paused["planAdvice"].is_null());
    assert_eq!(paused["availableUnits"], "1", "the notice itself stays");
    assert_eq!(advice(&c)["offerId"], json!(dear));
    c.execute(
        "UPDATE share_daily_offers SET status='active' WHERE id=?1",
        params![cheap],
    )
    .unwrap();
    subscribed(&c, &buyer("ann"), &cheap, 90, T);
    recheck(&c, "ann", &mut notice, T).unwrap();
    assert!(notice["planAdvice"].is_null(), "already subscribed");
    assert_eq!(advice(&c)["offerId"], json!(dear));
}

#[test]
fn a_share_with_a_usage_finding_is_never_suggested() {
    use crate::token_market::usage_check::test_finding;
    let (c, dear) = shop();
    for ago in 1..=14 {
        order(&c, "ann", ago, "gpt-6.3-astra", 9.0);
    }
    let cheap = another(&c, T);
    models(&c, "share-b", json!({"mode": "passthrough"}), &[]);
    assert_eq!(advice(&c)["offerId"], json!(cheap));
    test_finding(&c, "share", "seller", "share-b", "m", Some(1.2));
    assert_eq!(advice(&c)["offerId"], json!(dear));
    test_finding(&c, "share", "seller", SHARE, "m", Some(1.2));
    assert!(advice(&c).is_null());
}

#[test]
fn the_rental_switch_removes_advice_without_consuming_the_original_balance_notice() {
    let (c, _) = shop();
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    for ago in 1..=10 {
        order(&c, "ann", ago, "gpt-6.3-astra", 3.0);
    }
    let saved = json!({"planAdvice": advice(&c)});
    let checked = || {
        let mut p = saved.clone();
        crate::market_notifications::recheck_advice(&c, "ann", "token_balance_low", &mut p, T);
        p["planAdvice"].clone()
    };
    assert!(checked().is_object());
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    assert!(checked().is_null());
    c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
        .unwrap();
    assert_eq!(checked(), saved["planAdvice"]);
    c.execute(
        "ALTER TABLE share_daily_offers RENAME TO missing_offers",
        [],
    )
    .unwrap();
    assert!(checked().is_null());
}
