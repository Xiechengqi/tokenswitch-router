use super::*;
use crate::market_vouchers::tests::fx_listings;

const BASE: &str = "https://pay.example.com";
const KEY: &str = "ERERERERERERERERERERERERERERERERERERERERERE";
const KEY_ID: &str = "c45fbe13-bb39-4d31-a8b4-708bfe8fd9c3";
fn fixture() -> (Connection, MarketPaymentsRuntime, Client) {
    fixture_on(crate::test_support::database().unwrap())
}
fn fixture_on(c: Connection) -> (Connection, MarketPaymentsRuntime, Client) {
    let rt = MarketPaymentsRuntime::for_test();
    let cl = Client {
        channel: "pp01".into(),
        revision: 1,
        origin: BASE.into(),
        site: "site".into(),
        client_id: "client".into(),
        key_id: KEY_ID.into(),
        merchant: sha(client::merchant_id(BASE, "site")),
        credentials: Credentials {
            key_id: super::KEY_ID.into(),
            api_secret: Zeroizing::new("a-dHlqRZSOZUkhy3C3qNs4q3jPfB1csgao5qOlBCfI0".into()),
            webhook_secret: Some(Zeroizing::new(KEY.into())),
        },
    };
    admin::save(&c, &rt, &cl, 0).unwrap();
    assert!(Quote::new(&c, 1000, Utc::now().timestamp()).is_err());
    c.execute(
        "INSERT OR REPLACE INTO market_fx_rate_cache VALUES(1,7200000,?1,?1)",
        params![Utc::now().timestamp()],
    )
    .unwrap();
    admin::set_mode(&c, &cl, "canary", 1).unwrap();
    c.execute(
        "UPDATE market_finance_control SET mode='enabled',cutover_approved_at=?1",
        params![now()],
    )
    .unwrap();
    c.execute(
        "UPDATE market_wallet_policy SET maintenance_fee_bps=500",
        [],
    )
    .unwrap();
    (c, rt, cl)
}
#[test]
fn owner_only_and_settlement_quote() {
    let (c, rt, cl) = fixture();
    let view = buyer_channel_views(&c, true).unwrap();
    assert_eq!(view[0].method_category, "alipay");
    assert!(buyer_channel_views(&c, false).unwrap().is_empty());
    assert!(admin::set_mode(&c, &cl, "live", 2).is_err());
    assert!(set_channel_enabled_tx(&c, &cl.channel, true, 2, &now()).is_err());
    let loaded = Client::current(&c, &rt, &cl.channel).unwrap();
    assert_eq!(loaded.site, cl.site);
    let q = quotes::quote_tx(
        &c,
        "u",
        true,
        quotes::QuoteRequest {
            channel_id: cl.channel,
            amount_minor: 1000,
            token_id: None,
        },
        Utc::now(),
    )
    .unwrap();
    assert_eq!((q.fee_minor, q.credit_minor), (50, 950));
    assert_eq!(q.perpay.unwrap().cny_amount_fen, 7200);
}
#[test]
fn webhook_signature_vector() {
    let mut h = HeaderMap::new();
    for (k, v) in [
        ("version", "1"),
        ("key-id", KEY_ID),
        ("timestamp", "2000000000123"),
        ("delivery-id", "c9b3f2e7-5e8e-4ebd-b8e3-bf45c613eacb"),
        ("event-id", "8c5fa229-bd49-482d-a40e-52f475fefcc0"),
        ("attempt", "3"),
        (
            "signature",
            "v1=cb7b71c26ba48608b813fb3f473caf66e2adde1a04e7cfc6157deb2c826562e6",
        ),
    ] {
        h.insert(
            axum::http::HeaderName::from_bytes(format!("x-perpay-webhook-{k}").as_bytes()).unwrap(),
            v.parse().unwrap(),
        );
    }
    let body = br#"{"event_id":"exact","amount":100}"#;
    assert!(webhook::verify(&h, body, KEY_ID, KEY, 2000000000123).is_ok());
    assert!(webhook::verify(&h, body, KEY_ID, KEY, 2000000000).is_err());
    assert!(webhook::verify(&h, b"{}", KEY_ID, KEY, 2000000000123).is_err());
}

fn start(c: &Connection, rt: &MarketPaymentsRuntime, user: &str) -> Local {
    let q = quotes::quote_tx(
        c,
        user,
        true,
        quotes::QuoteRequest {
            channel_id: "pp01".into(),
            amount_minor: 1000,
            token_id: None,
        },
        Utc::now(),
    )
    .unwrap();
    let req = CreateTopupRequest {
        channel_id: q.channel_id,
        amount_minor: q.pay_minor,
        quote_id: q.id,
        token_id: None,
    };
    let key = Uuid::new_v4().to_string();
    let intent = || orders::Intent {
        user,
        owner: true,
        ip: "192.0.2.1".parse().unwrap(),
        idem: &key,
        router_origin: "https://router.example.com",
        request: &req,
    };
    let orders::Prepared::New(o, _) = orders::prepare(c, rt, intent()).unwrap() else {
        panic!("expected fresh intent")
    };
    let orders::Prepared::Existing(same) = orders::prepare(c, rt, intent()).unwrap() else {
        panic!("expected idempotent intent")
    };
    assert_eq!(same.id, o.id);
    o
}
fn open(o: &Local) -> Order {
    let req: Value = serde_json::from_str(&o.body).unwrap();
    serde_json::from_value(json!({
        "order_id":Uuid::new_v4(),"merchant_order_no":o.number,"currency":"CNY",
        "requested_amount_cents":o.fen,"payable_amount_cents":o.fen,"received_amount_cents":null,
        "return_url":req["return_url"],"notification":{"notify_url":req["notify_url"]},
        "refund":{"status":"NONE"},"payment":{"status":"UNPAID","basis":"NONE","received_amount_cents":null},
        "checkout":{"status":"OPEN","expires_at":(Utc::now()+chrono::Duration::minutes(5)).to_rfc3339(),
        "checkout_url":format!("{BASE}/checkout/pct1_{KEY}")},"version":1
    })).unwrap()
}
fn paid(v: &mut Order, n: i64, basis: &str) {
    v.version += 1;
    v.payment.status = "CONFIRMED".into();
    v.payment.basis = basis.into();
    v.received_amount_cents = Some(n);
    v.payment.received_amount_cents = Some(n);
}
fn notify(c: &Connection, cl: &Client, v: &Order, event: &str) {
    let body=serde_json::to_vec(&json!({"schema":"perpay:outbox-event:v2","event_id":event,"event_type":format!("PAYMENT_{}",v.payment.status),
        "order_id":v.order_id,"merchant_order_no":v.merchant_order_no,"order_version":v.version,"currency":"CNY","payment_status":v.payment.status,
        "payment_basis":v.payment.basis,"refund_status":v.refund.status,"requested_amount_cents":v.requested_amount_cents,
        "payable_amount_cents":v.payable_amount_cents,"received_amount_cents":v.received_amount_cents})).unwrap();
    let delivery = Uuid::new_v4().to_string();
    let signed = webhook::Signed {
        delivery: &delivery,
        event,
        digest: sha(&body),
    };
    assert_eq!(
        webhook::record(c, cl, &signed, &body, true).unwrap(),
        json!({"schema":"perpay:webhook-ack:v1","ack":true,"event_id":event,"delivery_id":delivery})
    );
}
fn observe(c: &Connection, o: &Local, cl: &Client, v: &Order) -> bool {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let result = settle::apply(&tx, &load(&tx, &o.id).unwrap(), cl, v, true).unwrap();
    tx.commit().unwrap();
    result
}
fn balance(c: &Connection, user: &str) -> i64 {
    crate::market_wallet::wallet_snapshot_tx(c, user)
        .unwrap()
        .available_units
}

// Exercise the existing generic manual branch independently of PerPay review.
#[test]
fn correction_without_a_perpay_row_passes_the_existing_finance_audit() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 3600, "MANUAL");
    observe(&c, &o, &cl, &v);
    let time = now();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let id = correction::create_tx(&tx, &o.id, KIND, "CNY", "36.00", 475, 25, &time).unwrap();
    correction::finish_order_tx(&tx, &o.id, "expired", "owner", "received", &time).unwrap();
    assert!(!is_order(&tx, &id).unwrap());
    let fp = sha(&v.order_id);
    tx.execute(
        "INSERT INTO market_topup_receipts
        (order_id,chain,token_id,tx_id,settled_amount,confirmations,receipt_fingerprint,observed_at)
        VALUES(?1,'perpay','CNY',?2,'36.00',0,?3,?4)",
        params![id, v.order_id, fp, time],
    )
    .unwrap();
    let j =
        crate::market_wallet::credit_manual_topup_tx(&tx, &o.user, &id, 500, &fp, &time).unwrap();
    tx.execute(
        "UPDATE market_topup_orders SET status='credited',credited_journal_id=?2 WHERE id=?1",
        params![id, j.id],
    )
    .unwrap();
    owner_actions::record_action_tx(
        &tx,
        &id,
        "credit_manual_claim",
        "owner",
        500,
        0,
        "alipay-12345",
        "received",
        &j.id,
        &time,
    )
    .unwrap();
    assert_eq!(
        tx.query_row("SELECT id FROM market_completed_topup_evidence", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        id
    );
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(&tx, &time).unwrap(),
        0
    );
}

