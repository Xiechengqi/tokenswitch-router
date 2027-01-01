use super::*;
use crate::market_wallet::{
    capture_hold_tx, credit_verified_topup_tx, credit_wallet_from_liability_tx, debit_available_tx,
    release_hold_tx, reserve_wallet_tx, wallet_snapshot_tx,
};

const Z: &str = "2026-10-01T00:00:00Z";
const OFFSET: &str = "2026-10-01T23:59:59.999+00:00";
const NEXT: &str = "2026-10-02T00:00:00+00:00";

pub(super) fn topup(c: &Connection, user: &str, id: &str, time: &str) -> String {
    credit_verified_topup_tx(c, user, id, 100, id, time)
        .unwrap()
        .id
}

pub(super) fn debit(
    c: &Connection,
    source: &str,
    id: &str,
    action: &str,
    amount: i64,
    time: &str,
) -> String {
    debit_available_tx(
        c,
        "buyer",
        amount,
        "unfulfilled",
        id,
        source,
        id,
        action,
        time,
    )
    .unwrap()
    .id
}

fn bills(c: &Connection, user: &str) -> Vec<WalletTransactionView> {
    let page = wallet_transactions_tx(c, user, None).unwrap();
    assert_eq!(page.next_cursor, None);
    assert!(page.items.iter().all(|item| item.delta_units != 0));
    let posted = wallet_snapshot_tx(c, user).unwrap().posted_units;
    assert_eq!(
        page.items.iter().map(|i| i.delta_units).sum::<i64>(),
        posted
    );
    page.items
}

#[test]
fn client_cover_is_seller_income_without_a_buyer_link() {
    let c = crate::test_support::database().unwrap();
    let net = crate::market_platform_contracts::client_cover::tests::covered_hour(&c);
    c.execute("UPDATE online_client_leases SET host_label='east'", [])
        .unwrap();
    for rows in [
        bills(&c, "provider"),
        recent_journals_tx(&c, "provider").unwrap(),
    ] {
        assert_eq!(rows.len(), 1);
        let item = &rows[0];
        assert_eq!(item.kind, Kind::EarningConversion);
        assert_eq!(item.market, Some(Market::Client));
        assert_eq!(item.title.as_deref(), Some("east"));
        assert_eq!(item.delta_units, net);
        assert!(item.target_id.is_none());
    }
    let buyer = bills(&c, "buyer");
    assert!(buyer.iter().all(|r| r.action != "platform_cover"));
    let refund = buyer.iter().find(|r| r.kind == Kind::ClientRefund).unwrap();
    assert_eq!(refund.target_id.as_deref(), Some("lease:installation-1"));
    assert!(refund.delta_units > net);
}

#[test]
fn a_reclaim_compensation_has_its_own_name_in_the_tenants_bill() {
    let c = crate::client_market_termination::paid_reclaim();
    let items = bills(&c, "buyer");
    let paid: Vec<_> = items
        .iter()
        .filter(|r| r.kind == Kind::ClientReclaimPay)
        .collect();
    // The seller's part and the platform fee's part, like any dispute refund.
    assert_eq!(paid.len(), 2);
    assert_eq!(
        paid.iter().map(|r| r.delta_units).sum::<i64>(),
        1000 * 86_400
    );
    for item in paid {
        assert_eq!(item.market, Some(Market::Client));
        assert!(item.target_id.is_some() && item.title.is_some());
        assert_eq!(json!(item)["kind"], "client_reclaim_pay");
    }
    assert!(items.iter().all(|r| r.kind != Kind::ServiceDispute));
    // The seller's wallet was never touched.
    assert!(bills(&c, "provider").is_empty());
}

