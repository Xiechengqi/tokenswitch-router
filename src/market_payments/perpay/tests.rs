use super::*;

const BASE: &str = "https://pay.example.com";
const KEY: &str = "ERERERERERERERERERERERERERERERERERERERERERE";
const KEY_ID: &str = "c45fbe13-bb39-4d31-a8b4-708bfe8fd9c3";
fn fixture() -> (Connection, MarketPaymentsRuntime, Client) {
    let c = crate::test_support::database().unwrap();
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
    paid(&mut v, 7199, "MANUAL");
    observe(&c, &o, &cl, &v);
    assert_eq!(load(&c, &o.id).unwrap().status, "review_required");
    assert_eq!(balance(&c, &o.user), 0);
    let decide = |v: &Order, body: Value| {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let res = review::decide(
            &tx,
            "owner",
            &load(&tx, &o.id).unwrap(),
            &serde_json::from_value(body).unwrap(),
            v,
        )?;
        tx.commit().unwrap();
        Ok::<_, AppError>(res)
    };
    let mut req = json!({"action":"credit","expectedVersion":2,"expectedReceivedFen":7199,"dryRun":false,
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
    let mut reverse = json!({"action":"reverse","expectedVersion":3,"expectedReceivedFen":7199,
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
    let decide = |o: &Local, v: &Order, body: Value| {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let res = review::decide(
            &tx,
            "owner",
            &load(&tx, &o.id).unwrap(),
            &serde_json::from_value(body).unwrap(),
            v,
        )?;
        tx.commit().unwrap();
        Ok::<_, AppError>(res)
    };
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