#[test]
fn perpay_can_quote_prepare_retry_and_credit_once_during_review() {
    for code in ["wallet_projection_mismatch", "token_order_orphan_journal"] {
        let (c, rt, cl) = fixture();
        let session = crate::market_finance_auth::test_session(&c, "buyer");
        crate::market_reconcile::case_tx(&c, code, "test", "buyer", &now()).unwrap();
        let o = start(&c, &rt, "buyer");
        let eligible =
            || orders::retry_eligible_tx(&c, &o.id, cl.revision, Some(&session.email)).unwrap();
        assert!(eligible());
        c.execute("UPDATE market_finance_control SET new_topups_paused=1", [])
            .unwrap();
        assert!(!eligible());
        let quote = quotes::quote_tx(
            &c,
            "buyer",
            true,
            quotes::QuoteRequest {
                channel_id: cl.channel.clone(),
                amount_minor: 1000,
                token_id: None,
            },
            Utc::now(),
        );
        assert_eq!(quote.err().unwrap().code(), Some("MARKET_TOPUP_PAUSED"));
        let mut v = open(&o);
        paid(&mut v, 7200, "INFERRED");
        assert!(observe(&c, &o, &cl, &v));
        assert!(observe(&c, &o, &cl, &v));
        assert_eq!(balance(&c, &o.user), 950 * 86400);
        crate::market_wallet::reconcile_wallet_tx(&c, "buyer").unwrap();
    }
}

#[test]
fn signed_notification_before_create_response_credits_once_and_dispute_never_debits() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let stale = open(&o);
    let mut v = stale.clone();
    paid(&mut v, 7200, "INFERRED");
    let event = Uuid::new_v4().to_string();
    notify(&c, &cl, &v, &event);
    notify(&c, &cl, &v, &event);
    orders::finish_create(&c, &o.id, &cl, Ok(stale.clone())).unwrap();
    assert_eq!(balance(&c, &o.user), 0);
    assert_eq!(orders::claim(&c).unwrap(), Some(o.id.clone()));
    assert!(orders::claim(&c).unwrap().is_none());
    assert!(observe(&c, &o, &cl, &v));
    assert!(observe(&c, &o, &cl, &v));
    orders::finish(&c, &o.id, None).unwrap();
    assert_eq!(balance(&c, &o.user), 950 * 86400);
    assert!(!observe(&c, &o, &cl, &stale));
    let version = channel_view_tx(&c, &cl.channel).unwrap().version;
    admin::set_mode(&c, &cl, "live", version).unwrap();
    assert_eq!(buyer_channel_views(&c, false).unwrap().len(), 1);
    let original = v.clone();
    v.version += 1;
    v.payment.status = "DISPUTED".into();
    notify(&c, &cl, &v, &Uuid::new_v4().to_string());
    assert!(!observe(&c, &o, &cl, &original));
    observe(&c, &o, &cl, &v);
    paid(&mut v, 7200, "MANUAL");
    observe(&c, &o, &cl, &v);
    notify(&c, &cl, &original, &event);
    let view = read_topup(&c, &o.id, &o.user).unwrap();
    assert!(view.perpay.unwrap().review);
    assert_eq!(view.status, "credited");
    assert_eq!(balance(&c, &o.user), 950 * 86400);
}
#[test]
fn no_offset_unsafe_checkout_and_ambiguous_response() {
    let (c, rt, cl) = fixture();
    let rejected = start(&c, &rt, "rejected");
    let err = orders::finish_create(
        &c,
        &rejected.id,
        &cl,
        Err(client::Failure {
            status: 503,
            code: "amount_slots_exhausted".into(),
            retry: 181,
        }),
    )
    .unwrap();
    assert!(matches!(
        err,
        Some(AppError::Coded {
            code: "PERPAY_AMOUNT_BUSY",
            ..
        })
    ));
    let view = read_topup(&c, &rejected.id, &rejected.user).unwrap();
    assert_eq!(view.local_close_reason.as_deref(), Some("never_created"));
    let o = start(&c, &rt, "buyer");
    orders::finish_create(
        &c,
        &o.id,
        &cl,
        Err(client::Failure {
            status: 0,
            code: "unknown".into(),
            retry: 10,
        }),
    )
    .unwrap();
    assert_eq!(load(&c, &o.id).unwrap().status, "create_unknown");
    let mut v = open(&o);
    assert!(observe(&c, &o, &cl, &v));
    let view = read_topup(&c, &o.id, &o.user).unwrap();
    assert!(view.buyer_view.can_pay);
    assert!(view.checkout_url.is_none());
    assert!(read_topup(&c, &o.id, "other").is_err());
    assert!(recovery_snapshot_tx(&c, &o.id).is_err());
    assert!(load_order_revision(&c, &rt, &cl.channel, 1).is_err());
    assert!(client::valid_checkout(BASE, &v.checkout.checkout_url));
    for bad in [
        format!("{}?x", v.checkout.checkout_url),
        v.checkout.checkout_url.replace("pay.", "pay.evil."),
        format!("{BASE}/checkout/pct1_123"),
        format!("{BASE}/checkout/pct1_{KEY}#"),
    ] {
        assert!(!client::valid_checkout(BASE, &bad))
    }
    let changed = start(&c, &rt, "new");
    v = open(&changed);
    v.payable_amount_cents += 1;
    orders::finish_create(&c, &changed.id, &cl, Ok(v)).unwrap();
    assert_eq!(
        load(&c, &changed.id).unwrap().review.as_deref(),
        Some("perpay_price_mismatch")
    );
    assert!(
        !read_topup(&c, &changed.id, &changed.user)
            .unwrap()
            .buyer_view
            .can_pay
    );
    assert!(buyer_channel_views(&c, true).unwrap().is_empty());
    assert_eq!(balance(&c, &changed.user), 0);
}
#[test]
fn late_payment_and_money_rollback() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    v.checkout.status = "EXPIRED".into();
    assert!(observe(&c, &o, &cl, &v));
    assert_eq!(load(&c, &o.id).unwrap().status, "expired");
    paid(&mut v, 7200, "INFERRED");
    {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        assert!(settle::apply(&tx, &load(&tx, &o.id).unwrap(), &cl, &v, true).unwrap());
        assert_eq!(balance(&tx, &o.user), 950 * 86400);
        // drop transaction before commit
    }
    assert_eq!(balance(&c, &o.user), 0);
    assert_eq!(load(&c, &o.id).unwrap().status, "expired");
    observe(&c, &o, &cl, &v);
    assert_eq!(balance(&c, &o.user), 950 * 86400);
    let log = review::list(
        &c,
        &review::Filter {
            order: Some(o.number.clone()),
            before: None,
        },
    )
    .unwrap();
    assert_eq!(log[0]["receivedFen"], 7200);
    assert_eq!(log[0]["status"], "credited");
}
#[test]
fn manual_difference_and_reversal_require_evidence_and_current_terms() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 7201, "MANUAL");
    observe(&c, &o, &cl, &v);
    assert_eq!(load(&c, &o.id).unwrap().status, "review_required");
    assert_eq!(balance(&c, &o.user), 0);
    let decide = |v: &Order, body: Value| submit(&c, &o, v, body);
    let mut req = json!({"action":"credit","expectedVersion":2,"expectedReceivedFen":7201,"dryRun":false,
                       "evidence":"ALIPAY-12345678","reason":"difference_accepted"});
    assert!(decide(&v, req.clone()).is_err());
    req["unassignedConfirmed"] = json!(true);
    decide(&v, req.clone()).unwrap();
    assert!(decide(&v, req).is_err());
    assert_eq!(balance(&c, &o.user), 950 * 86400);
    v.version += 1;
    v.checkout.status = "EXPIRED".into();
    observe(&c, &o, &cl, &v);
    assert!(load(&c, &o.id).unwrap().review.is_none());
    let mut reverse = json!({"action":"reverse","expectedVersion":3,"expectedReceivedFen":7201,
        "amountMinor":1000,"evidence":"REFUND-12345678","reason":"refund","dryRun":true});
    assert!(decide(&v, reverse.clone()).is_err());
    let mut record = reverse.clone();
    record["action"] = json!("refund");
    record["dryRun"] = json!(false);
    decide(&v, record.clone()).unwrap();
    assert!(decide(&v, record).is_err());
    assert_eq!(balance(&c, &o.user), 950 * 86400);
    let log = review::list(
        &c,
        &review::Filter {
            order: Some("review".into()),
            before: None,
        },
    )
    .unwrap();
    assert_eq!(log[0]["refundMinor"], 1000);
    let mut wrong = reverse.clone();
    wrong["amountMinor"] = json!(100);
    assert!(decide(&v, wrong).is_err());
    let preview = decide(&v, reverse.clone()).unwrap();
    assert_eq!(preview["principalMinor"], 950);
    assert_eq!(preview["feeMinor"], 50);
    reverse["dryRun"] = json!(false);
    assert!(decide(&v, reverse.clone()).is_err());
    reverse["expectedShortfallMinor"] = json!(0);
    decide(&v, reverse.clone()).unwrap();
    assert!(decide(&v, reverse).is_err());
    assert_eq!(balance(&c, &o.user), 0);
    assert!(admin::set_mode(&c, &cl, "live", 2).is_err());
}

