use super::*;
use crate::db::params;
use serde_json::json;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;
const START: &str = "2026-01-01T00:00:00Z";

fn viewer() -> Viewer<'static> {
    Viewer {
        user_id: "u",
        email: "u@example.org",
        owner: false,
    }
}

// Real columns, constraints and indices. Omit unrelated ancestors (payment channel,
// quote, etc.) of the business records under test.
fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    c.execute_batch("PRAGMA foreign_keys=OFF;
        INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,buyer_email,provider_user_id,
            entitlement_id,status,period_seq,created_ms,updated_ms)
            VALUES('a','paid','o','s','i','u','u@example.org','seller','a','active',2,1,1),
                  ('b','paid','p','t','i','u','u@example.org','seller','b','renewing',2,1,1),
                  ('c','paid','q','v','i','u','u@example.org','seller','c','pending',0,1,1);
        INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason)
            VALUES('s',500,600,'offline'),('s',700,NULL,'offline'),('t',500,NULL,'offline');
        INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,app_type,provider_type,
            total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
            VALUES('o','s','i','seller','seller@example.org','app','type',100,5,100,'closed',1,1);
        INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,limit_units,limit_period)
            VALUES('a','u','hash','label','test',1,1,10,'day');
        INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms)
            VALUES('share','a','u',1800000000001),('token','a','u',1800000000001);
        INSERT INTO market_access_requests(id,supplier_user_id,supplier_email,buyer_user_id,buyer_email,product_kind,
            pricing_kind,target_kind,target_id,target_label,status,requested_at)
            VALUES('a','u','u@example.org','b','b@example.org','share','free','share_seat','s','label','requested','2026');
        INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,
            method,instructions,state,created_at,deadline,created_ip)
            VALUES('a','l',1,'s','u',100,1,100,'USD','test','test','awaiting_payment','2026','2027','test');
        INSERT INTO market_maintenance(id,installation_id,seller,request_key,start_ms,end_ms,reason,status,created_ms,updated_ms)
            VALUES('a','i','s','req',1800000000000,1800000100000,'move','open',1,1);
        INSERT INTO online_client_leases(id,installation_id,quote_id,buyer_id,tenant_email,seller_id,alias,state,sequence,
            grant_until,created_at,reclaim_requested_at,reclaim_effective_at,reclaim_mode,reclaim_reason)
            VALUES('a','i','q','u','u@example.org','seller','alias','active',1,1800000100,1,1700000000,1800000050,'notice','need_machine');
        INSERT INTO share_daily_pools(id,provider_user_id,provider_email,plan,total_daily_usd,min_daily_usd,rate_milli,
            trial_enabled,target_daily_usd,status,closes_ms,reached_ms,bind_by_ms,created_ms)
            VALUES('a','u','u@example.org','test',50,5,100,1,10,'reached',3,2,4,1);
        INSERT INTO token_market_verifications(id,share_id,installation,market,identity,owner,binding,models,explanation,
            private_note,actor,operation,created_ms,expires_ms)
            VALUES(1,'a','i','m','k','u@example.org','b','[]','test','','u','op',1,1800000000001);
        INSERT INTO market_platform_contracts(id,product_kind,product_ref,trial_scope_ref,quote_id,request_fingerprint,
            buyer_user_id,provider_user_id,offer_revision,billing_model,daily_rate_minor,renewal_policy,status,
            suspended_at,created_at,updated_at)
            VALUES('a','share','s','t','q','f','u','seller',1,'metered',1,'manual','suspended','2026-01-01T00:00:00Z','2026','2026');
        INSERT INTO market_topup_orders(id,user_id,channel_id,channel_revision,merchant_fingerprint,merchant_order_id,
            idempotency_key,request_fingerprint,amount_minor,status,created_at,updated_at)
            VALUES('a','u','ch',1,'f','ord','req','fp',100,'review_required','2026','2026');
        PRAGMA foreign_keys=ON;").unwrap();
    c
}

