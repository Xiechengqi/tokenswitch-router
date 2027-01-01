use super::*;
use crate::market_platform_contracts as contracts;

const SHORT: &str = "share_daily_renewal_short";
const PRICE: &str = "share_daily_renewal";
const PAUSED: &str = "share_daily_paused";

fn end() -> i64 {
    (day_of(T) + PERIOD_DAYS) * DAY_MS
}

/// Each subscription costs $45. Leave exactly the requested number of dollars.
pub(super) fn purchases(count: i64, left: i64) -> (Connection, Vec<String>) {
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
        json!({"availableUnits": units(95 * USD), "clientUnits": "0",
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

fn monthly(c: &Connection, product: &str, at: i64) -> String {
    fund(c, "cat", 20);
    let start =
        (DateTime::from_timestamp_millis(at).unwrap() - chrono::Months::new(1)).to_rfc3339();
    let id = contracts::prepare_contract_tx(
        c,
        &contracts::PrepareContract {
            product_kind: product,
            product_ref: product,
            trial_scope_ref: product,
            quote_id: product,
            buyer_user_id: "cat",
            provider_user_id: "seller",
            offer_revision: 1,
            billing_model: contracts::BillingModel::CalendarMonth,
            price_minor: 2000,
            auto_renew: true,
            trial_only: false,
            trial_seconds: 0,
            trial_allowance_seconds: 0,
        },
        &start,
    )
    .unwrap();
    contracts::activate_contract_tx(c, &id, &start, &start).unwrap();
    id
}

#[test]
fn earlier_daily_renewal_leaves_a_client_short_until_topup() {
    let (c, _) = purchases(1, 50);
    // Rented on day one, a calendar month ends up to 31 days later.
    let at = end() + DAY_MS;
    let id = monthly(&c, "client_host", at);
    let summary = &views::mine(&c, &buyer("cat"), T).unwrap()["renewalSummary"];
    assert_eq!(summary["totalUnits"], units(65 * USD));
    assert_eq!(summary["clientUnits"], units(20 * USD));
    assert_eq!(summary["shortfallUnits"], units(15 * USD));
    assert_eq!(summary["firstShortfallMs"], at);
    assert_eq!(
        renewal_plan::plan(&c, "cat", T, end(), None)
            .unwrap()
            .charges
            .len(),
        1
    );
    let now = DateTime::from_timestamp_millis(at - 2 * DAY_MS).unwrap();
    let kind = "renewal_upcoming_shortfall";
    assert_eq!(contracts::queue_funding_reminders_tx(&c, now).unwrap(), 1);
    assert_eq!(contracts::queue_funding_reminders_tx(&c, now).unwrap(), 0);
    assert_eq!(note_count(&c, "cat", kind), 1);
    let payload = notice(&c, kind);
    assert_eq!(payload["amountMinor"], 1500);
    let current = |user| {
        contracts::funding_notice_current_tx(&c, user, &id, kind, payload["renewsAt"].as_str(), now)
            .unwrap()
    };
    assert!(current("cat"));
    assert!(!current("ann"));
    fund(&c, "cat", 15);
    assert!(!current("cat"));
    assert_eq!(
        contracts::queue_funding_reminders_tx(&c, now + chrono::Duration::hours(25)).unwrap(),
        0
    );
}

#[test]
fn simultaneous_months_follow_priority_before_daily_shares() {
    use renewal_plan::Source;
    let (c, ids) = purchases(1, 20);
    let client = monthly(&c, "client_host", end());
    let seat = monthly(&c, "share", end());
    c.execute(
        "UPDATE market_platform_contracts SET renewal_priority=1 WHERE id=?1",
        params![seat],
    )
    .unwrap();
    let plan = renewal_plan::next_month(&c, "cat", T).unwrap();
    assert!(matches!(&plan.charges[0].source, Source::Monthly {contract, ..} if contract == &seat));
    assert!(
        matches!(&plan.charges[1].source, Source::Monthly {contract, ..} if contract == &client)
    );
    assert_eq!(plan.charges[0].remaining, 0);
    assert_eq!(plan.charges[1].remaining, -20 * USD);
    assert_eq!(plan.get(&ids[0]).unwrap().shortfall(), 65 * USD);
    assert_eq!(plan.summary()["totalUnits"], units(85 * USD));
    c.execute(
        "UPDATE market_platform_contracts SET renewal_policy='manual'",
        [],
    )
    .unwrap();
    assert_eq!(
        renewal_plan::next_month(&c, "cat", T)
            .unwrap()
            .charges
            .len(),
        1
    );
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
    orders::confirm_renewal(&c, &buyer("cat"), id, 60, &[], None, end() - 2 * DAY_MS).unwrap();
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
fn reviews_neither_revoke_paid_access_nor_hide_shortfalls() {
    for (code, user) in [
        ("wallet_projection_mismatch", "cat"),
        ("provider_liability_mismatch", "seller"),
        ("token_order_orphan_journal", "j"),
    ] {
        for left in [5, 45] {
            let (c, ids) = purchases(1, left);
            let id = &ids[0];
            crate::market_reconcile::case_tx(&c, code, "test", user, &time(T).unwrap()).unwrap();
            let price_at = end() - 3 * DAY_MS;
            pass(&c, price_at);
            let price = notice(&c, PRICE);
            assert!(price.get("financeHold").is_none());
            assert_eq!(price["shortfallUnits"], units(MONTH - left * USD));
            assert!(renewal_plan::current_tx(&c, "cat", PRICE, &price, price_at).unwrap());
            let at = end() - DAY_MS;
            pass(&c, at);
            if left < 45 {
                let short = notice(&c, SHORT);
                assert_eq!(short["shortfallUnits"], units(40 * USD));
                assert!(renewal_plan::current_tx(&c, "cat", SHORT, &short, at).unwrap());
            } else {
                assert_eq!(note_count(&c, "cat", SHORT), 0);
            }
            pass(&c, end());
            pass(&c, end() + 1);
            if left == 45 {
                assert!(client(&c, true, end() + 1).is_empty());
                assert_eq!(sub(&c, id).unwrap().seq, 2);
                assert_eq!(lots(&c, id).len(), 2);
                assert_eq!(wallet_of(&c, "cat"), (0, 0));
                assert_eq!(note_count(&c, "cat", PAUSED), 0);
            } else {
                assert_eq!(client(&c, true, end() + 1), ["revoke"]);
                let p = notice(&c, PAUSED);
                assert_eq!(p["reason"], "balance");
                assert_eq!(p["deadlineMs"], end() + DAY_MS);
                assert_eq!(p["shortfallUnits"], units(40 * USD));
                assert!(renewal_plan::current_tx(&c, "cat", PAUSED, &p, end() + 1).unwrap());
                fund(&c, "cat", 40);
                assert!(!renewal_plan::current_tx(&c, "cat", PAUSED, &p, end() + 2).unwrap());
                pass(&c, end() + 2);
                client(&c, true, end() + 2);
                assert_eq!(sub(&c, id).unwrap().seq, 2);
            }
        }
    }
}

#[test]
fn legacy_finance_hold_resumes_or_starts_a_full_day_for_funding() {
    for left in [5, 45] {
        let (c, ids) = purchases(1, left);
        let id = &ids[0];
        hold(&c);
        pass(&c, end() - 3 * DAY_MS);
        // Pre-upgrade rows have no deadline and lost access at the old boundary.
        c.execute("UPDATE share_daily_subscriptions SET status='renewing',renewal_deadline_ms=NULL WHERE id=?1", params![id]).unwrap();
        event(
            &c,
            id,
            ROUTER,
            "renewal_waiting",
            json!({"reason":"finance_hold","deadlineMs":null}),
            end(),
        )
        .unwrap();
        control::revoke(&c, &sub(&c, id).unwrap(), end()).unwrap();
        assert_eq!(client(&c, true, end()), ["revoke"]);
        let me = views::mine(&c, &buyer("cat"), end()).unwrap();
        let r = &me["items"][0]["renewal"];
        assert_eq!(r["waitingReason"], "finance_hold");
        assert!(r["deadlineMs"].is_null());
        let back = end() + 3 * DAY_MS;
        pass(&c, back);
        if left == 45 {
            assert_eq!(client(&c, true, back), ["upsert 30000000"]);
            assert_eq!(sub(&c, id).unwrap().seq, 2);
            assert_eq!(wallet_of(&c, "cat"), (0, 0));
        } else {
            let p = notice(&c, PAUSED);
            assert_eq!(p["reason"], "balance");
            assert_eq!(p["deadlineMs"], back + DAY_MS);
            assert_eq!(p["shortfallUnits"], units(40 * USD));
            assert_eq!(note_count(&c, "cat", PAUSED), 1);
            renewal::resume(&c, id, back + DAY_MS - 1).unwrap();
            assert_eq!(status(&c, id), "renewing");
            renewal::resume(&c, id, back + DAY_MS).unwrap();
            assert_eq!(sub(&c, id).unwrap().end_reason.as_deref(), Some("balance"));
        }
    }
}

#[test]
fn a_whole_share_renews_through_a_global_review() {
    let (c, _, id) = whole_share::rented();
    pause_rentals(&c);
    let before = wallet_of(&c, "ann").0;
    hold(&c);
    pass(&c, end());
    assert_eq!(sub(&c, &id).unwrap().seq, 2);
    assert_eq!(wallet_of(&c, "ann").0, before - MONTH);
    assert!(!client(&c, true, end()).contains(&"revoke".to_string()));
}

#[test]
fn a_hold_at_the_balance_deadline_does_not_extend_either_unpaid_period() {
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
    let todo = || crate::market_todos::find(&c, "cat", false, end(), "daily_short");
    assert_eq!(todo()["deadlineMs"], end() + DAY_MS);
    assert_eq!(todo()["amountUnits"], top["shortfallUnits"]);
    hold(&c);
    assert_eq!(todo()["amountUnits"], top["shortfallUnits"]);
    assert_eq!(todo()["deadlineMs"], end() + DAY_MS);
    pass(&c, end() + DAY_MS);
    for id in ids {
        assert_eq!(sub(&c, &id).unwrap().end_reason.as_deref(), Some("balance"));
    }
}

#[test]
fn bell_combines_next_week_and_clears_after_funding() {
    use crate::market_todos::find;
    let (c, _) = purchases(2, 30);
    let now = end() - 2 * DAY_MS;
    monthly(&c, "client_host", end() + DAY_MS);
    let get = |who, kind| find(&c, who, false, now, kind);
    assert!(find(&c, "cat", false, end() - WEEK_MS - 1, "daily_short").is_null());
    let item = get("cat", "daily_short");
    assert_eq!(item["amountUnits"], units(80 * USD));
    assert_eq!(item["deadlineMs"], end());
    assert_eq!(item["count"], 3);
    assert!(get("cat", "lease_short").is_null());
    assert!(get("ann", "daily_short").is_null());
    hold(&c);
    // The older monthly contract still follows the old review policy.
    assert_eq!(get("cat", "daily_short")["amountUnits"], units(60 * USD));
    assert_eq!(get("cat", "daily_short")["count"], 2);
    release(&c);
    fund(&c, "cat", 60);
    let lease = get("cat", "lease_short");
    assert_eq!(lease["amountUnits"], units(20 * USD));
    assert_eq!(lease["deadlineMs"], end() + DAY_MS);
    assert!(get("seller", "lease_short").is_null());
    fund(&c, "cat", 20);
    assert!(get("cat", "lease_short").is_null());
    assert!(get("cat", "daily_short").is_null());
}

#[test]
fn daily_topup_todo_survives_review_of_either_party() {
    for (code, user) in [
        ("wallet_projection_mismatch", "cat"),
        ("provider_liability_mismatch", "seller"),
    ] {
        let (c, _) = purchases(1, 5);
        crate::market_reconcile::case_tx(&c, code, "test", user, &time(T).unwrap()).unwrap();
        let at = end() - DAY_MS;
        let gap = || crate::market_todos::find(&c, "cat", false, at, "daily_short");
        assert_eq!(gap()["amountUnits"], units(40 * USD));
        fund(&c, "cat", 40);
        assert!(gap().is_null());
    }
}

#[test]
fn bell_shows_locked_terms_until_confirmation_or_cancellation() {
    let (c, ids) = purchases(2, 200);
    let ts = end() - DAY_MS;
    c.execute(
        "UPDATE share_daily_subscriptions SET renewal_rate_milli=60",
        [],
    )
    .unwrap();
    let todo = |who| crate::market_todos::find(&c, who, false, ts, "daily_confirm");
    assert_eq!(todo("cat")["objectId"], ids[0]);
    assert_eq!(todo("cat")["deadlineMs"], end());
    assert!(todo("seller").is_null());
    orders::confirm_renewal(&c, &buyer("cat"), &ids[0], 60, &[], None, ts).unwrap();
    assert_eq!(todo("cat")["objectId"], ids[1]);
    let second = sub(&c, &ids[1]).unwrap();
    orders::set_next(&c, &buyer("cat"), &second.id, 0, None, second.revision, ts).unwrap();
    assert!(todo("cat").is_null());
}