#[test]
fn token_requests_net_both_accounts_and_keep_refunds_and_income_separate() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "initial", Z);
    for id in ["one", "two"] {
        let hold =
            reserve_wallet_tx(&c, "buyer", "token_order", id, "generation", 100, None, Z).unwrap();
        capture_hold_tx(&c, &hold, 100, "unfulfilled", id, "token_order", id, Z).unwrap();
        debit(&c, "token_order", id, "supplement", 40, OFFSET);
    }
    let unused = reserve_wallet_tx(
        &c,
        "buyer",
        "token_order",
        "unused",
        "generation",
        500,
        None,
        Z,
    )
    .unwrap();
    release_hold_tx(&c, &unused, OFFSET).unwrap();
    credit_wallet_from_liability_tx(
        &c,
        "buyer",
        140,
        "unfulfilled",
        "one",
        "token_order",
        "one",
        "refund",
        OFFSET,
    )
    .unwrap();
    topup(&c, "another", "other-topup", Z);
    debit_available_tx(
        &c,
        "another",
        300,
        "unfulfilled",
        "sold",
        "token_order",
        "sold",
        "supplement",
        Z,
    )
    .unwrap();
    credit_wallet_from_liability_tx(
        &c,
        "buyer",
        280,
        "unfulfilled",
        "sold",
        "token_order",
        "sold",
        "credit",
        OFFSET,
    )
    .unwrap();
    debit(&c, "token_order", "three", "supplement", 10, NEXT);
    debit(&c, "voucher", "card", "issue", 55, NEXT);

    let items = bills(&c, "buyer");
    assert_eq!(items.len(), 6);
    for (kind, day, amount, count) in [
        (Kind::TokenUsage, "2026-10-01", -280, 2),
        (Kind::TokenUsage, "2026-10-02", -10, 1),
        (Kind::TokenRefund, "2026-10-01", 140, 1),
        (Kind::TokenIncome, "2026-10-01", 280, 1),
    ] {
        let item = items
            .iter()
            .find(|i| i.kind == kind && i.detail.day.as_deref() == Some(day))
            .unwrap();
        assert_eq!(item.market, Some(Market::Token));
        assert_eq!(item.delta_units, amount);
        assert_eq!(item.detail.requests, Some(count));
        assert_eq!(item.held_delta_units, if count == 2 { -200 } else { 0 });
        assert!(
            item.title.is_none() && item.target_id.is_none() && item.counterparty_email.is_none()
        );
    }
    let other = bills(&c, "another");
    assert_eq!(other.len(), 2);
    assert!(
        other
            .iter()
            .any(|i| i.kind == Kind::TokenUsage && i.delta_units == -300)
    );
    let raw = recent_journals_tx(&c, "buyer").unwrap();
    assert!(raw.iter().all(|r| r.detail.day.is_none()));
    assert_eq!(raw.iter().filter(|r| r.kind == Kind::Reserved).count(), 3);
    assert_eq!(raw.iter().filter(|r| r.kind == Kind::Released).count(), 1);
    assert_eq!(raw.iter().filter(|r| r.kind == Kind::TokenUsage).count(), 5);
}

pub(super) fn daily_share(c: &Connection, id: &str, name: &str) {
    c.execute(
        "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,
         subdomain,app_type,enabled_codex,token_limit,parallel_limit,tokens_used,requests_count,
         share_status,created_at,expires_at,user_grants_json,bindings_json,
         supported_user_token_periods_json,config_revision,updated_at,
         share_access_policy_version,runtime_refreshed_at)
         VALUES(?1,?1,'client',?1,'seller@example.org',?2,'codex',1,-1,8,0,0,
         'active',?3,'9999-12-31T23:59:59Z','{}','{}','[]',1,?3,?4,?3)",
        params![
            id,
            name,
            Z,
            i64::from(crate::models::GRANT_CAPABILITY_CONTRACT_VERSION)
        ],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,
         provider_email,app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,
         status,created_ms,updated_ms)
         VALUES(?1,?1,'client','seller','seller@example.org','codex','openai',100,5,1,'active',1,1)",
        params![id],
    ).unwrap();
    c.execute(
        "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,
         buyer_user_id,buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
         VALUES('sub-'||?1,'paid',?1,?1,'client','buyer','buyer@example.org','seller',?1,'active',1,1)",
        params![id],
    ).unwrap();
}