fn notice(kind: &str, object: &str, payload: Value) -> Notice {
    let scope = match kind {
        "client_offline" | "client_workspace_ready" | "client_lease_reclaim_scheduled" => "user",
        "operator_alert_resolved" => "owner",
        _ => "market",
    };
    Notice {
        id: kind.into(),
        kind: kind.into(),
        object: object.into(),
        payload,
        scope: scope.into(),
        position: Some((chrono::DateTime::from_timestamp_millis(NOW).unwrap(), 1)),
        dedupe: format!("{kind}:{object}:{START}"),
    }
}

fn check(c: &Connection, n: Notice, expected: bool) {
    let ids = classify(c, &viewer(), std::slice::from_ref(&n), NOW);
    assert_eq!(ids.contains(&n.id), expected, "{} {}", n.kind, n.payload);
}

fn cases() -> Vec<Notice> {
    let mut rows = vec![
        notice(
            "share_daily_down",
            "a",
            json!({"subscriptionId":"a","role":"buyer","outageSinceMs":700}),
        ),
        notice("share_daily_paused", "b", json!({"periodSeq":2})),
        notice("share_daily_paused", "c", json!({"waitingStart":true})),
        notice("market_access_requested", "a", json!({"requestId":"a"})),
        notice(
            "voucher_order_updated",
            "a",
            json!({"role":"buyer","status":"awaiting_payment"}),
        ),
        notice(
            "market_maintenance",
            "a",
            json!({"revision":1,"action":"scheduled"}),
        ),
        notice(
            "client_lease_expiring",
            "a",
            json!({"endsAt":1800000100,"term":"trial"}),
        ),
        notice(
            "client_lease_expiring",
            "a",
            json!({"endsAt":1800000050,"term":"reclaim"}),
        ),
        notice(
            "client_price_increase",
            "a",
            json!({"effectiveAt":1800000100}),
        ),
        notice("client_workspace_ready", "a", json!({})),
        notice(
            "client_lease_reclaim_scheduled",
            "a",
            json!({"effectiveAt":1800000050}),
        ),
        notice(
            "share_pool_reached",
            "a",
            json!({"poolId":"a","role":"provider"}),
        ),
        notice(
            "token_source_expiring",
            "a",
            json!({"expiresMs":NOW+1,"verificationId":1}),
        ),
        notice(
            "wallet_low_runway",
            "a",
            json!({"contractId":"a","runwaySeconds":100}),
        ),
        notice(
            "renewal_upcoming_shortfall",
            "a",
            json!({"renewsAt":"2099-01-01T00:00:00Z"}),
        ),
        notice(
            "contract_suspended",
            "a",
            json!({"suspensionStartedAt":START}),
        ),
        notice("contract_terminating_soon", "a", json!({"contractId":"a"})),
    ];
    for kind in ["share_daily_renewal", "share_daily_renewal_short"] {
        rows.push(notice(kind, "a", json!({"atMs":NOW+1,"periodSeq":2})));
    }
    for kind in ["share_daily_quota_used", "share_daily_quota_low"] {
        rows.push(notice(kind, "a", json!({"day":NOW/DAY})));
    }
    for kind in ["token_key_limit_low", "token_key_limit_used"] {
        rows.push(notice(
            kind,
            "a",
            json!({"periodStart":(NOW/DAY).to_string(),"limitUnits":"10"}),
        ));
    }
    for kind in ["share_daily_claim", "token_claim"] {
        rows.push(notice(
            kind,
            "a",
            json!({"role":"provider","stage":"opened","claimId":"a"}),
        ));
    }
    for kind in [
        "client_lease_down",
        "client_lease_exit_free",
        "client_lease_changed",
        "client_ai_unreachable",
        "topup_payment_not_found",
        "topup_review_required",
    ] {
        rows.push(notice(kind, "a", json!({})));
    }
    rows
}

