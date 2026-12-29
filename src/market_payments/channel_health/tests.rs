use super::super::tests::{
    event, fixture_revision, fixture_topup, gateway_error, loaded, paid_order,
};
use super::*;
use Availability::{Down, Unstable};

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    fixture_revision(&c, 1);
    c
}

fn fail(c: &Connection, id: &str, code: &'static str, at: DateTime<Utc>) {
    record_create_failure_tx(c, id, "channel", &gateway_error(code), &at.to_rfc3339()).unwrap();
}
fn lost(c: &Connection, id: &str) {
    fixture_topup(c, id, &format!("router-{id}"), "creating", 1);
    fail(c, id, dujiaopay::ERR_UNAVAILABLE, Utc::now());
}
fn signals(c: &Connection, kind: &str, transition: &str) -> i64 {
    c.query_row(
        "SELECT count(*) FROM operator_alert_signal_outbox WHERE kind=?1 AND transition=?2",
        params![format!("market_{kind}"), transition],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn indexed_attempts_count_retries_exclude_refusals_and_reset_on_binding_or_key_change() {
    let c = fixture();
    let at = Utc::now();
    let health = |rev| {
        check_tx(&c, "channel", "dujiaopay", rev, "live", at)
            .unwrap()
            .availability
    };
    fixture_topup(&c, "lost", "router-lost", "creating", 1);
    for code in [
        dujiaopay::ERR_RATE_LIMITED,
        dujiaopay::ERR_IDEMPOTENCY,
        dujiaopay::ERR_REJECTED,
        dujiaopay::ERR_CONFLICT,
    ] {
        fail(&c, "lost", code, at - Duration::minutes(4));
    }
    for _ in 0..2 {
        fail(
            &c,
            "lost",
            dujiaopay::ERR_UNAVAILABLE,
            at - Duration::minutes(3),
        );
    }
    assert_eq!(health(1), Availability::Ok);
    fail(
        &c,
        "lost",
        dujiaopay::ERR_NO_CAPACITY,
        at - Duration::minutes(2),
    );
    assert_eq!(health(1), Unstable);
    fixture_revision(&c, 2);
    c.execute("UPDATE market_payment_channels SET current_revision=2", [])
        .unwrap();
    assert_eq!(
        buyer_channel_views(&c, false).unwrap()[0].availability,
        Availability::Ok
    );
    fixture_topup(&c, "ok", "router-ok", "creating", 1);
    save_created_order_tx(
        &c,
        "ok",
        1,
        &CreatedOrder {
            order_id: "bound".into(),
            ..Default::default()
        },
        &(at - Duration::minutes(1)).to_rfc3339(),
    )
    .unwrap();
    fail(&c, "lost", dujiaopay::ERR_UNAVAILABLE, at);
    assert_eq!(health(1), Availability::Ok);
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {RECENT}"))
        .unwrap()
        .query_map(params!["channel", 1, at.to_rfc3339()], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<crate::db::Result<Vec<_>>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("idx_market_topup_orders_pending")
            && plan.contains("updated_at>")
            && !plan.contains("SCAN t"),
        "{plan}"
    );
}

#[test]
fn quiet_window_only_clears_buyer_hint_and_restart_does_not_repeat_alert() {
    let c = fixture();
    for id in ["a", "b", "c"] {
        lost(&c, id);
    }
    let at = Utc::now();
    assert_eq!(
        buyer_channel_views(&c, false).unwrap()[0].availability,
        Unstable
    );
    for _ in 0..2 {
        sync_tx(&c, Open::new(), at).unwrap();
    }
    assert_eq!(signals(&c, FAILING, "firing"), 1);
    // After the outbox has been drained the open incident is authoritative.
    let mut open = Open::new();
    merge_pending_tx(&c, &mut open, &at.to_rfc3339()).unwrap();
    c.execute(
        "UPDATE operator_alert_signal_outbox SET status='completed'",
        [],
    )
    .unwrap();
    sync_tx(&c, open.clone(), at).unwrap();
    assert_eq!(signals(&c, FAILING, "firing"), 1);
    let later = at + Duration::minutes(31);
    assert_eq!(
        check_tx(&c, "channel", "dujiaopay", 1, "live", later)
            .unwrap()
            .availability,
        Availability::Ok
    );
    sync_tx(&c, open.clone(), later).unwrap();
    assert_eq!(signals(&c, FAILING, "resolved"), 0);
    save_created_order_tx(
        &c,
        "a",
        1,
        &CreatedOrder {
            order_id: "late".into(),
            ..Default::default()
        },
        &later.to_rfc3339(),
    )
    .unwrap();
    for _ in 0..2 {
        sync_tx(&c, open.clone(), later).unwrap();
    }
    assert_eq!(signals(&c, FAILING, "resolved"), 1);
}

#[test]
fn extra_capacity_is_bounded_and_requires_no_payment_evidence() {
    let c = fixture();
    for id in ["a", "b", "c"] {
        lost(&c, id);
    }
    ensure_pending_topup_capacity_tx(&c, "buyer").unwrap();
    for id in ["d", "e", "f"] {
        ensure_pending_topup_capacity_tx(&c, "buyer").unwrap();
        lost(&c, id);
    }
    assert_eq!(pending_count_tx(&c, "buyer").unwrap(), 3);
    assert_eq!(
        ensure_pending_topup_capacity_tx(&c, "buyer")
            .unwrap_err()
            .code(),
        Some("MARKET_TOPUP_PENDING_LIMIT")
    );
    c.execute(
        "UPDATE market_topup_orders SET gateway_order_id=id WHERE id IN ('a','b','c','d')",
        [],
    )
    .unwrap();
    assert!(pending_count_tx(&c, "buyer").unwrap() >= 4);
    let c = fixture();
    for id in ["a", "b", "c"] {
        fixture_topup(&c, id, id, "create_unknown", 1);
    }
    assert!(ensure_pending_topup_capacity_tx(&c, "buyer").is_err());
    for _ in 0..3 {
        fail(&c, "a", dujiaopay::ERR_UNAVAILABLE, Utc::now());
    }
    c.execute(
        "UPDATE market_topup_orders SET pay_address='address' WHERE id='a'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE market_topup_orders SET checkout_url='link' WHERE id='b'",
        [],
    )
    .unwrap();
    let callback = event(&paid_order("c", "tx"));
    persist_signed_event_tx(&c, "c", &loaded().merchant_fingerprint, &callback, &now()).unwrap();
    assert_eq!(pending_count_tx(&c, "buyer").unwrap(), 3);
}

#[test]
fn lost_create_response_binds_against_quota_and_credits_once_even_if_payment_notification_arrives_first()
 {
    for callback_first in [false, true] {
        let c = fixture();
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        for id in ["lost", "b", "c"] {
            lost(&tx, id);
        }
        assert_eq!(pending_count_tx(&tx, "buyer").unwrap(), 0);
        assert!(
            pending_topups_tx(&tx)
                .unwrap()
                .iter()
                .any(|p| p.id == "lost" && p.gateway_order_id.is_none())
        );
        supersede_payable_topups_tx(&tx, "buyer", &now()).unwrap();
        for id in ["d", "e", "f"] {
            ensure_pending_topup_capacity_tx(&tx, "buyer").unwrap();
            fixture_topup(&tx, id, id, "verifying", 1);
        }
        let gateway = paid_order("router-lost", "tx-lost");
        let callback = event(&gateway);
        let created = CreatedOrder {
            order_id: gateway.order_id.clone(),
            checkout_url: Some("https://www.dujiaopay.com/checkout/ct_one".into()),
            ..Default::default()
        };
        let notify = || {
            persist_signed_event_tx(
                &tx,
                "lost",
                &loaded().merchant_fingerprint,
                &callback,
                &now(),
            )
            .unwrap();
            bind_signed_gateway_order_tx(&tx, "lost", "channel", 1, &loaded(), &callback).unwrap();
        };
        if callback_first {
            notify();
        } else {
            // Same persistence path as an idempotent retry in recover_gateway_order.
            save_created_order_tx(&tx, "lost", 1, &created, &now()).unwrap();
            let original = read_topup(&tx, "lost", "buyer").unwrap();
            assert!(original.buyer_view.can_pay && original.buyer_abandoned_at.is_none());
        }
        assert!(pending_count_tx(&tx, "buyer").unwrap() > MAX_PENDING_ORDERS);
        assert_eq!(
            ensure_pending_topup_capacity_tx(&tx, "buyer")
                .unwrap_err()
                .code(),
            Some("MARKET_TOPUP_PENDING_LIMIT")
        );
        assert_eq!(wallet_snapshot_tx(&tx, "buyer").unwrap().posted_units, 0);
        if !callback_first {
            notify();
        }
        for _ in 0..2 {
            apply_paid_order_tx(&tx, "lost", "channel", 1, &loaded(), &callback, &gateway).unwrap();
            persist_signed_event_tx(
                &tx,
                "lost",
                &loaded().merchant_fingerprint,
                &callback,
                &now(),
            )
            .unwrap();
        }
        if callback_first {
            save_created_order_tx(&tx, "lost", 1, &created, &now()).unwrap();
        }
        assert_eq!(read_topup(&tx, "lost", "buyer").unwrap().status, "credited");
        assert_eq!(
            wallet_snapshot_tx(&tx, "buyer").unwrap().posted_units,
            8_640_000
        );
        assert_eq!(tx.query_row("SELECT COUNT(*) FROM market_journal_transactions WHERE source_id='lost' AND action='credit'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        tx.commit().unwrap();
    }
}

#[test]
fn stopped_channels_require_proof_of_public_rollout_and_hide_private_causes() {
    let c = fixture();
    c.execute(
        "UPDATE market_payment_channels SET rollout_state='canary'",
        [],
    )
    .unwrap();
    assert!(buyer_channel_views(&c, false).unwrap().is_empty());
    disable_channel_for_auth_failure_tx(&c, "channel", &now()).unwrap();
    assert!(buyer_channel_views(&c, false).unwrap().is_empty());
    let c = fixture();
    disable_channel_for_auth_failure_tx(&c, "channel", &now()).unwrap();
    let views = buyer_channel_views(&c, false).unwrap();
    assert_eq!(
        (views[0].availability, views[0].reason),
        (Down, Some("unavailable"))
    );
    let json = serde_json::to_string(&views).unwrap();
    for sensitive in [
        "gateway_auth_rejected",
        "auth_failed",
        "merchant-fingerprint",
        "account",
        "stoppedAt",
    ] {
        assert!(!json.contains(sensitive));
    }
    assert_eq!(
        channel_view_tx(&c, "channel").unwrap().health.reason,
        Some("auth_failed")
    );
    audit_tx(
        &c,
        "owner",
        "channel_disabled",
        CHANNEL,
        "channel",
        None,
        &now(),
    )
    .unwrap();
    assert!(buyer_channel_views(&c, false).unwrap().is_empty());
    assert!(
        channel_view_tx(&c, "channel")
            .unwrap()
            .health
            .stopped_at
            .is_none()
    );
}

#[test]
fn an_unreadable_key_is_reported_even_when_the_channel_is_already_off() {
    let c = fixture();
    let read = || {
        c.query_row(
            "SELECT details_json FROM operator_alert_signal_outbox ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let switches = || {
        c.query_row(
            "SELECT count(*) FROM market_finance_audit_events WHERE action='channel_disabled_secret_unreadable'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    secret_unreadable_tx(&c, "channel", &now()).unwrap();
    assert_eq!(signals(&c, "payment_secret_unreadable", "firing"), 1);
    assert!(read().contains("DujiaoPay 自 ") && read().contains("密钥解不开"));
    // Next start: the channel is off, the key is still missing. Say so again,
    // without recording a second switch or touching the channel.
    let version = channel_view_tx(&c, "channel").unwrap().version;
    secret_unreadable_tx(&c, "channel", &now()).unwrap();
    assert_eq!(signals(&c, "payment_secret_unreadable", "firing"), 2);
    assert_eq!(switches(), 1);
    assert_eq!(channel_view_tx(&c, "channel").unwrap().version, version);
    // Still off, so the alert has to stay open.
    let mut open = Open::new();
    merge_pending_tx(&c, &mut open, &now()).unwrap();
    sync_tx(&c, open, Utc::now()).unwrap();
    assert_eq!(signals(&c, "payment_secret_unreadable", "resolved"), 0);
}