#[test]
fn key_rotation_pause_and_fx_age_are_independent() {
    let (c, rt, mut cl) = fixture();
    let o = start(&c, &rt, "old");
    let mut v = open(&o);
    admin::set_mode(&c, &cl, "pause", 2).unwrap();
    cl.revision = 2;
    cl.key_id = Uuid::new_v4().to_string();
    admin::save(&c, &rt, &cl, 3).unwrap();
    assert!(admin::credit_paused(&c, &cl.channel).unwrap());
    let (_, active) = orders::bound(&c, &rt, &o.id).unwrap();
    assert_eq!(active.revision, 2);
    assert!(admin::set_mode(&c, &cl, "canary", 4).is_err());
    paid(&mut v, 7200, "INFERRED");
    observe(&c, &o, &active, &v);
    assert_eq!(
        load(&c, &o.id).unwrap().review.as_deref(),
        Some("topup_perpay_paused")
    );
    admin::set_mode(&c, &cl, "resume", 4).unwrap();
    observe(&c, &o, &active, &v);
    assert_eq!(balance(&c, &o.user), 0);
    let ts = Utc::now().timestamp();
    c.execute("UPDATE market_fx_rate_cache SET rate_micros=7200500", [])
        .unwrap();
    assert_eq!(Quote::new(&c, 1000, ts).unwrap().cny_amount_fen, 7201);
    assert!(Quote::new(&c, 1000, ts + 3601).is_err());
    c.execute(
        "UPDATE market_fx_rate_cache SET source_timestamp=source_timestamp-172801",
        [],
    )
    .unwrap();
    assert!(Quote::new(&c, 1000, ts).is_err());
    assert!(admin::set_mode(&c, &cl, "canary", 5).is_err());
}
#[test]
fn conflict_between_delivery_and_lookup_holds_both_orders() {
    let (c, rt, cl) = fixture();
    let a = start(&c, &rt, "a");
    let b = start(&c, &rt, "b");
    let mut v = open(&a);
    paid(&mut v, 7200, "INFERRED");
    let event = Uuid::new_v4().to_string();
    notify(&c, &cl, &v, &event);
    v.order_id = Uuid::new_v4().to_string();
    assert!(!observe(&c, &a, &cl, &v));
    let mut other = open(&b);
    paid(&mut other, 7200, "INFERRED");
    notify(&c, &cl, &other, &event);
    observe(&c, &b, &cl, &other);
    for o in [&a, &b] {
        assert_eq!(load(&c, &o.id).unwrap().status, "review_required");
        assert_eq!(balance(&c, &o.user), 0);
    }
}

#[test]
fn same_amount_backoff_is_scoped_and_a_rejected_order_leaves_previous_checkout_open() {
    let (c, rt, cl) = fixture();
    let previous = start(&c, &rt, "buyer");
    let v = open(&previous);

    let request = |minor| {
        let q = quotes::quote_tx(
            &c,
            "buyer",
            true,
            quotes::QuoteRequest {
                channel_id: "pp01".into(),
                amount_minor: minor,
                token_id: None,
            },
            Utc::now(),
        )
        .unwrap();
        let input = CreateTopupRequest {
            channel_id: q.channel_id,
            amount_minor: q.pay_minor,
            quote_id: q.id,
            token_id: None,
        };
        orders::prepare(
            &c,
            &rt,
            orders::Intent {
                user: "buyer",
                owner: true,
                ip: "192.0.2.1".parse().unwrap(),
                idem: &Uuid::new_v4().to_string(),
                router_origin: "https://router.example.com",
                request: &input,
            },
        )
    };
    let orders::Prepared::New(attempt, _) = request(1200).unwrap() else {
        panic!("expected a new intent")
    };
    // The earlier response wins while the second request is still in flight.
    orders::finish_create(&c, &previous.id, &cl, Ok(v)).unwrap();
    assert!(!load(&c, &attempt.id).unwrap().stopped);
    orders::finish_create(
        &c,
        &attempt.id,
        &cl,
        Err(client::Failure {
            status: 503,
            code: "amount_slots_exhausted".into(),
            retry: 123,
        }),
    )
    .unwrap();
    assert!(matches!(
        request(1200),
        Err(AppError::Coded {
            code: "PERPAY_AMOUNT_BUSY",
            ..
        })
    ));
    assert!(
        read_topup(&c, &previous.id, "buyer")
            .unwrap()
            .buyer_view
            .can_pay
    );
    assert!(matches!(request(1000), Ok(orders::Prepared::Existing(_))));
    let orders::Prepared::New(replacement, _) = request(1201).unwrap() else {
        panic!("expected different price")
    };
    orders::finish_create(&c, &replacement.id, &cl, Ok(open(&replacement))).unwrap();
    assert!(
        read_topup(&c, &previous.id, "buyer")
            .unwrap()
            .buyer_abandoned_at
            .is_some()
    );
    assert!(!claim_reconciliation_tx(&c, &replacement.id).unwrap());
    assert!(pending_topups_tx(&c).unwrap().is_empty());
    let stopped = close_with_stop_tx(&c, &replacement.id, "buyer").unwrap();
    assert!(!stopped.buyer_view.can_pay);
    assert!(stopped.buyer_abandoned_at.is_some());
}

#[test]
fn blocked_or_changed_payments_never_create_verified_evidence() {
    let (c, rt, cl) = fixture();
    let a = start(&c, &rt, "user1");
    let b = start(&c, &rt, "user2");
    let mut changed = open(&a);
    changed.currency = "USD".into();
    paid(&mut changed, 7200, "INFERRED");
    assert!(!observe(&c, &a, &cl, &changed));
    assert_eq!(channel_view_tx(&c, "pp01").unwrap().rollout_state, "off");
    let mut v = open(&b);
    paid(&mut v, 7200, "INFERRED");
    c.execute(
        "UPDATE market_financial_risk_policy SET topup_circuit_open=1",
        [],
    )
    .unwrap();
    observe(&c, &b, &cl, &v);
    assert_eq!(
        load(&c, &b.id).unwrap().review.as_deref(),
        Some("topup_circuit_open")
    );
    let listed = admin_topups_tx(&c, None).unwrap();
    assert_eq!(listed.items.len(), 2);
    assert!(listed.items.iter().all(|item| item.gateway_kind == KIND));
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM market_topup_observed_receipts",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(balance(&c, &a.user) + balance(&c, &b.user), 0);
}