#[test]
fn every_business_rule_requires_the_object_and_positive_evidence() {
    let c = fixture();
    for n in cases() {
        check(&c, n, false);
    }
    c.execute_batch(
        "UPDATE share_daily_subscriptions SET status='ended';
        UPDATE token_market_keys SET revoked_ms=1;
        UPDATE market_claim_feedback SET response='refund';
        UPDATE market_access_requests SET status='approved';
        UPDATE market_voucher_orders SET state='expired';
        UPDATE market_maintenance SET status='void',revision=revision+1;
        UPDATE online_client_leases SET cutoff_at=1800000000;
        UPDATE share_daily_pools SET status='failed',end_reason='not_delivered',ended_ms=5;
        UPDATE token_market_verifications SET expires_ms=1800000000002;
        UPDATE market_platform_contracts SET status='ended';
        UPDATE market_topup_orders SET status='cancelled';",
    )
    .unwrap();
    for n in cases() {
        check(&c, n, true);
    }
    let empty = crate::test_support::database().unwrap();
    for n in cases() {
        check(&empty, n, false);
    }
    for kind in [
        "share_daily_renewal",
        "share_daily_renewal_short",
        "share_daily_quota_used",
        "client_price_increase",
        "token_source_expiring",
        "renewal_upcoming_shortfall",
        "client_lease_expiring",
    ] {
        check(
            &empty,
            notice(
                kind,
                "missing",
                json!({"atMs":NOW-1,"periodSeq":1,"day":1,"endsAt":1,"term":"trial",
            "effectiveAt":1,"expiresMs":1,"verificationId":1,"renewsAt":START}),
            ),
            false,
        );
    }
}

#[test]
fn exact_outage_for_all_parts_including_seller_notices() {
    let c = fixture();
    let a = json!({"subscriptionId":"a","outageSinceMs":500});
    let b = json!({"subscriptionId":"b","outageSinceMs":500});
    let group = |items| {
        notice(
            "share_daily_down",
            "a",
            json!({"role":"buyer","items":items}),
        )
    };
    check(&c, notice("share_daily_down", "a", a.clone()), true);
    check(&c, group(json!([a, b])), false);
    c.execute_batch("UPDATE share_daily_outages SET ended_ms=600 WHERE share_id='t'")
        .unwrap();
    check(&c, group(json!([a, b])), true);
    for bad in [
        json!([]),
        json!([a, {}]),
        json!([a,{"subscriptionId":"z","outageSinceMs":500}]),
        json!("bad"),
    ] {
        check(&c, group(bad), false);
    }
    let provider = notice(
        "share_daily_down",
        "s",
        json!({"role":"provider","shareId":"s","outageSinceMs":500}),
    );
    check(
        &c,
        notice("share_daily_down", "s", provider.payload.clone()),
        false,
    );
    let seller = Viewer {
        user_id: "seller",
        email: "seller@example.org",
        owner: false,
    };
    assert!(classify(&c, &seller, &[provider], NOW).contains("share_daily_down"));
    check(
        &c,
        notice(
            "share_daily_down",
            "s",
            json!({"role":"provider","shareId":"s","outageSinceMs":501}),
        ),
        false,
    );
}

#[test]
fn a_shortfall_batch_needs_evidence_for_every_subscription() {
    let c = fixture();
    let batch = |key: &str, at: i64| {
        let mut n = notice(
            "share_daily_renewal_short",
            "a",
            json!({"subscriptionId":"a","count":2,"periodSeq":1,"atMs":at,"role":"buyer"}),
        );
        n.dedupe = format!("share_daily:a:share_daily_renewal_short:{key}");
        n
    };
    // The first subscription has renewed. The second is still on period 2.
    check(&c, batch("|a:1|b:2|", NOW + 1), false);
    check(&c, batch("|a:1|b:1|", NOW + 1), true);
    check(&c, batch("|a:1|b:2|", NOW), true);
    for key in [
        "",
        "|a:1|",
        "|a:1|a:1|",
        "|a:1|other:2|",
        "|a:1|b:x|",
        "|a:2|b:2|",
    ] {
        check(&c, batch(key, NOW), false);
    }
    c.execute_batch("UPDATE share_daily_subscriptions SET buyer_user_id='other' WHERE id='b'")
        .unwrap();
    check(&c, batch("|a:1|b:2|", NOW), false);
}