#[test]
fn share_purchases_keep_their_own_quota_and_daily_credits_group_by_share() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "initial", Z);
    daily_share(&c, "a", "studio-pro");
    daily_share(&c, "b", "studio-lite");
    for (id, share, seq, kind, quota) in [
        ("first", "a", 1, "base", 30),
        ("second", "a", 2, "base", 20),
        ("extra", "a", 2, "expand", 5),
        ("another", "b", 1, "base", 15),
    ] {
        let action = if id == "second" { "debit" } else { "capture" };
        let journal = debit(&c, "share_daily", id, action, quota * 8640, Z);
        c.execute(
            "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,
             period_seq,kind,daily_usd,rate_milli,first_day,days,amount_units,commission_bps,
             commission_version,request_key,debit_journal_id,status,applied_ms,created_ms,updated_ms)
             VALUES(?1,'sub-'||?2,'buyer','seller',?3,?4,?5,1,1,1,?5*8640,0,1,?1,?6,'active',1,1,1)",
            params![id, share, seq, kind, quota, journal],
        ).unwrap();
        let refund = if id == "extra" { "claim" } else { "refund" };
        for (user, action, amount) in [("seller", "credit", 200), ("buyer", refund, 50)] {
            credit_wallet_from_liability_tx(
                &c,
                user,
                amount,
                "unfulfilled",
                id,
                "share_daily_day",
                &format!("{id}:1"),
                action,
                OFFSET,
            )
            .unwrap();
        }
    }
    let buyer = bills(&c, "buyer");
    let studio: Vec<_> = buyer
        .iter()
        .filter(|i| i.title.as_deref() == Some("studio-pro"))
        .collect();
    assert_eq!(studio.len(), 4);
    for (kind, quota) in [
        (Kind::SharePayment, 30),
        (Kind::ShareRenewal, 20),
        (Kind::ShareExpand, 5),
    ] {
        let item = studio.iter().find(|i| i.kind == kind).unwrap();
        assert_eq!(item.target_id.as_deref(), Some("sub-a"));
        assert_eq!(item.detail.daily_usd, Some(quota));
        assert_eq!(item.detail.day, None);
        assert_eq!(item.delta_units, -quota * 8640);
    }
    let refund = studio.iter().find(|i| i.kind == Kind::ShareRefund).unwrap();
    assert_eq!(refund.delta_units, 150);
    assert_eq!(refund.target_id.as_deref(), Some("sub-a"));
    assert_eq!(refund.detail.day.as_deref(), Some("2026-10-01"));
    let seller = bills(&c, "seller");
    assert_eq!(seller.len(), 2);
    for (name, amount) in [("studio-pro", 600), ("studio-lite", 200)] {
        let item = seller
            .iter()
            .find(|i| i.title.as_deref() == Some(name))
            .unwrap();
        assert_eq!(item.kind, Kind::ShareIncome);
        assert_eq!(item.market, Some(Market::Share));
        assert_eq!(item.delta_units, amount);
        assert_eq!(item.detail.day.as_deref(), Some("2026-10-01"));
        assert!(item.target_id.is_none() && item.counterparty_email.is_none());
        let json = serde_json::to_string(item).unwrap();
        assert!(!json.contains("buyer") && !json.contains("sub-"));
    }
}