#[test]
fn a_manual_transfer_requires_the_original_credit_to_be_reversed_first() {
    let (c, rt, cl) = fixture();
    let first = start(&c, &rt, "old");
    let next = start(&c, &rt, "new");
    let mut a = open(&first);
    paid(&mut a, 7200, "INFERRED");
    observe(&c, &first, &cl, &a);
    let mut b = open(&next);
    paid(&mut b, 7200, "MANUAL");
    observe(&c, &next, &cl, &b);
    let decide = |o: &Local, v: &Order, body: Value| submit(&c, o, v, body);
    let transfer = json!({"action":"credit","expectedVersion":2,"expectedReceivedFen":7200,"dryRun":false,
        "evidence":"alipay-22222","reason":"correct_owner","relatedOrderId":first.id});
    assert!(decide(&next, &b, transfer.clone()).is_err());
    a.payment.status = "DISPUTED".into();
    a.version += 1;
    observe(&c, &first, &cl, &a);
    assert!(decide(&next, &b, transfer.clone()).is_err());
    decide(&first,&a,json!({"action":"reverse","expectedVersion":3,"expectedReceivedFen":7200,"dryRun":false,
        "amountMinor":350,"expectedShortfallMinor":0,"evidence":"correction-22222","reason":"correct_owner"})).unwrap();
    assert_eq!(
        load(&c, &first.id).unwrap().review.as_deref(),
        Some("perpay_disputed")
    );
    assert!(decide(&next, &b, transfer.clone()).is_err());
    decide(&first,&a,json!({"action":"reverse","expectedVersion":3,"expectedReceivedFen":7200,"dryRun":false,
        "amountMinor":650,"expectedShortfallMinor":0,"evidence":"correction-22223","reason":"correct_owner"})).unwrap();
    decide(&next, &b, transfer.clone()).unwrap();
    assert!(decide(&next, &b, transfer).is_err());
    assert_eq!(balance(&c, &first.user), 0);
    assert_eq!(balance(&c, &next.user), 950 * 86400);
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM market_completed_topup_evidence",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        c.query_row(
            "SELECT COUNT(*) FROM market_verified_topup_evidence",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[test]
fn recovery_checks_current_intent_and_preserves_concurrent_wake() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "test_owner");
    c.execute("INSERT INTO users(id,email_normalized,created_at,last_login_at) VALUES(?1,'owner@example.org',?2,?2)", params![o.user,now()]).unwrap();
    let allowed =
        || orders::retry_eligible_tx(&c, &o.id, cl.revision, Some("owner@example.org")).unwrap();
    assert!(allowed());
    assert!(!orders::retry_eligible_tx(&c, &o.id, cl.revision, Some("wrong@example.org")).unwrap());
    assert!(!orders::retry_eligible_tx(&c, &o.id, 2, Some("owner@example.org")).unwrap());
    c.execute("UPDATE market_finance_control SET new_topups_paused=1", [])
        .unwrap();
    assert!(!allowed());
    c.execute("UPDATE market_finance_control SET new_topups_paused=0", [])
        .unwrap();
    assert!(allowed());
    assert!(orders::claim(&c).unwrap().is_none());
    orders::finish_create(
        &c,
        &o.id,
        &cl,
        Err(client::Failure {
            status: 500,
            code: "unknown".into(),
            retry: 1,
        }),
    )
    .unwrap();
    wake_tx(&c, &o.id).unwrap();
    assert_eq!(orders::claim(&c).unwrap().as_deref(), Some(o.id.as_str()));
    assert!(orders::claim(&c).unwrap().is_none());
    wake_tx(&c, &o.id).unwrap();
    orders::finish(&c, &o.id, Some(30)).unwrap();
    assert_eq!(orders::claim(&c).unwrap().as_deref(), Some(o.id.as_str()));
    admin::set_mode(&c, &cl, "off", 2).unwrap();
    assert!(!allowed());
}

#[test]
fn owner_report_quarantines_unknown_orders_and_recovers_contradictory_rejections() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 7200, "INFERRED");
    let mut other = v.clone();
    other.merchant_order_no = "not-registered".into();
    notify(&c, &cl, &other, &Uuid::new_v4().to_string());
    let event = Uuid::new_v4().to_string();
    let delivery = Uuid::new_v4().to_string();
    let body = serde_json::to_vec(&json!({"schema":"future","event_id":event})).unwrap();
    let signed = webhook::Signed {
        event: &event,
        delivery: &delivery,
        digest: sha(&body),
    };
    assert_eq!(
        webhook::record(&c, &cl, &signed, &body, true).unwrap()["ack"],
        true
    );
    let report = || {
        admin::summary_tx(
            &c,
            &review::Filter {
                order: None,
                before: None,
            },
            "https://router.example.com",
        )
        .unwrap()
    };
    assert_eq!(report()["orphans"], 1);
    assert_eq!(report()["stats"]["unknown"], 1);
    assert!(!report().to_string().contains(KEY));
    assert_eq!(report()["capacity"][0]["fen"], 7200);
    orders::finish_create(
        &c,
        &o.id,
        &cl,
        Err(client::Failure {
            status: 503,
            code: "alipay_accounts_unavailable".into(),
            retry: 30,
        }),
    )
    .unwrap();
    assert!(load(&c, &o.id).unwrap().never_created);
    assert_eq!(report()["channel"]["rolloutState"], "off");
    notify(&c, &cl, &v, &Uuid::new_v4().to_string());
    observe(&c, &o, &cl, &v);
    observe(&c, &o, &cl, &v);
    let checked = load(&c, &o.id).unwrap();
    assert!(!checked.never_created);
    assert_eq!(checked.status, "review_required");
    assert_eq!(balance(&c, &o.user), 0);
    assert_eq!(report()["stats"]["review"], 1);
}

// Native v1 data from a PerPay 1.2.1 Hono fixture with a synthetic ledger
// entry and an outbox delivery. Only the checkout token was redacted.
// Replace the merchant references with those of this isolated Router database.
#[test]
fn native_http_fixture_and_conflicting_delivery_replay() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut sample: Value = serde_json::from_str(include_str!("native-v1.fixture.json")).unwrap();
    let status: client::Status = serde_json::from_value(sample["status"].clone()).unwrap();
    assert_eq!(status.status, "ready");
    assert!(status.accepting_orders && status.notifications_enabled);
    let body: Value = serde_json::from_str(&o.body).unwrap();
    for name in ["created", "paid", "payload"] {
        sample[name]["merchant_order_no"] = body["merchant_order_no"].clone();
        if name != "payload" {
            sample[name]["return_url"] = body["return_url"].clone();
            assert_eq!(
                sample[name]["notification"]["notify_url"],
                body["notify_url"]
            );
        }
    }
    let created: Order = serde_json::from_value(sample["created"].clone()).unwrap();
    let paid: Order = serde_json::from_value(sample["paid"].clone()).unwrap();
    orders::finish_create(&c, &o.id, &cl, Ok(created)).unwrap();
    let delivery = Uuid::new_v4().to_string();
    let deliver = |event: &Value| {
        let bytes = serde_json::to_vec(event).unwrap();
        let signed = webhook::Signed {
            delivery: &delivery,
            event: event["event_id"].as_str().unwrap(),
            digest: sha(&bytes),
        };
        let reply = webhook::record(&c, &cl, &signed, &bytes, true).unwrap();
        assert_eq!(reply["ack"], true);
        assert_eq!(reply["delivery_id"], delivery);
    };
    deliver(&sample["payload"]);
    deliver(&sample["payload"]);
    assert_eq!(balance(&c, &o.user), 0);
    observe(&c, &o, &cl, &paid);
    assert_eq!(balance(&c, &o.user), 950 * 86400);
    sample["payload"]["received_amount_cents"] = json!(7201);
    deliver(&sample["payload"]);
    assert_eq!(
        load(&c, &o.id).unwrap().review.as_deref(),
        Some("perpay_event_conflict")
    );
    assert_eq!(
        c.query_row("SELECT COUNT(*) FROM market_perpay_deliveries", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        2
    );
    assert_eq!(balance(&c, &o.user), 950 * 86400);
}

#[test]
fn withdrawn_then_reconfirmed_payment_cannot_silently_restore_a_reversed_credit() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 7200, "INFERRED");
    observe(&c, &o, &cl, &v);
    v.version += 1;
    v.payment.status = "DISPUTED".into();
    observe(&c, &o, &cl, &v);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let input=serde_json::from_value(json!({"action":"reverse","expectedVersion":3,"expectedReceivedFen":7200,
        "dryRun":false,"evidence":"dispute-ref-123","reason":"withdrawn","expectedShortfallMinor":0,"amountMinor":1000})).unwrap();
    review::decide(&tx, "owner", &load(&tx, &o.id).unwrap(), &input, &v).unwrap();
    tx.commit().unwrap();
    assert!(load(&c, &o.id).unwrap().review.is_none());
    paid(&mut v, 7200, "INFERRED");
    observe(&c, &o, &cl, &v);
    observe(&c, &o, &cl, &v);
    assert_eq!(
        load(&c, &o.id).unwrap().review.as_deref(),
        Some("perpay_disputed")
    );
    assert_eq!(balance(&c, &o.user), 0);
}

#[test]
fn alipay_number_is_only_a_hint_and_wakes_the_original_order() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    v.checkout.status = "EXPIRED".into();
    assert!(observe(&c, &o, &cl, &v));
    c.execute(
        "UPDATE market_perpay_orders SET next_check=?2 WHERE order_id=?1",
        params![o.id, Utc::now().timestamp() + 3600],
    )
    .unwrap();
    let report = |s: &str| payment_report::submit_tx(&c, &o.id, "buyer", s);
    for bad in ["012345678901234", "0123456789abcdef", &"1".repeat(65)] {
        assert!(report(bad).is_err());
    }
    report("202611302200001234567890").unwrap();
    assert_eq!(balance(&c, "buyer"), 0);
    assert_eq!(load(&c, &o.id).unwrap().status, "expired");
    assert!(
        c.query_row(
            "SELECT next_check<=?2 FROM market_perpay_orders WHERE order_id=?1",
            params![o.id, Utc::now().timestamp()],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    let rows = review::list(
        &c,
        &review::Filter {
            order: Some("review".into()),
            before: None,
        },
    )
    .unwrap();
    assert_eq!(
        rows[0]["paymentReport"]["reference"],
        "202611302200001234567890"
    );
    paid(&mut v, 7200, "INFERRED");
    observe(&c, &o, &cl, &v);
    observe(&c, &o, &cl, &v);
    assert_eq!(balance(&c, "buyer"), 950 * 86400);
    assert_eq!(
        read_topup(&c, &o.id, "buyer")
            .unwrap()
            .payment_report
            .unwrap()
            .result
            .as_deref(),
        Some("credited")
    );
}

fn submit(c: &Connection, o: &Local, v: &Order, request: Value) -> Result<Value, AppError> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let input = serde_json::from_value(request).unwrap();
    let result = review::decide(&tx, "owner", &load(&tx, &o.id)?, &input, v)?;
    tx.commit().unwrap();
    Ok(result)
}