#[test]
fn time_units_versions_and_cancellations() {
    let c = fixture();
    for (kind, p) in [
        ("share_daily_renewal", json!({"periodSeq":2,"atMs":NOW})),
        (
            "share_daily_renewal_short",
            json!({"periodSeq":1,"atMs":NOW+1}),
        ),
        ("share_daily_paused", json!({"periodSeq":2})),
        ("share_daily_quota_low", json!({"day":NOW/DAY-1})),
        (
            "token_key_limit_low",
            json!({"periodStart":(NOW/DAY-1).to_string(),"limitUnits":"10"}),
        ),
        (
            "token_key_limit_used",
            json!({"periodStart":(NOW/DAY).to_string(),"limitUnits":"11"}),
        ),
        (
            "client_lease_expiring",
            json!({"term":"monthly","endsAt":1800000050}),
        ),
        (
            "client_lease_expiring",
            json!({"term":"reclaim","endsAt":1800000000}),
        ),
        ("client_price_increase", json!({"effectiveAt":1800000000})),
        ("renewal_upcoming_shortfall", json!({"renewsAt":START})),
        (
            "contract_suspended",
            json!({"suspensionStartedAt":"2025-01-01T00:00:00Z"}),
        ),
    ] {
        check(&c, notice(kind, "a", p), true);
    }
    c.execute_batch(
        "UPDATE online_client_leases SET reclaim_cancelled_at=1800000000;
        UPDATE market_maintenance SET revision=2;
        UPDATE market_claim_feedback SET deadline_ms=1800000000000 WHERE market='share';
        UPDATE market_claim_feedback SET closed_ms=1 WHERE market='token';
        UPDATE market_topup_orders SET status='credited';
        UPDATE market_platform_contracts SET suspended_at='2026-01-02T00:00:00Z';",
    )
    .unwrap();
    for n in cases().into_iter().filter(|n| {
        matches!(
            n.kind.as_str(),
            "market_maintenance"
                | "client_lease_reclaim_scheduled"
                | "token_claim"
                | "share_daily_claim"
                | "topup_review_required"
                | "topup_payment_not_found"
                | "contract_terminating_soon"
        ) || n.payload["term"] == "reclaim"
    }) {
        check(&c, n, true);
    }
    check(
        &c,
        notice(
            "client_lease_expiring",
            "a",
            json!({"term":"trial","endsAt":1800000100}),
        ),
        false,
    );
    check(
        &c,
        notice(
            "token_claim",
            "a",
            json!({"role":"provider","stage":"reminder","claimId":"a"}),
        ),
        true,
    );
    check(
        &c,
        notice(
            "market_maintenance",
            "a",
            json!({"revision":1,"action":"cancelled"}),
        ),
        false,
    );
    c.execute_batch("UPDATE market_maintenance SET end_ms=start_ms;")
        .unwrap();
    check(
        &c,
        notice(
            "market_maintenance",
            "a",
            json!({"revision":2,"action":"reminder"}),
        ),
        true,
    );
    let refunded = fixture();
    refunded
        .execute_batch(
            "UPDATE market_topup_orders SET status='expired',refund_reference='refund_1',
        refunded_at='2026-01-01T00:00:00Z'",
        )
        .unwrap();
    check(
        &refunded,
        notice("topup_review_required", "a", json!({})),
        true,
    );
}