// Seven-day lots bought in October. Only the refunds hit the buyer in November.
pub(super) fn share_refunds(c: &Connection) {
    topup(c, "buyer", "initial", Z);
    daily_share(c, "a", "studio-pro");
    daily_share(c, "b", "studio-lite");
    for (id, share, kind) in [
        ("a", "a", "base"),
        ("extra", "a", "expand"),
        ("b", "b", "base"),
    ] {
        let journal = debit(c, "share_daily", id, "capture", 604_800, Z);
        c.execute(
            "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,
             period_seq,kind,daily_usd,rate_milli,first_day,days,amount_units,commission_bps,
             commission_version,request_key,debit_journal_id,status,applied_ms,created_ms,updated_ms)
             VALUES(?1,'sub-'||?2,'buyer','seller',1,?3,10,1,20756,7,604800,0,1,?1,?4,'active',1,1,1)",
            params![id, share, kind, journal],
        ).unwrap();
    }
    for (minute, (lot, day, action, down, amount)) in [
        ("a", 20756, "refund", Some(36), 864),
        ("b", 20756, "refund", Some(72), 1728),
        ("a", 20757, "refund", Some(108), 2592),
        ("extra", 20757, "refund", Some(36), 864),
        ("a", 20757, "claim", None, 83_808),
        ("a", 20758, "refund", Some(0), 86_400),
        ("extra", 20758, "refund", Some(0), 86_400),
        ("a", 20759, "refund", Some(0), 86_400),
        ("extra", 20759, "refund", None, 864),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(seconds) = down {
            c.execute(
                "INSERT INTO share_daily_settlements(lot_id,day,subscription_id,fee_units,service_seconds,
                 down_seconds,quota_usd,usage_source,refund_units,commission_units,payout,unlock_ms,settled_ms)
                 SELECT id,?2,subscription_id,86400,CASE WHEN ?3=0 THEN 0 ELSE 3600 END,
                     ?3,10,'none',?4,0,CASE WHEN ?4=86400 THEN 'none' ELSE 'pending' END,1,1
                 FROM share_daily_lots WHERE id=?1",
                params![lot, day, seconds, amount],
            ).unwrap();
        }
        credit_wallet_from_liability_tx(
            c,
            "buyer",
            amount,
            "unfulfilled",
            lot,
            "share_daily_day",
            &format!("{lot}:{day}"),
            action,
            &format!("2026-11-01T00:{minute:02}:00Z"),
        )
        .unwrap();
    }
}

#[test]
fn refunds_separate_service_days_and_reasons_while_reconciling_the_posting_day() {
    let c = crate::test_support::database().unwrap();
    share_refunds(&c);
    let refunds: Vec<_> = bills(&c, "buyer")
        .into_iter()
        .filter(|r| r.source_kind == "share_daily_day")
        .collect();
    assert_eq!(refunds.len(), 5);
    assert_eq!(refunds.iter().map(|r| r.delta_units).sum::<i64>(), 349_920);
    for r in &refunds {
        assert_eq!(r.market, Some(Market::Share));
        assert_eq!(r.detail.day.as_deref(), Some("2026-11-01"));
    }
    let [fallback, unused, claim, single, many] = refunds.as_slice() else {
        unreachable!()
    };
    assert_eq!(many.kind, Kind::ShareDownRefund);
    assert_eq!(many.delta_units, 2592);
    assert_eq!(
        json!(many.detail),
        json!({"day":"2026-11-01","serviceDay":"2026-10-30","shares":2})
    );
    assert!(many.title.is_none() && many.target_id.is_none());
    for r in [single, claim, unused, fallback] {
        assert_eq!(r.title.as_deref(), Some("studio-pro"));
        assert_eq!(r.target_id.as_deref(), Some("sub-a"));
    }
    assert_eq!(single.kind, Kind::ShareDownRefund);
    assert_eq!(single.delta_units, 3456);
    assert_eq!(
        json!(single.detail),
        json!({"day":"2026-11-01","serviceDay":"2026-10-31","downSeconds":108})
    );
    // The shorter interruption was posted last. Its journal must represent the bill.
    assert_eq!(single.created_at, "2026-11-01T00:03:00Z");
    assert_eq!(claim.kind, Kind::ShareClaimRefund);
    assert_eq!(claim.delta_units, 83_808);
    assert_eq!(
        json!(claim.detail),
        json!({"day":"2026-11-01","serviceDay":"2026-10-31"})
    );
    assert_eq!(unused.kind, Kind::ShareUnusedRefund);
    assert_eq!(unused.delta_units, 259_200);
    assert_eq!(json!(unused.detail), json!({"day":"2026-11-01","days":2}));
    assert_eq!(fallback.kind, Kind::ShareRefund);
    assert_eq!(fallback.delta_units, 864);
    assert_eq!(json!(fallback.detail), json!({"day":"2026-11-01"}));

    let raw: Vec<_> = recent_journals_tx(&c, "buyer")
        .unwrap()
        .into_iter()
        .filter(|r| r.source_kind == "share_daily_day")
        .collect();
    assert_eq!(raw.len(), 9);
    assert_eq!(raw.iter().map(|r| r.delta_units).sum::<i64>(), 349_920);
    assert!(raw.iter().all(|r| json!(r.detail) == json!({})));
    assert_eq!(raw[5].id, single.id);
    for (kind, count) in [
        (Kind::ShareDownRefund, 4),
        (Kind::ShareUnusedRefund, 3),
        (Kind::ShareClaimRefund, 1),
        (Kind::ShareRefund, 1),
    ] {
        assert_eq!(raw.iter().filter(|r| r.kind == kind).count(), count);
    }
}