fn request(v: &Order, action: &str) -> Value {
    json!({"action":action,"expectedVersion":v.version,"expectedReceivedFen":v.received_amount_cents,
        "dryRun":false,"reason":"verified","evidence":"ALIPAY-12345678"})
}

fn received(v: &Order) -> Value {
    let mut body = request(v, "credit");
    body["creditReceived"] = json!(true);
    body["unassignedConfirmed"] = json!(true);
    body
}

fn notices(c: &Connection, kind: &str) -> i64 {
    c.query_row(
        "SELECT COUNT(*) FROM market_notification_outbox WHERE event_kind=?1
        AND json_extract(payload_json,'$.channel')='perpay'",
        params![kind],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn received_fen_floors_at_one_cent_and_caps_at_the_original_gross() {
    use review::gross_minor;
    assert_eq!(gross_minor(7180, 7_180_000, 1000), 1000);
    assert_eq!(gross_minor(5000, 7_180_000, 1000), 696);
    assert_eq!(gross_minor(1, 1_000_000, 1000), 1);
    assert_eq!(gross_minor(1, 7_180_000, 1000), 0);
    assert_eq!(gross_minor(8, 7_180_000, 1000), 1);
    assert_eq!(gross_minor(i64::MAX, 7_180_000, 1000), 1000);
}

#[test]
fn short_payment_uses_only_the_frozen_quote_and_fee_and_cannot_be_credited_twice() {
    let (c, rt, cl) = fixture();
    c.execute("UPDATE market_fx_rate_cache SET rate_micros=7180000", [])
        .unwrap();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 5000, "MANUAL");
    observe(&c, &o, &cl, &v);
    assert!(
        read_topup(&c, &o.id, &o.user)
            .unwrap()
            .perpay
            .unwrap()
            .received_fen
            .is_none()
    );
    c.execute("UPDATE market_fx_rate_cache SET rate_micros=8000000", [])
        .unwrap();
    c.execute("UPDATE market_wallet_policy SET maintenance_fee_bps=0", [])
        .unwrap();
    let body = received(&v);
    let mut full = body.clone();
    full["creditReceived"] = json!(false);
    assert!(submit(&c, &o, &v, full).is_err());
    let mut preview = body.clone();
    preview["dryRun"] = json!(true);
    let view = submit(&c, &o, &v, preview).unwrap();
    assert_eq!(view["creditMinor"], 661);
    assert_eq!(view["feeMinor"], 35);
    assert_eq!(balance(&c, &o.user), 0);
    let mut changed = v.clone();
    changed.version += 1;
    assert!(submit(&c, &o, &changed, body.clone()).is_err());
    changed.version -= 1;
    changed.payment.received_amount_cents = Some(7180);
    assert!(submit(&c, &o, &changed, body.clone()).is_err());
    submit(&c, &o, &v, body.clone()).unwrap();
    assert!(submit(&c, &o, &v, body).is_err());
    let original = read_topup(&c, &o.id, &o.user).unwrap();
    assert_eq!(original.status, "expired");
    let id = original.correction_order_id.unwrap();
    let correction = read_topup(&c, &id, &o.user).unwrap();
    assert_eq!(correction.corrects_order_id.as_ref(), Some(&o.id));
    assert_eq!(
        (
            correction.amount_minor,
            correction.credit_amount_minor,
            correction.platform_fee_minor
        ),
        (696, 661, 35)
    );
    assert_eq!(c.query_row("SELECT tx_id FROM market_completed_topup_evidence e JOIN market_topup_receipts r ON r.order_id=e.id WHERE e.id=?1",params![id],|r|r.get::<_,String>(0)).unwrap(),v.order_id);
    assert_eq!(c.query_row("SELECT signed_units FROM market_journal_postings WHERE account_kind='platform_fee_revenue'",[],|r|r.get::<_,i64>(0)).unwrap(),-35*86400);
    paid(&mut v, 7180, "INFERRED");
    notify(&c, &cl, &v, "reissued");
    observe(&c, &o, &cl, &v);
    assert!(load(&c, &o.id).unwrap().review.is_none());
    assert_eq!(balance(&c, &o.user), 661 * 86400);
    assert_eq!(notices(&c, "topup_credited_received"), 1);
    let sent: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE event_kind='topup_credited_received'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let copy = crate::market_notifications::localized_copy(
        "topup_credited_received",
        &serde_json::from_str(&sent).unwrap(),
    )
    .unwrap();
    assert!(copy.zh.contains("实收 ¥50.00。") && copy.en.contains("received ¥50.00"));
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(&c, &now()).unwrap(),
        0
    );
}

#[test]
fn returned_payment_keeps_the_first_receipt_and_ignores_later_events() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 1, "MANUAL");
    observe(&c, &o, &cl, &v);
    assert!(submit(&c, &o, &v, received(&v)).is_err());
    let mut body = request(&v, "refund");
    body["evidence"] = json!("invalid");
    assert!(submit(&c, &o, &v, body.clone()).is_err());
    body["evidence"] = json!("RETURN.123:45");
    body["dryRun"] = json!(true);
    submit(&c, &o, &v, body.clone()).unwrap();
    assert_eq!(notices(&c, "topup_refunded"), 0);
    body["dryRun"] = json!(false);
    submit(&c, &o, &v, body.clone()).unwrap();
    body["evidence"] = json!("RETURN-OTHER");
    assert!(submit(&c, &o, &v, body).is_err());
    notify(&c, &cl, &v, "old");
    notify(&c, &cl, &v, "old");
    v.payment.status = "DISPUTED".into();
    v.version += 1;
    notify(&c, &cl, &v, "withdrawn");
    observe(&c, &o, &cl, &v);
    paid(&mut v, o.fen, "INFERRED");
    notify(&c, &cl, &v, "later");
    observe(&c, &o, &cl, &v);
    let view = read_topup(&c, &o.id, &o.user).unwrap();
    assert_eq!(view.refund_reference.as_deref(), Some("RETURN.123:45"));
    assert_eq!(view.status, "expired");
    assert!(!view.perpay.unwrap().review);
    assert_eq!(balance(&c, &o.user), 0);
    assert_eq!(notices(&c, "topup_refunded"), 1);
}

#[test]
fn reviewed_withdrawal_closes_once_and_reconfirmation_needs_review() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 5000, "MANUAL");
    v.payment.status = "DISPUTED".into();
    observe(&c, &o, &cl, &v);
    submit(&c, &o, &v, request(&v, "resolve")).unwrap();
    assert!(submit(&c, &o, &v, request(&v, "resolve")).is_err());
    assert_eq!(notices(&c, "topup_closed_unpaid"), 1);
    assert_eq!(load(&c, &o.id).unwrap().status, "cancelled");
    paid(&mut v, o.fen, "INFERRED");
    observe(&c, &o, &cl, &v);
    assert_eq!(
        load(&c, &o.id).unwrap().review.as_deref(),
        Some("perpay_disputed")
    );
    assert_eq!(balance(&c, &o.user), 0);
}

#[test]
fn payment_after_an_unpaid_order_is_closed_returns_to_review() {
    for basis in ["INFERRED", "MANUAL"] {
        let (c, rt, cl) = fixture();
        let o = start(&c, &rt, "buyer");
        let mut v = open(&o);
        v.checkout.checkout_url = "https://other.example/checkout".into();
        observe(&c, &o, &cl, &v);
        v.checkout.status = "EXPIRED".into();
        v.version += 1;
        observe(&c, &o, &cl, &v);
        submit(&c, &o, &v, request(&v, "resolve")).unwrap();
        assert_eq!(load(&c, &o.id).unwrap().status, "cancelled");
        let fen = if basis == "INFERRED" { o.fen } else { 5000 };
        paid(&mut v, fen, basis);
        notify(&c, &cl, &v, "late");
        observe(&c, &o, &cl, &v);
        let held = load(&c, &o.id).unwrap();
        assert_eq!(held.status, "review_required");
        assert_eq!(
            held.review.as_deref(),
            Some("topup_perpay_unexpected_order")
        );
        assert_eq!(balance(&c, &o.user), 0);
        let mut body = received(&v);
        body["creditReceived"] = json!(basis == "MANUAL");
        submit(&c, &o, &v, body.clone()).unwrap();
        assert!(submit(&c, &o, &v, body).is_err());
        assert!(balance(&c, &o.user) > 0);
        assert_eq!(
            crate::market_reconcile::audit_finance_tx(&c, &now()).unwrap(),
            0
        );
    }
}

