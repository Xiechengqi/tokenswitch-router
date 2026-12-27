use super::*;

const SHORT: &str = "share_daily_renewal_short";
const PRICE: &str = "share_daily_renewal";
const PAUSED: &str = "share_daily_paused";

fn end() -> i64 {
    (day_of(T) + PERIOD_DAYS) * DAY_MS
}

/// Each subscription costs $45. Leave exactly the requested number of dollars.
fn purchases(count: i64, left: i64) -> (Connection, Vec<String>) {
    let (c, first) = market();
    user(&c, "cat", T);
    fund(&c, "cat", count * 45 + left);
    let mut ids = vec![subscribed(&c, &buyer("cat"), &first, 30, T)];
    for i in 1..count {
        let name = format!("extra-{i}");
        share(&c, &name);
        alive(&c, T);
        let offer = atomic(&c, |c| offers::create(c, &seller(), &name, &TERMS, T)).unwrap();
        ids.push(subscribed(&c, &buyer("cat"), &offer, 30, T));
    }
    ids.sort();
    (c, ids)
}

fn notice(c: &Connection, kind: &str) -> Value {
    let raw: String = c.query_row(
        "SELECT json_set(payload_json,'$.notificationEventKey',dedupe_key) FROM market_notification_outbox
         WHERE recipient_user_id='cat' AND event_kind=?1 ORDER BY rowid DESC LIMIT 1",
        params![kind], |r| r.get(0)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn same_day_funding_matches_debit_order_and_includes_legacy_claims_once() {
    let (c, ids) = purchases(3, 95);
    c.execute(
        "INSERT INTO market_platform_contracts
        (id,product_kind,product_ref,trial_scope_ref,quote_id,request_fingerprint,buyer_user_id,
         provider_user_id,offer_revision,billing_model,cycle_price_minor,renewal_policy,status,
         created_at,updated_at,last_evaluated_at)
        VALUES ('old','share','old','old','old','old','cat','seller',1,'calendar_month',500,
                'automatic','trialing',?1,?1,?1)",
        params![time(T).unwrap()],
    )
    .unwrap();
    let plan = renewal_plan::plan(&c, "cat", T, end(), None).unwrap();
    for (index, id) in ids.iter().enumerate() {
        let d = plan.get(id).unwrap();
        assert_eq!(d.cumulative, (index as i64 + 1) * MONTH + 5 * USD);
        assert_eq!(d.shortfall(), if index == 2 { MONTH } else { 0 });
    }
    let me = views::mine(&c, &buyer("cat"), T).unwrap();
    assert_eq!(
        me["renewalSummary"],
        json!({"availableUnits": units(95 * USD),
        "totalUnits": units(3 * MONTH), "firstShortfallMs": end(), "pausedCount": 0, "pausedUnits": "0",
        "shortfallUnits": units(MONTH)})
    );
    let card = me["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == ids[2])
        .unwrap();
    assert_eq!(card["renewal"]["shortfallUnits"], units(MONTH));
    pass(&c, end());
    assert_eq!(sub(&c, &ids[0]).unwrap().seq, 2);
    assert_eq!(sub(&c, &ids[1]).unwrap().seq, 2);
    assert_eq!(status(&c, &ids[2]), "renewing");
}

#[test]
fn only_automatic_renewals_spend_the_forecast() {
    let (c, ids) = purchases(1, 0);
    let id = &ids[0];
    let trial = another(&c, T);
    orders::trial(&c, &buyer("cat"), &trial, T).unwrap();
    client(&c, true, T);
    let summary = || views::mine(&c, &buyer("cat"), T).unwrap()["renewalSummary"].clone();
    assert_eq!(summary()["totalUnits"], units(MONTH));
    c.execute(
        "UPDATE share_daily_offers SET rate_milli=60 WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    pass(&c, end() - renewal::LOCK_MS);
    assert!(summary().is_null());
    let p = notice(&c, PRICE);
    assert_eq!(p["confirm"], true);
    assert_eq!(p["shortfallUnits"], units(54 * USD));
    orders::confirm_renewal(&c, &buyer("cat"), id, 60, end() - 2 * DAY_MS).unwrap();
    assert_eq!(summary()["totalUnits"], units(54 * USD));
    for change in ["next_daily_usd=0", "next_daily_usd=NULL,seller_declined=1"] {
        c.execute(
            &format!("UPDATE share_daily_subscriptions SET {change} WHERE id=?1"),
            params![id],
        )
        .unwrap();
        assert!(summary().is_null());
    }
    c.execute_batch(
        "UPDATE share_daily_subscriptions SET seller_declined=0;
                     UPDATE share_daily_offers SET status='closed';",
    )
    .unwrap();
    assert!(summary().is_null());
}

#[test]
fn rechecks_the_balance_at_24_hours_and_before_delivery() {
    for left in [0, 45] {
        let (c, _) = purchases(1, left);
        pass(&c, end() - 3 * DAY_MS);
        let p = notice(&c, PRICE);
        assert_eq!(p["shortfallUnits"], units(MONTH - left * USD));
        assert_eq!(p["atMs"], end());
        if left == 0 {
            fund(&c, "cat", 45);
        }
        pass(&c, end() - DAY_MS);
        assert_eq!(note_count(&c, "cat", SHORT), 0);
        assert!(!renewal_plan::current_tx(&c, "cat", PRICE, &p, end()).unwrap());
    }
    let (c, _) = purchases(3, 10);
    let at = end() - DAY_MS;
    pass(&c, at - 1);
    assert_eq!(note_count(&c, "cat", SHORT), 0);
    pass(&c, at);
    pass(&c, at + 1);
    assert_eq!(note_count(&c, "cat", SHORT), 1);
    let p = notice(&c, SHORT);
    assert_eq!(p["count"], 3);
    assert_eq!(p["shortfallUnits"], units(125 * USD));
    assert!(renewal_plan::current_tx(&c, "cat", SHORT, &p, at).unwrap());
    // Money moves while the notice waits. It is still short, so it still goes out.
    fund(&c, "cat", 60);
    assert!(renewal_plan::current_tx(&c, "cat", SHORT, &p, at).unwrap());
    fund(&c, "cat", 65);
    assert!(!renewal_plan::current_tx(&c, "cat", SHORT, &p, at + 2).unwrap());
    pass(&c, at + 2);
    assert_eq!(note_count(&c, "cat", SHORT), 1);
}

fn hold(c: &Connection) {
    crate::market_reconcile::case_tx(c, "journal_unsealed", "journal", "j1", &time(T).unwrap())
        .unwrap();
}

fn release(c: &Connection) {
    c.execute("UPDATE market_finance_reconciliation_cases SET status='resolved' WHERE code='journal_unsealed'", []).unwrap();
}

#[test]
fn finance_hold_never_asks_for_money_or_expires_and_retries_on_release() {
    for left in [5, 45] {
        let (c, ids) = purchases(1, left);
        let id = &ids[0];
        hold(&c);
        pass(&c, end() - 3 * DAY_MS);
        let p = notice(&c, PRICE);
        assert_eq!(p["financeHold"], true);
        assert_eq!(p["shortfallUnits"], "0");
        pass(&c, end() - DAY_MS);
        assert_eq!(note_count(&c, "cat", SHORT), 0);
        pass(&c, end());
        client(&c, true, end());
        let back = end() + 3 * DAY_MS;
        renewal::resume(&c, id, back).unwrap();
        let me = views::mine(&c, &buyer("cat"), back).unwrap();
        let r = &me["items"][0]["renewal"];
        assert_eq!(r["waitingReason"], "finance_hold");
        assert!(r["deadlineMs"].is_null());
        assert_eq!(notice(&c, PAUSED)["reason"], "finance_hold");
        assert_eq!(note_count(&c, "cat", PAUSED), 1);
        release(&c);
        alive(&c, back);
        renewal::resume(&c, id, back).unwrap();
        if left == 45 {
            client(&c, true, back);
            assert_eq!(sub(&c, id).unwrap().seq, 2);
        } else {
            let p = notice(&c, PAUSED);
            assert_eq!(p["reason"], "balance");
            assert_eq!(p["deadlineMs"], back + DAY_MS);
            assert_eq!(p["shortfallUnits"], units(40 * USD));
            renewal::resume(&c, id, back + DAY_MS - 1).unwrap();
            assert_eq!(status(&c, id), "renewing");
            renewal::resume(&c, id, back + DAY_MS).unwrap();
            assert_eq!(sub(&c, id).unwrap().end_reason.as_deref(), Some("balance"));
        }
    }
}

#[test]
fn a_hold_at_the_balance_deadline_protects_both_unpaid_periods() {
    let (c, ids) = purchases(2, 15);
    pass(&c, end());
    for (id, gap) in ids.iter().zip([30, 75]) {
        let view = views::detail(&c, &sub(&c, id).unwrap(), false, end()).unwrap();
        assert_eq!(view["renewal"]["shortfallUnits"], units(gap * USD));
    }
    // The one total on top covers both, not only what renews later.
    let top = views::mine(&c, &buyer("cat"), end()).unwrap()["renewalSummary"].clone();
    assert_eq!(top["pausedCount"], 2);
    assert_eq!(top["pausedUnits"], units(90 * USD));
    assert_eq!(top["totalUnits"], "0");
    assert_eq!(top["shortfallUnits"], units(75 * USD));
    hold(&c);
    pass(&c, end() + DAY_MS);
    release(&c);
    pass(&c, end() + 2 * DAY_MS);
    for id in ids {
        assert_eq!(sub(&c, &id).unwrap().deadline, Some(end() + 3 * DAY_MS));
    }
}