#[test]
fn daily_income_includes_platform_cover_without_buyer_or_refund_details() {
    let c = crate::test_support::database().unwrap();
    share_refunds(&c);
    let at = "2026-11-03T00:05:00Z";
    credit_wallet_from_liability_tx(
        &c,
        "seller",
        85_536,
        "unfulfilled",
        "a",
        "share_daily_day",
        "a:20756",
        "credit",
        at,
    )
    .unwrap();
    crate::market_wallet::credit_daily_cover_tx(&c, "seller", 864, "a:20756", at).unwrap();
    let seller = bills(&c, "seller");
    assert_eq!(seller.len(), 1);
    assert_eq!(seller[0].delta_units, 86_400);
    assert_eq!(json!(seller[0].detail), json!({"day":"2026-11-03"}));
    let raw = recent_journals_tx(&c, "seller").unwrap();
    assert_eq!(raw.len(), 2);
    for r in seller.iter().chain(&raw) {
        assert_eq!(r.kind, Kind::ShareIncome);
        assert_eq!(r.title.as_deref(), Some("studio-pro"));
        assert!(r.target_id.is_none() && r.counterparty_email.is_none());
        let data = json!(r).to_string();
        assert!(!data.contains("buyer") && !data.contains("sub-a"));
    }
}

#[test]
fn client_period_and_refund_link_to_the_buyers_record() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "initial", Z);
    let journal = debit(&c, "platform_period", "period", "capture", 500, Z);
    c.execute(
        "INSERT INTO client_market_rental_identities(id,installation_id,buyer_user_id,
         provider_user_id,client_subdomain,provenance,created_at)
         VALUES('lease:example','example','buyer','seller','east','order_snapshot',?1)",
        params![Z],
    )
    .unwrap();
    c.execute(
        "INSERT INTO market_platform_contracts(id,product_kind,product_ref,trial_scope_ref,
         quote_id,request_fingerprint,buyer_user_id,provider_user_id,offer_revision,
         billing_model,cycle_price_minor,renewal_policy,status,created_at,updated_at)
         VALUES('contract','client_host','example','example','quote','fingerprint',
         'buyer','seller',1,'calendar_month',100,'manual','active',?1,?1)",
        params![Z],
    )
    .unwrap();
    c.execute(
        "INSERT INTO market_platform_periods(id,contract_id,sequence,period_start,period_end,
         settled_through_at,amount_units,debit_journal_id,debited_at,status,created_at,updated_at)
         VALUES('period','contract',1,?1,?2,?1,500,?3,?1,'open',?1,?1)",
        params![Z, NEXT, journal],
    )
    .unwrap();
    credit_wallet_from_liability_tx(
        &c,
        "buyer",
        123,
        "unfulfilled",
        "period",
        "platform_termination",
        "contract",
        "refund_current_month",
        OFFSET,
    )
    .unwrap();
    let items = bills(&c, "buyer");
    for kind in [Kind::ClientPayment, Kind::ClientRefund] {
        let item = items.iter().find(|i| i.kind == kind).unwrap();
        assert_eq!(item.market, Some(Market::Client));
        assert_eq!(item.title.as_deref(), Some("east"));
        assert_eq!(item.target_id.as_deref(), Some("lease:example"));
    }
    let now = chrono::DateTime::parse_from_rfc3339(Z)
        .unwrap()
        .timestamp_millis();
    assert!(upcoming_tx(&c, "buyer", now).unwrap().is_null());
    c.execute(
        "UPDATE market_platform_contracts SET renewal_policy='automatic',
        current_period_sequence=1, paid_started_at=?1 WHERE id='contract'",
        params![Z],
    )
    .unwrap();
    assert!(upcoming_tx(&c, "seller", now).unwrap().is_null());
    let plan = upcoming_tx(&c, "buyer", now).unwrap();
    let entry = &plan["items"][0];
    assert_eq!(entry["title"], "east");
    assert_eq!(entry["targetId"], "lease:example");
    assert_eq!(entry["kind"], "client_renewal");
    assert_eq!(entry["remainingUnits"], "-377");
    assert_eq!(plan["recentTokenSpend"], false);
    c.execute("INSERT INTO token_market_daily(audience,subject,share_id,model,start_day,settlement_day,requests,
        successes,shortfalls,cancelled,dropped,cache_reads,inputs,shortfall_units,gross,fee,pending,disputed,credited)
        VALUES('buyer','buyer','','m',?1,?1,1,1,0,0,0,0,0,0,1,0,0,0,0)",
        params![now / 86_400_000 - 6]).unwrap();
    assert_eq!(
        upcoming_tx(&c, "buyer", now).unwrap()["recentTokenSpend"],
        true
    );
    assert!(
        upcoming_tx(&c, "buyer", now + 86_400_000)
            .unwrap()
            .is_null()
    );
    // A rental of a whole Client goes by the machine's own address everywhere
    // else, not by the internal alias frozen in the audit record.
    c.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    c.execute(
        "INSERT INTO online_client_leases(id,installation_id,quote_id,buyer_id,tenant_email,
         seller_id,alias,state,sequence,grant_until,created_at,host_label)
         VALUES('example','machine','quote','buyer','buyer@example.test','seller',
         'east','active',1,0,0,'hostnode')",
        [],
    )
    .unwrap();
    assert!(
        bills(&c, "buyer")
            .iter()
            .filter(|i| i.market == Some(Market::Client))
            .all(|i| i.title.as_deref() == Some("hostnode"))
    );
}