#[test]
fn correction_is_the_target_of_withdrawal_external_refund_and_reconfirmation() {
    for dispute in [true, false] {
        let (c, rt, cl) = fixture();
        let o = start(&c, &rt, "buyer");
        let mut v = open(&o);
        paid(&mut v, 3600, "MANUAL");
        observe(&c, &o, &cl, &v);
        submit(&c, &o, &v, received(&v)).unwrap();
        let id = read_topup(&c, &o.id, &o.user)
            .unwrap()
            .correction_order_id
            .unwrap();
        assert_eq!(balance(&c, &o.user), 475 * 86400);
        v.version += 1;
        if dispute {
            v.payment.status = "DISPUTED".into();
            notify(&c, &cl, &v, "withdrawn");
        } else {
            v.refund.status = "REFUNDED".into();
        }
        observe(&c, &o, &cl, &v);
        let open_case = || {
            c.query_row("SELECT EXISTS(SELECT 1 FROM market_finance_reconciliation_cases WHERE object_id=?1 AND status='open')",params![id],|r|r.get::<_,bool>(0)).unwrap()
        };
        assert!(open_case());
        let mut reverse = request(&v, "reverse");
        reverse["evidence"] = json!("REVERSED-123");
        reverse["amountMinor"] = json!(500);
        reverse["dryRun"] = json!(true);
        if !dispute {
            let mut refund = reverse.clone();
            refund["action"] = json!("refund");
            refund["dryRun"] = json!(false);
            submit(&c, &o, &v, refund).unwrap();
        }
        let preview = submit(&c, &o, &v, reverse.clone()).unwrap();
        assert_eq!(preview["orderId"], id);
        assert_eq!(balance(&c, &o.user), 475 * 86400);
        reverse["dryRun"] = json!(false);
        reverse["expectedShortfallMinor"] = json!(0);
        submit(&c, &o, &v, reverse.clone()).unwrap();
        assert!(submit(&c, &o, &v, reverse).is_err());
        assert!(!open_case());
        if dispute {
            paid(&mut v, o.fen, "INFERRED");
            observe(&c, &o, &cl, &v);
            assert!(open_case());
            assert!(submit(&c, &o, &v, received(&v)).is_err());
        }
        assert_eq!(load(&c, &o.id).unwrap().status, "expired");
        assert_eq!(balance(&c, &o.user), 0);
        assert_eq!(
            crate::market_reconcile::audit_finance_tx(&c, &now()).unwrap(),
            0
        );
    }
}

#[test]
fn concurrent_received_submissions_post_once() {
    let dir = crate::test_support::TestDirectory::new().unwrap();
    let path = dir.path().join("perpay.sqlite");
    let (c, rt, cl) = fixture_on(crate::test_support::database_at(&path).unwrap());
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 3600, "MANUAL");
    observe(&c, &o, &cl, &v);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let run = || {
            let db = Connection::open(&path).unwrap();
            db.pragma_update(None, "busy_timeout", 5000_i64).unwrap();
            barrier.wait();
            submit(&db, &o, &v, received(&v)).is_ok()
        };
        let a = scope.spawn(run);
        let b = scope.spawn(run);
        assert_ne!(a.join().unwrap(), b.join().unwrap());
    });
    assert_eq!(balance(&c, &o.user), 475 * 86400);
    assert_eq!(notices(&c, "topup_credited_received"), 1);
}

#[test]
fn payment_comparison_is_read_only_and_cannot_override_risk_during_review() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    paid(&mut v, 5000, "MANUAL");
    observe(&c, &o, &cl, &v);
    let compare = || {
        submit(&c,&o,&v,json!({"action":"credit","dryRun":true,"expectedVersion":v.version,"expectedReceivedFen":5000})).unwrap()
    };
    assert_eq!(compare()["orderBlock"], "short");
    c.execute(
        "UPDATE market_financial_risk_policy SET topup_circuit_open=1",
        [],
    )
    .unwrap();
    assert_eq!(compare()["receivedBlock"], "risk");
    assert_eq!(
        load(&c, &o.id).unwrap().review.as_deref(),
        Some("perpay_manual")
    );
    assert_eq!(submit(&c, &o, &v, received(&v)).unwrap()["blocked"], true);
    open_reconciliation_case_tx(&c, "wallet_projection_mismatch", "wallet", &o.user, &now())
        .unwrap();
    assert_eq!(compare()["receivedBlock"], "risk");
    assert_eq!(submit(&c, &o, &v, received(&v)).unwrap()["blocked"], true);
    assert_eq!(balance(&c, &o.user), 0);
    assert!(!owner_payment_resolved_tx(&c, &o.id).unwrap());
    c.execute(
        "UPDATE market_financial_risk_policy SET topup_circuit_open=0",
        [],
    )
    .unwrap();
    assert!(compare()["receivedBlock"].is_null());
    submit(&c, &o, &v, received(&v)).unwrap();
    assert!(balance(&c, &o.user) > 0);
}

#[test]
fn reassignment_checks_the_correction_even_after_closing_a_dispute() {
    let (c, rt, cl) = fixture();
    let first = start(&c, &rt, "previous");
    let next = start(&c, &rt, "next");
    let mut a = open(&first);
    let mut b = open(&next);
    paid(&mut a, 3600, "MANUAL");
    paid(&mut b, 3600, "MANUAL");
    observe(&c, &first, &cl, &a);
    observe(&c, &next, &cl, &b);
    submit(&c, &first, &a, received(&a)).unwrap();
    a.version += 1;
    a.payment.status = "DISPUTED".into();
    observe(&c, &first, &cl, &a);
    submit(&c, &first, &a, request(&a, "resolve")).unwrap();
    let mut transfer = request(&b, "credit");
    transfer["creditReceived"] = json!(true);
    transfer["relatedOrderId"] = json!(first.id);
    transfer["evidence"] = json!("ALIPAY-next");
    assert!(submit(&c, &next, &b, transfer.clone()).is_err());
    let mut reverse = request(&a, "reverse");
    reverse["expectedShortfallMinor"] = json!(0);
    reverse["amountMinor"] = json!(500);
    submit(&c, &first, &a, reverse).unwrap();
    submit(&c, &next, &b, transfer).unwrap();
    assert_eq!(balance(&c, &first.user), 0);
    assert_eq!(balance(&c, &next.user), 475 * 86400);
}