#[test]
fn missing_or_invalid_fields_results_and_unrelated_orders_remain_current() {
    let c = fixture();
    c.execute_batch(
        "UPDATE market_claim_feedback SET closed_ms=1;
        UPDATE market_topup_orders SET user_id='other',status='credited';
        UPDATE market_maintenance SET status='cancelled';",
    )
    .unwrap();
    for (kind, p) in [
        ("voucher_order_updated", json!({"role":"buyer"})),
        (
            "voucher_order_updated",
            json!({"role":"seller","status":"paid"}),
        ),
        (
            "voucher_order_updated",
            json!({"role":"buyer","status":"nonsense"}),
        ),
        ("share_daily_down", json!({"subscriptionId":"a"})),
        (
            "share_daily_renewal",
            json!({"periodSeq":1,"atMs":"yesterday"}),
        ),
        ("share_daily_paused", json!({})),
        ("share_daily_quota_used", json!({"day":"0"})),
        (
            "token_key_limit_used",
            json!({"periodStart":0,"limitUnits":"11"}),
        ),
        (
            "token_key_limit_low",
            json!({"periodStart":"0","limitUnits":"NaN"}),
        ),
        (
            "token_claim",
            json!({"role":"buyer","stage":"opened","claimId":"a"}),
        ),
        (
            "share_daily_claim",
            json!({"role":"provider","stage":"manual","claimId":"a"}),
        ),
        ("market_maintenance", json!({"revision":1})),
        (
            "client_lease_expiring",
            json!({"endsAt":"1","term":"trial"}),
        ),
        ("client_price_increase", json!({"effectiveAt":false})),
        ("token_source_expiring", json!({"validUntilMs":1})),
        (
            "contract_suspended",
            json!({"suspensionStartedAt":"not-a-date"}),
        ),
        ("renewal_upcoming_shortfall", json!({"renewsAt":1})),
        ("topup_review_required", json!({})),
        ("client_console_down", json!({})),
        ("share_account_failed", json!({})),
        ("token_balance_low", json!({})),
        ("unknown", json!({})),
    ] {
        check(&c, notice(kind, "a", p), false);
    }
    let mut owner = viewer();
    owner.owner = true;
    assert!(
        classify(
            &c,
            &owner,
            &[notice("topup_payment_not_found", "a", json!({}))],
            NOW
        )
        .is_empty()
    );
    assert!(
        classify(
            &c,
            &owner,
            &[notice("operator_alert_resolved", "a", json!({}))],
            NOW
        )
        .contains("operator_alert_resolved")
    );
    check(&c, notice("operator_alert_firing", "a", json!({})), false);
}

fn transitions() -> Vec<Notice> {
    [
        "token_listing_stopped",
        "token_listing_resumed",
        "client_lease_down",
        "client_offline",
    ]
    .map(|kind| notice(kind, "a", json!({})))
    .into()
}