#[test]
fn wallet_history_is_owner_scoped_and_never_splits_a_day() {
    let c = crate::test_support::database().unwrap();
    let mut expected = std::collections::HashSet::new();
    for (stamp, n) in [
        (NEXT, 2),
        (OFFSET, 47),
        (Z, 3),
        ("2026-06-01T00:00:00Z", 55),
        ("2025-12-01T23:59:59+00:00", 1),
    ] {
        for i in 0..n {
            expected.insert(topup(&c, "buyer", &format!("{stamp}-{i}"), stamp));
        }
    }
    let other_id = topup(&c, "other", "other-order", "2026-09-30T23:59:59Z");
    let mut cursor = None;
    for (count, before) in [
        (52, Some("2026-10-01")),
        (55, Some("2026-06-01")),
        (1, None),
    ] {
        let page = wallet_transactions_tx(&c, "buyer", cursor).unwrap();
        assert_eq!(page.items.len(), count);
        assert_eq!(page.next_cursor.as_deref(), before);
        for item in page.items {
            assert_eq!(item.delta_units, 8_640_000);
            assert!(expected.remove(&item.id));
        }
        cursor = before;
    }
    assert!(expected.is_empty());
    assert_eq!(bills(&c, "other")[0].id, other_id);
    for invalid in [other_id.as_str(), "2026-02-30", "2026-1-01", ""] {
        assert!(matches!(wallet_transactions_tx(&c, "buyer", Some(invalid)),
            Err(AppError::BadRequest(message)) if message.contains("YYYY-MM-DD")));
    }
}