#[test]
fn every_alipay_review_outcome_ends_the_buyers_report() {
    for (action, result) in [
        ("credit", "credited"),
        ("refund", "refunded"),
        ("resolve", "not_found"),
    ] {
        let (c, rt, cl) = fixture();
        let o = start(&c, &rt, "buyer");
        let mut v = open(&o);
        paid(&mut v, 3600, "MANUAL");
        if action == "resolve" {
            v.payment.status = "DISPUTED".into();
        }
        observe(&c, &o, &cl, &v);
        payment_report::submit_tx(&c, &o.id, "buyer", "2026113022000012").unwrap();
        let open_reports = || {
            c.query_row(
                "SELECT COUNT(*) FROM market_topup_orders
                 WHERE payment_reported_at IS NOT NULL AND payment_report_ended_at IS NULL",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        assert_eq!(open_reports(), 1);
        let mut body = if action == "credit" {
            received(&v)
        } else {
            request(&v, action)
        };
        body["dryRun"] = json!(true);
        submit(&c, &o, &v, body.clone()).unwrap();
        assert_eq!(open_reports(), 1);
        body["dryRun"] = json!(false);
        submit(&c, &o, &v, body).unwrap();
        assert_eq!(open_reports(), 0);
        let view = read_topup(&c, &o.id, "buyer").unwrap();
        assert_eq!(view.payment_report.unwrap().result.as_deref(), Some(result));
        // Only an order closed without a payment can be reported again.
        assert_eq!(view.can_report_payment, action == "resolve");
    }
}

#[test]
fn received_credit_reverses_only_through_perpay_and_never_above_the_booked_amount() {
    let (c, rt, cl) = fixture();
    let o = start(&c, &rt, "buyer");
    let mut v = open(&o);
    // Ordered $10.00, received ¥36.00, so $5.00 gross was booked.
    paid(&mut v, 3600, "MANUAL");
    observe(&c, &o, &cl, &v);
    submit(&c, &o, &v, received(&v)).unwrap();
    let view = |id: &str| read_topup(&c, id, &o.user).unwrap();
    let id = view(&o.id).correction_order_id.unwrap();

    // The Owner-entered refund of Binance and DujiaoPay is refused here,
    // for the original order and for its correction.
    for target in [&o.id, &id] {
        for dry_run in [true, false] {
            let request = owner_actions::ReverseRequest {
                amount_minor: 100,
                evidence_reference: "OWNER-REFUND-1".into(),
                reason_code: "external_refund".into(),
                dry_run,
                expected_shortfall_minor: Some(0),
            }
            .with_confirmation(true);
            assert_eq!(
                owner_actions::apply_reversal_tx(&c, target, "owner", &request, &now())
                    .err()
                    .unwrap()
                    .code(),
                Some("topup_refund_perpay")
            );
        }
    }
    assert_eq!(balance(&c, &o.user), 475 * 86400);
    assert_eq!(notices(&c, "topup_reversed"), 0);

    let refund = |amount: i64, reference: &str| {
        let mut body = request(&v, "refund");
        body["evidence"] = json!(reference);
        body["amountMinor"] = json!(amount);
        body
    };
    let reverse = |amount: i64, reference: &str| {
        let mut body = refund(amount, reference);
        body["action"] = json!("reverse");
        body["expectedShortfallMinor"] = json!(0);
        body
    };
    // The cap is what was booked, not what was ordered.
    assert!(submit(&c, &o, &v, refund(501, "REFUND.over:1")).is_err());
    submit(&c, &o, &v, refund(200, "REFUND.part:1")).unwrap();
    // While the refund waits, the buyer sees a review, not a reversal.
    let waiting = view(&id);
    assert!(waiting.perpay.unwrap().review && waiting.reversed_minor == 0);
    // Another channel cannot use the same refund, in any case.
    assert_eq!(
        owner_actions::check_refund_reference_tx(&c, "refund.PART:1", None)
            .err()
            .unwrap()
            .code(),
        Some("topup_refund_reused")
    );
    submit(&c, &o, &v, reverse(200, "REFUND.part:1")).unwrap();
    let part = view(&id);
    assert_eq!(
        (part.reversed_minor, part.reversed_credit_minor),
        (200, 190)
    );
    assert_eq!(part.credit_amount_minor, 475);
    assert!(!part.perpay.unwrap().review);
    assert!(submit(&c, &o, &v, refund(301, "REFUND.over:2")).is_err());
    submit(&c, &o, &v, refund(300, "REFUND.rest:1")).unwrap();
    submit(&c, &o, &v, reverse(300, "REFUND.rest:1")).unwrap();
    assert!(submit(&c, &o, &v, refund(1, "REFUND.more:1")).is_err());

    let done = view(&id);
    assert_eq!(
        (done.reversed_minor, done.reversed_credit_minor),
        (500, 475)
    );
    assert_eq!(done.corrects_order_id.as_ref(), Some(&o.id));
    // The original still only points to its correction.
    let original = view(&o.id);
    assert_eq!(original.correction_order_id.as_ref(), Some(&id));
    assert_eq!(original.reversed_minor, 0);
    assert!(original.refund_reference.is_none());
    assert_eq!(balance(&c, &o.user), 0);
    let mut sent = c
        .prepare(
            "SELECT payload_json FROM market_notification_outbox
             WHERE event_kind='topup_reversed' ORDER BY rowid",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str::<Value>(&p.unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(sent.len(), 2);
    let last = sent.pop().unwrap();
    assert_eq!(last["orderId"], json!(id));
    assert_eq!(last["channel"], "perpay");
    assert_eq!(last["fromWalletMinor"], 285);
    assert_eq!(last["remainingCreditMinor"], 0);
    assert_eq!(sent[0]["remainingCreditMinor"], 285);
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(&c, &now()).unwrap(),
        0
    );
}

#[test]
fn fx_health_follows_quote_deadlines_and_only_alerts_for_active_alipay() {
    use channel_health::Availability::{Down, Ok as Healthy};
    let (c, _, cl) = fixture();
    let at = Utc::now();
    let rate = |age, source_age| {
        c.execute(
            "UPDATE market_fx_rate_cache SET fetched_at=?1,source_timestamp=?2",
            params![at.timestamp() - age, at.timestamp() - source_age],
        )
        .unwrap();
        channel_health::check_tx(&c, &cl.channel, KIND, 1, "canary", at)
            .unwrap()
            .availability
    };
    let tick = || channel_health::sync_tx(&c, HashMap::new(), at).unwrap();
    let count = |edge: &str| {
        c.query_row(
            "SELECT count(*) FROM operator_alert_signal_outbox
        WHERE kind='market_payment_fx_stale' AND transition=?1",
            params![edge],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(rate(59 * 60, 59 * 60), Healthy);
    tick();
    assert_eq!(rate(61 * 60, 61 * 60), Down);
    c.execute("UPDATE market_payment_channels SET rollout_state='off'", [])
        .unwrap();
    tick();
    assert_eq!(count("firing"), 0);
    c.execute(
        "UPDATE market_payment_channels SET rollout_state='canary'",
        [],
    )
    .unwrap();
    tick();
    tick();
    assert_eq!(rate(0, 48 * 3600 + 1), Down);
    tick();
    assert_eq!(count("firing"), 1);
    assert!(buyer_channel_views(&c, false).unwrap().is_empty());
    c.execute(
        "UPDATE market_payment_channels SET rollout_state='live'",
        [],
    )
    .unwrap();
    let channels = buyer_channel_views(&c, false).unwrap();
    assert_eq!(channels[0].reason, Some("fx_stale"));
    assert_eq!(
        topup_availability_tx(&c, &finance_readiness_tx(&c).unwrap()).unwrap(),
        ("public_down", vec!["alipay"])
    );
    super::super::tests::fixture_revision(&c, 1);
    assert_eq!(
        topup_availability_tx(&c, &finance_readiness_tx(&c).unwrap()).unwrap(),
        ("public", vec!["alipay"])
    );
    assert_eq!(rate(0, 0), Healthy);
    tick();
    tick();
    assert_eq!(count("resolved"), 1);
}

fn fx_edges(c: &Connection, target: &str) -> (i64, i64) {
    c.query_row(
        "SELECT COUNT(*) FILTER (WHERE transition='firing'),COUNT(*) FILTER (WHERE transition='resolved')
         FROM operator_alert_signal_outbox WHERE kind='market_payment_fx_stale' AND fingerprint=?1",
        params![format!("market:payment_fx_stale:{target}")],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap()
}

fn voucher_alert(c: &Connection) -> Value {
    let raw: String = c.query_row(
        "SELECT details_json FROM operator_alert_signal_outbox WHERE entity_kind='voucher_market' AND transition='firing'",
        [], |r| r.get(0),
    ).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn voucher_fx_alert_uses_source_time_and_closes_independently_of_alipay() {
    let (c, _, cl) = fixture();
    let source = "2026-12-28T09:00:00Z"
        .parse::<chrono::DateTime<Utc>>()
        .unwrap();
    let tick = |minutes| {
        channel_health::sync_tx(
            &c,
            HashMap::new(),
            source + chrono::Duration::minutes(minutes),
        )
        .unwrap()
    };
    let vouchers = || fx_edges(&c, "voucher_market:cny");
    let perpay = || fx_edges(&c, &format!("payment_channel:{}", cl.channel));
    fx_listings(&c, "seller", "CNY", &[100]);
    c.execute(
        "UPDATE market_fx_rate_cache SET source_timestamp=?1,fetched_at=?1+86400",
        params![source.timestamp()],
    )
    .unwrap();
    tick(24 * 60 - 1);
    assert_eq!(vouchers(), (0, 0));
    for _ in 0..3 {
        tick(24 * 60 + 1);
    }
    assert_eq!(vouchers(), (1, 0));
    assert_eq!(perpay(), (0, 0));
    let details = voucher_alert(&c);
    assert_eq!(
        details["summaryZh"],
        "人民币汇率自 12-28 09:00 UTC 起没有更新。到 12-30 09:00 UTC 还没更新，人民币卡密会停售，更新后自动恢复。"
    );
    let en = details["summary"].as_str().unwrap();
    assert!(
        en.contains("12-28 09:00 UTC")
            && en.contains("12-30 09:00 UTC")
            && !en.contains("DujiaoPay")
    );

    tick(25 * 60 + 1);
    assert_eq!((vouchers(), perpay()), ((1, 0), (1, 0)));
    c.execute("UPDATE market_payment_channels SET rollout_state='off'", [])
        .unwrap();
    tick(25 * 60 + 2);
    assert_eq!((vouchers(), perpay()), ((1, 0), (1, 1)));
    c.execute(
        "UPDATE market_payment_channels SET rollout_state='canary'",
        [],
    )
    .unwrap();
    tick(25 * 60 + 3);
    c.execute("UPDATE market_voucher_listings SET active=0", [])
        .unwrap();
    tick(25 * 60 + 4);
    tick(25 * 60 + 5);
    assert_eq!((vouchers(), perpay()), ((1, 1), (2, 1)));
}

#[test]
fn missing_and_stale_voucher_rates_notify_only_stocked_sellers_once_per_source() {
    let c = crate::test_support::database().unwrap();
    let start = "2026-12-28T09:00:00Z"
        .parse::<chrono::DateTime<Utc>>()
        .unwrap();
    let tick = |at| channel_health::sync_tx(&c, HashMap::new(), at).unwrap();
    let update = |at: chrono::DateTime<Utc>| {
        c.execute(
            "INSERT OR REPLACE INTO market_fx_rate_cache VALUES(1,7200000,?1,?1)",
            params![at.timestamp()],
        )
        .unwrap();
        tick(at);
    };
    let alerts = || fx_edges(&c, "voucher_market:cny");
    let notices = || {
        c.prepare(
            "SELECT recipient_user_id,dedupe_key,payload_json FROM market_notification_outbox
                   WHERE event_kind='voucher_seller_changed' ORDER BY rowid",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
    };
    fx_listings(&c, "usd", "USD", &[100]);
    tick(start);
    assert_eq!(alerts(), (0, 0));
    fx_listings(&c, "seller", "CNY", &[100, 1000, 2000]);
    for user in ["suspended", "frozen", "empty", "delisted"] {
        fx_listings(&c, user, "CNY", &[100]);
    }
    c.execute_batch(
        "INSERT INTO market_voucher_seller_suspensions(user_id,version,suspended,reason,updated_at)
        VALUES('suspended',1,1,'test','2026-12-28T09:00:00Z');
        UPDATE market_voucher_cards SET frozen=1 WHERE holder='frozen';
        UPDATE market_voucher_cards SET state='held',listing_id=NULL WHERE holder='empty';
        UPDATE market_voucher_listings SET active=0 WHERE seller='delisted';",
    )
    .unwrap();
    tick(start);
    tick(start);
    assert_eq!(alerts(), (1, 0));
    assert_eq!(
        voucher_alert(&c)["summaryZh"],
        "还没有取到过人民币汇率，人民币卡密暂时卖不了，取到后自动开售。"
    );
    let mut expected = vec![(
        "seller".to_owned(),
        "voucher-rate:0:seller".to_owned(),
        json!({"rate":"missing"}).to_string(),
    )];
    assert_eq!(notices(), expected);
    for (i, source) in [start, start + chrono::Duration::days(3)]
        .into_iter()
        .enumerate()
    {
        update(source);
        assert_eq!(alerts(), (i as i64 + 1, i as i64 + 1));
        let deadline = source + chrono::Duration::hours(48);
        tick(deadline - chrono::Duration::minutes(1));
        tick(deadline);
        assert_eq!(notices(), expected);
        tick(deadline + chrono::Duration::minutes(1));
        tick(deadline + chrono::Duration::minutes(2));
        expected.push((
            "seller".to_owned(),
            format!("voucher-rate:{}:seller", source.timestamp()),
            json!({"rate":"stale"}).to_string(),
        ));
        assert_eq!(notices(), expected);
    }
}

#[test]
fn alipay_stop_is_specific_bilingual_and_closes_new_and_legacy_signals() {
    for (status, code, reason, zh, en) in [
        (
            503,
            "alipay_accounts_unavailable",
            "no_alipay_account",
            "没有可用的支付宝账号",
            "no Alipay account",
        ),
        (
            503,
            "site_paused",
            "site_paused",
            "站点已暂停",
            "site is paused",
        ),
        (
            503,
            "system_not_configured",
            "configuration",
            "收款配置不完整",
            "setup is incomplete",
        ),
        (
            401,
            "api_authentication_failed",
            "auth_failed",
            "凭据被拒绝",
            "credentials were rejected",
        ),
        (
            422,
            "validation_failed",
            "configuration",
            "收款配置不完整",
            "setup is incomplete",
        ),
        (
            0,
            "secret_unreadable",
            "secret_unreadable",
            "密钥解不开",
            "cannot be decrypted",
        ),
    ] {
        let (c, rt, cl) = fixture();
        c.execute(
            "UPDATE market_payment_channels SET rollout_state='live'",
            [],
        )
        .unwrap();
        if status == 0 {
            channel_health::stop_tx(
                &c,
                &cl.channel,
                None,
                "channel_disabled_secret_unreadable",
                code,
                &now(),
            )
            .unwrap();
        } else {
            let order = start(&c, &rt, "buyer");
            orders::finish_create(
                &c,
                &order.id,
                &cl,
                Err(client::Failure {
                    status,
                    code: code.into(),
                    retry: 5,
                }),
            )
            .unwrap();
        }
        settle::pause(&c, &cl, code).unwrap();
        let channel = channel_view_tx(&c, &cl.channel).unwrap();
        assert_eq!(channel.health.reason, Some(reason));
        assert!(channel.health.stopped_at.is_some());
        let buyer = buyer_channel_views(&c, false).unwrap();
        assert_eq!(buyer[0].reason, Some("unavailable"));
        assert!(!serde_json::to_string(&buyer).unwrap().contains(code));
        let (kind,raw):(String,String)=c.query_row("SELECT kind,details_json FROM operator_alert_signal_outbox WHERE entity_kind='payment_channel'",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(kind, "market_payment_channel_stopped");
        let facts: Value = serde_json::from_str(&raw).unwrap();
        let copy = crate::notification_compose::alert_copy(&kind, "", "firing", &facts);
        assert!(copy.summary_zh.contains(zh) && copy.summary_zh.contains("支付宝"));
        assert!(copy.summary_en.contains(en) && copy.summary_en.contains("Alipay"));
        assert!(facts["since"].is_string() && !raw.contains(KEY));
        let edges = |kind: &str, edge: &str| {
            c.query_row(
                "SELECT count(*) FROM operator_alert_signal_outbox
            WHERE kind=?1 AND transition=?2 AND entity_kind='payment_channel'",
                params![kind, edge],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        assert_eq!(edges(&kind, "firing"), 1);
        assert_eq!(edges("market_topup_reconcile_failing", "firing"), 0);
        enqueue_owner_signal_tx(
            &c,
            "topup_reconcile_failing",
            "payment_channel",
            &cl.channel,
            json!({}),
            &now(),
        )
        .unwrap();
        admin::set_mode(&c, &cl, "canary", channel.version).unwrap();
        channel_health::sync_tx(&c, HashMap::new(), Utc::now()).unwrap();
        assert_eq!(edges(&kind, "resolved"), 1);
        assert_eq!(edges("market_topup_reconcile_failing", "resolved"), 1);
    }
}

#[test]
fn perpay_creation_failures_exclude_busy_amount_and_recover_on_first_binding() {
    let (c, rt, cl) = fixture();
    for (user, status, code) in [
        ("busy", 503, "amount_slots_exhausted"),
        ("limited", 429, "api_rate_limited"),
        ("a", 0, "unknown"),
        ("b", 502, "bad_gateway"),
    ] {
        let o = start(&c, &rt, user);
        orders::finish_create(
            &c,
            &o.id,
            &cl,
            Err(client::Failure {
                status,
                code: code.into(),
                retry: 5,
            }),
        )
        .unwrap();
    }
    let health = || buyer_channel_views(&c, true).unwrap()[0].availability;
    assert_eq!(health(), channel_health::Availability::Ok);
    let o = start(&c, &rt, "c");
    orders::finish_create(
        &c,
        &o.id,
        &cl,
        Err(client::Failure {
            status: 0,
            code: "unknown".into(),
            retry: 5,
        }),
    )
    .unwrap();
    assert_eq!(health(), channel_health::Availability::Unstable);
    orders::finish_create(&c, &o.id, &cl, Ok(open(&o))).unwrap();
    assert_eq!(health(), channel_health::Availability::Ok);
}

#[test]
fn three_lost_dujiao_responses_allow_an_alipay_order_without_stopping_the_originals() {
    use super::super::tests::{fixture_revision, fixture_topup, gateway_error};
    let (c, rt, cl) = fixture();
    fixture_revision(&c, 1);
    for id in ["one", "two", "three"] {
        fixture_topup(&c, id, id, "creating", 1);
        record_create_failure_tx(
            &c,
            id,
            "channel",
            &gateway_error(dujiaopay::ERR_UNAVAILABLE),
            &now(),
        )
        .unwrap();
        supersede_payable_topups_tx(&c, "buyer", &now()).unwrap();
    }
    let order = start(&c, &rt, "buyer");
    orders::finish_create(&c, &order.id, &cl, Ok(open(&order))).unwrap();
    assert_eq!(load(&c, &order.id).unwrap().status, "pending");
    assert_eq!(pending_topups_tx(&c).unwrap().len(), 3);
    for id in ["one", "two", "three"] {
        assert!(
            read_topup(&c, id, "buyer")
                .unwrap()
                .buyer_abandoned_at
                .is_none()
        );
    }
}