#[test]
fn later_events_require_same_recipient_object_and_order_even_in_one_second() {
    let c = fixture();
    for n in transitions() {
        check(&c, n, false);
    }
    for (recipient, rowid) in [("other", 2), ("u", 4)] {
        for (offset, object, kind) in [
            (0, "token_listing", "token_listing_resumed"),
            (1, "client_lease", "client_lease_back"),
        ] {
            c.execute("INSERT INTO market_notification_outbox(rowid,id,audience,recipient_user_id,event_kind,object_kind,object_id,dedupe_key,status,next_attempt_at,created_at)
                VALUES(?1,?1,'buyer',?2,?3,?4,'a',?1,'queued','2026',datetime(1800000000,'unixepoch'))",
                params![rowid+offset,recipient,kind,object]).unwrap();
        }
        c.execute("INSERT INTO user_notification_events(rowid,id,scope,recipient_email,category,event_kind,object_kind,object_id,created_at_ms)
            VALUES(?1,?1,'user',?2,'client','client_recovered','client','a',?3)",params![rowid,format!("{recipient}@example.org"),NOW]).unwrap();
        for mut n in transitions() {
            n.position = Some((chrono::DateTime::from_timestamp_millis(NOW).unwrap(), 1));
            check(&c, n, recipient == "u");
        }
    }
    for mut n in transitions() {
        n.position = Some((chrono::DateTime::from_timestamp_millis(NOW).unwrap(), 6));
        check(&c, n, false);
    }
    c.execute_batch("UPDATE user_notification_events SET event_kind='client_removed';
        UPDATE market_notification_outbox SET event_kind='token_listing_stopped' WHERE object_kind='token_listing'").unwrap();
    for mut n in transitions() {
        n.position = Some((chrono::DateTime::from_timestamp_millis(NOW - 1).unwrap(), 6));
        n.object = "missing".into();
        check(&c, n, false);
    }
    check(&c, notice("client_offline", "a", json!({})), true);
    check(&c, notice("token_listing_resumed", "a", json!({})), true);
    check(&c, notice("client_lease_down", "missing", json!({})), false);
}

#[test]
fn batch_plans_seek_business_tables_and_a_failed_lookup_does_not_end_other_rows() {
    let mut c = fixture();
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    let mut notifications = cases();
    notifications.extend(transitions());
    let _ = classify(&c, &viewer(), &notifications, NOW);
    c.query_log = None;
    let sqls = log.lock().unwrap();
    assert!(sqls.len() >= 12);
    for sql in sqls.iter() {
        assert!(sql.contains("json_each"), "{sql}");
        let count = (1..=10)
            .take_while(|i| sql.contains(&format!("?{i}")))
            .count();
        let rows = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(vec!["[]"; count], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        assert!(
            rows.iter().any(|step| step.starts_with("SEARCH ")),
            "{sql} {rows:?}"
        );
        for step in &rows {
            assert!(
                !step.starts_with("SCAN ")
                    || step.contains("VIRTUAL TABLE")
                    || step == "SCAN CONSTANT ROW",
                "{sql} {rows:?}"
            );
        }
    }
    let broken = Connection::open_in_memory().unwrap();
    check(
        &broken,
        notice(
            "share_daily_renewal",
            "a",
            json!({"atMs":NOW,"periodSeq":1}),
        ),
        false,
    );
}

#[test]
fn handlers_and_owners_cannot_inherit_other_peoples_orders_or_claims() {
    let c = fixture();
    c.execute_batch(
        "UPDATE market_claim_feedback SET seller='another',response='manual';
        UPDATE market_topup_orders SET user_id='another', status='credited';",
    )
    .unwrap();
    let mut v = viewer();
    let foreign = [
        notice("topup_review_required", "a", json!({"orderId":"a"})),
        notice(
            "token_claim",
            "a",
            json!({"claimId":"a","role":"provider","stage":"reminder"}),
        ),
        notice(
            "voucher_order_updated",
            "a",
            json!({"role":"seller","status":"disputed"}),
        ),
    ];
    for owner in [true, false] {
        v.owner = owner;
        assert!(classify(&c, &v, &foreign, NOW).is_empty());
    }
    let handler = notice(
        "voucher_order_updated",
        "a",
        json!({"role":"handler","status":"disputed"}),
    );
    v.user_id = "another";
    assert!(classify(&c, &v, std::slice::from_ref(&handler), NOW).is_empty());
    v.owner = true;
    assert!(classify(&c, &v, &[handler], NOW).contains("voucher_order_updated"));
}

#[test]
fn month_and_total_limits_do_not_roll_over_with_the_day() {
    use chrono::Datelike;
    let c = fixture();
    let first = chrono::DateTime::from_timestamp_millis(NOW)
        .unwrap()
        .date_naive()
        .with_day(1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis()
        / DAY;
    let key = |start: i64| {
        notice(
            "token_key_limit_low",
            "a",
            json!({"periodStart":start.to_string(),"limitUnits":"10"}),
        )
    };
    c.execute_batch("UPDATE token_market_keys SET limit_period='month'")
        .unwrap();
    check(&c, key(first), false);
    check(&c, key(first - 1), true);
    c.execute_batch("UPDATE token_market_keys SET limit_period='total'")
        .unwrap();
    check(&c, key(0), false);
    c.execute_batch("UPDATE token_market_keys SET limit_units=NULL")
        .unwrap();
    check(&c, key(0), true);
}