#[test]
fn even_a_page_of_only_reservations_advances_after_31_active_days() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "initial", "2025-01-01T00:00:00Z");
    for day in 1..=31 {
        let time = format!("2026-10-{day:02}T00:00:00Z");
        let hold = reserve_wallet_tx(
            &c,
            "buyer",
            "token_order",
            &time,
            "generation",
            15,
            None,
            &time,
        )
        .unwrap();
        release_hold_tx(&c, &hold, &time).unwrap();
    }
    let page = wallet_transactions_tx(&c, "buyer", None).unwrap();
    assert!(page.items.is_empty());
    assert_eq!(page.next_cursor.as_deref(), Some("2026-10-01"));
    let last = wallet_transactions_tx(&c, "buyer", page.next_cursor.as_deref()).unwrap();
    assert_eq!(last.items.len(), 1);
    assert!(last.next_cursor.is_none());
}

#[test]
fn both_date_seeks_and_day_range_use_the_subject_index() {
    let c = crate::test_support::database().unwrap();
    for (sql, args, seeks) in [
        (PREVIOUS_DAY, params!["buyer", AFTER_HISTORY], 2),
        (
            DAY_ENTRIES.as_str(),
            params!["buyer", "2026-10-01", "2026-10-02", false],
            1,
        ),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<db::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert_eq!(
            plan.lines()
                .filter(|line| {
                    line.contains("SEARCH")
                        && line.contains("idx_market_journal_postings_subject")
                        && line.contains("created_at")
                })
                .count(),
            seeks,
            "{plan}"
        );
        assert!(!plan.contains("SCAN j "), "{plan}");
        if sql == DAY_ENTRIES.as_str() {
            assert_settlement_lookup(&plan);
        }
    }
}

pub(super) fn assert_settlement_lookup(plan: &str) {
    assert!(
        plan.lines().any(|line| line
            .contains("SEARCH d USING INDEX sqlite_autoindex_share_daily_settlements_1")
            && line.contains("lot_id=? AND day=?")),
        "{plan}"
    );
}

#[test]
fn twenty_thousand_token_charges_return_one_row() {
    let c = crate::test_support::database().unwrap();
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<20000)
         INSERT INTO market_journal_transactions
            (id,source_kind,source_id,action,asset_code,fingerprint,created_at)
         SELECT lower(hex(randomblob(16))),'token_order','o'||((i+1)/2),
                CASE i%2 WHEN 1 THEN 'capture' ELSE 'supplement' END,
                'USD','fixture','2026-10-01T12:00:00Z' FROM n;
         INSERT INTO market_journal_postings
            (id,journal_id,account_kind,subject_id,asset_code,signed_units,created_at)
         SELECT id||'w',id,CASE action WHEN 'capture' THEN 'wallet_held' ELSE 'wallet_available' END,
                'buyer','USD',100,created_at FROM market_journal_transactions
         UNION ALL
         SELECT id||'u',id,'unfulfilled',source_id,'USD',-100,created_at
            FROM market_journal_transactions;
         INSERT INTO market_journal_seals(journal_id,posting_count,sealed_at)
            SELECT id,2,created_at FROM market_journal_transactions;"
    ).unwrap();
    let started = std::time::Instant::now();
    let page = wallet_transactions_tx(&c, "buyer", None).unwrap();
    eprintln!("20,000 Token charges: {:?}", started.elapsed());
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].detail.requests, Some(10_000));
    assert_eq!(page.items[0].delta_units, -2_000_000);
    assert_eq!(page.items[0].held_delta_units, -1_000_000);
    assert_eq!(page.next_cursor, None);
}

// Source/action inventory of wallet writers, including historical rails. The
// variable suffixes here stand for versions, evidence references or earning IDs.
// Provider-only and commission-only postings never touch either wallet account.
#[test]
fn every_known_wallet_action_has_a_name() {
    use Kind::*;
    let cases = [
        ("topup", "credit", 1, Topup),
        ("topup", "credit_manual", 1, Topup),
        ("topup", "reverse:receipt", -1, TopupReversal),
        ("voucher", "issue", -1, VoucherIssue),
        ("voucher", "redeem", 1, VoucherRedeem),
        ("wallet_transfer", "transfer", 1, TransferIn),
        ("wallet_transfer", "transfer", -1, TransferOut),
        ("wallet_transfer_return", "return", 1, TransferReturnIn),
        ("wallet_transfer_return", "return", -1, TransferReturnOut),
        ("c2c_order", "reserve:c2c", 0, LegacyTrade),
        ("c2c_order", "release", 1, LegacyTrade),
        ("buyer_refund", "reserve:requested", 0, Reserved),
        ("buyer_refund", "capture", -1, ExternalRefund),
        ("hold", "release", 0, Released),
        ("token_order", "reserve:generation", 0, Reserved),
        ("token_order", "capture", -1, TokenUsage),
        ("token_order", "supplement", -1, TokenUsage),
        ("token_order", "refund", 1, TokenRefund),
        ("token_order", "credit", 1, TokenIncome),
        ("token_market", "debit", -1, TokenUsage),
        ("token_market", "refund", 1, TokenRefund),
        ("token_market", "credit", 1, TokenIncome),
        ("share_daily", "reserve:service", 0, Reserved),
        ("share_daily", "capture", -1, SharePayment),
        ("share_daily", "debit", -1, ShareRenewal),
        ("share_daily_day", "refund", 1, ShareRefund),
        ("share_daily_day", "claim", 1, ShareRefund),
        ("share_daily_day", "credit", 1, ShareIncome),
        ("share_addon", "reserve:activation", 0, Reserved),
        ("share_addon", "capture", -1, ShareAddon),
        ("share_addon", "refund", 1, ShareAddonRefund),
        ("share_termination", "return_unused:1", 1, ShareSeatRefund),
        (
            "share_termination",
            "return_compensation:2",
            1,
            ShareSeatRefund,
        ),
        (
            "share_compensation",
            "automatic_credit",
            1,
            ShareCompensation,
        ),
        ("client_termination", "return_unused:1", 1, ClientRefund),
        (
            "client_termination",
            "return_compensation:2",
            1,
            ClientRefund,
        ),
        ("client_termination", "return_disputed:3", 1, ClientRefund),
        (
            "client_compensation",
            "automatic_credit",
            1,
            ClientCompensation,
        ),
        ("earning_conversion", "convert", 1, EarningConversion),
        ("client_reclaim", "refund_pending:id", 1, ClientReclaimPay),
        ("service_dispute", "refund_pending:id", 1, ServiceDispute),
        ("service_dispute", "refund_available:id", 1, ServiceDispute),
        (
            "service_dispute",
            "refund_commission_pending:id",
            1,
            ServiceDispute,
        ),
        (
            "service_dispute",
            "refund_commission_revenue:id",
            1,
            ServiceDispute,
        ),
        ("platform_contract", "reserve:activation", 0, Reserved),
        ("platform_period", "capture", -1, ServicePayment),
        ("platform_period", "debit", -1, ServicePayment),
        ("platform_period", "renew", -1, ServiceRenewal),
        (
            "platform_metered_budget",
            "reserve:metered_budget",
            0,
            Reserved,
        ),
        (
            "platform_termination",
            "refund_current_month",
            1,
            ServiceRefund,
        ),
        ("metered_batch", "capture", -1, ServiceUsage),
        ("metered_accrual", "debit_and_earn", -1, ServiceUsage),
        ("monthly_segment", "refund", 1, ServiceRefund),
        ("monthly_segment", "platform_cover", 1, EarningConversion),
    ];
    for (source, action, delta, expected) in cases {
        let daily = Daily {
            renewal: source == "share_daily" && action == "debit",
            ..Daily::default()
        };
        let kind = classify(source, action, delta, None, &daily);
        assert_ne!(kind, Other, "{source} {action}");
        assert_eq!(kind, expected, "{source} {action}");
    }
    assert_eq!(classify("future", "new", 1, None, &Daily::default()), Other);
    for (whole, group, initial, renewal) in [
        (true, false, ShareWhole, ShareWholeRenewal),
        (false, true, ShareGroup, ShareGroupRenewal),
    ] {
        let mut plan = Daily {
            whole,
            group,
            ..Daily::default()
        };
        assert_eq!(classify("share_daily", "capture", -1, None, &plan), initial);
        plan.renewal = true;
        assert_eq!(classify("share_daily", "debit", -1, None, &plan), renewal);
    }
}
