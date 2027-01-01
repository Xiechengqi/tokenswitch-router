use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};

mod deposit;
mod disputes;
mod payments;
mod recovery;
mod reversals;

const AT: &str = "2026-11-29T23:55:00Z";
const MIDNIGHT: &str = "2026-11-30T00:05:00Z";
/// The Owner, who is party to no test order unless a test says so: every
/// order has someone independent to settle a dispute.
const OWNER: Option<&str> = Some("owner@example.test");

fn resolvers(owner: Option<&str>) -> trust::Resolvers<'_> {
    static ADMINS: std::sync::LazyLock<std::collections::HashSet<String>> =
        std::sync::LazyLock::new(|| {
            [
                "owner@example.test",
                "issuer@example.test",
                "handler@example.test",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect()
        });
    trust::Resolvers::new(owner, &ADMINS)
}

fn actor(c: &Connection, user: &str) -> AuthSession {
    let mut a = crate::market_finance_auth::test_session(c, user);
    let proof = id();
    let key = SigningKey::from_bytes(&[31; 32]);
    let signature = STANDARD.encode(key.sign(proof.as_bytes()).to_bytes());
    c.execute("INSERT INTO market_financial_request_proofs(id,user_id,session_id,device_id,nonce,binding,canonical,signature,public_key,created_at,expires_at) VALUES(?1,?2,?3,?4,?1,?5,?1,?6,?7,?8,'2100-01-01T00:00:00Z')",
        params![proof,user,a.session_id,a.auth_source_id,digest(&proof),signature,STANDARD.encode(key.verifying_key().as_bytes()),AT]).unwrap();
    a.financial_proof_id = Some(proof);
    a
}
fn fixture(minor: i64) -> (Connection, AuthSession, AuthSession) {
    let c = crate::test_support::database().unwrap();
    crate::market_finance_auth::test_session(&c, "owner");
    let seller = actor(&c, "issuer");
    let buyer = actor(&c, "buyer");
    crate::market_wallet::credit_verified_topup_tx(
        &c,
        &seller.user_id,
        "opening-balance",
        minor,
        "topup",
        AT,
    )
    .unwrap();
    (c, seller, buyer)
}
fn transaction<T>(
    c: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let tx = c
        .transaction_with_behavior(crate::db::TransactionBehavior::Immediate)
        .unwrap();
    let value = f(&tx)?;
    tx.commit().unwrap();
    Ok(value)
}
fn balance(c: &Connection, a: &AuthSession) -> i64 {
    wallet_snapshot_tx(c, &a.user_id).unwrap().available_units
}
fn view(
    c: &Connection,
    a: &AuthSession,
    name: &str,
    id: &str,
    time: &str,
) -> Result<Value, AppError> {
    let query = serde_json::from_value(json!({"view":name,"id":id})).unwrap();
    read::get(c, a, &resolvers(OWNER), &query, false, None, time)
}
/// The caller's cards one by one; `state` "" is what they hold now.
fn own_cards(c: &Connection, a: &AuthSession, state: &str, face: i64) -> Value {
    let query = serde_json::from_value(json!({"view":"cards","state":state,"face":face})).unwrap();
    read::get(c, a, &resolvers(OWNER), &query, false, None, AT).unwrap()
}
/// One key ring for the whole test binary, so tags and seals agree.
fn vault() -> &'static Vault {
    static VAULT: std::sync::LazyLock<Vault> = std::sync::LazyLock::new(Vault::for_test);
    &VAULT
}
fn issue(c: &Connection, a: &AuthSession, face: i64) -> String {
    let batch = transaction(c, |tx| cards::issue(tx, vault(), a, face, 1, AT)).unwrap();
    c.query_row(
        "SELECT id FROM market_voucher_cards WHERE batch_id=?1",
        params![batch["id"].as_str().unwrap()],
        |r| r.get(0),
    )
    .unwrap()
}
fn payment(currency: &str) -> Payment {
    Payment {
        currency: currency.into(),
        method: "Bank".into(),
        instructions: "Reference account A".into(),
        qr: None,
    }
}
fn payment_version(c: &Connection, a: &AuthSession) -> i64 {
    c.query_row(
        "SELECT COALESCE(MAX(version),0) FROM market_voucher_seller_payment WHERE seller=?1",
        params![a.user_id],
        |r| r.get(0),
    )
    .unwrap()
}
/// Saves the seller's payment setup, checked as the HTTP handler checks it.
fn save_payment(
    c: &Connection,
    a: &AuthSession,
    version: i64,
    payment: &Payment,
) -> Result<Value, AppError> {
    listings::save_payment(c, a, version, &payment.validated()?, AT)
}
/// Lists one card at half its face value, creating the seller's USD payment
/// setup first.
fn listing(c: &Connection, a: &AuthSession, card: &str) -> String {
    if payment_version(c, a) == 0 {
        save_payment(c, a, 0, &payment("USD")).unwrap();
    }
    listings::list_cards(c, vault(), a, &[card.into()], 5_000, AT).unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
pub(crate) fn fx_listings(c: &Connection, user: &str, currency: &str, faces: &[i64]) {
    let seller = actor(c, user);
    crate::market_wallet::credit_verified_topup_tx(
        c,
        user,
        &format!("opening-{user}"),
        faces.iter().sum(),
        "topup",
        AT,
    )
    .unwrap();
    save_payment(c, &seller, 0, &payment(currency)).unwrap();
    for &face in faces {
        listing(c, &seller, &issue(c, &seller, face));
    }
}

/// Shows the codes of unused cards, as one flip or an export does.
fn reveal(
    c: &Connection,
    a: &AuthSession,
    ids: &[String],
    time: &str,
) -> Result<Vec<String>, AppError> {
    let shown = transaction(c, |tx| cards::reveal(tx, vault(), a, ids, false, time))?;
    Ok(shown["codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["code"].as_str().unwrap().to_owned())
        .collect())
}
fn redeem_code(c: &Connection, a: &AuthSession, code: &str, time: &str) -> Result<Value, AppError> {
    transaction(c, |tx| {
        cards::redeem_code(tx, vault(), a, code, "192.0.2.9", time)
    })
}
fn redeem_own(c: &Connection, a: &AuthSession, card: &str, time: &str) -> Result<Value, AppError> {
    transaction(c, |tx| cards::redeem_cards(tx, a, &[card.into()], time))
}
fn state(c: &Connection, card: &str) -> String {
    c.query_row(
        "SELECT state FROM market_voucher_cards WHERE id=?1",
        params![card],
        |r| r.get(0),
    )
    .unwrap()
}
/// The unit price a buyer sees on the listing now.
fn unit(c: &Connection, listing: &str) -> i64 {
    let (face, currency, bps): (i64, String, i64) = c
        .query_row(
            "SELECT face_minor,currency,multiplier_bps FROM market_voucher_listings WHERE id=?1",
            params![listing],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    Pricing::load(c, AT)
        .unwrap()
        .unit(face, &currency, bps)
        .unwrap()
}
fn buy(c: &Connection, a: &AuthSession, listing: &str) -> String {
    let price = unit(c, listing);
    transaction(c, |tx| {
        orders::buy(
            tx,
            a,
            &resolvers(OWNER),
            listing,
            1,
            1,
            price,
            false,
            "192.0.2.7",
            AT,
        )
    })
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}

// Check the actual outbox recipients as well as the role used to render each notice.
fn order_notices(c: &Connection, id: &str, action: &str, expected: &[&str]) -> Vec<Value> {
    let (roles, payloads): (Vec<String>, Vec<Value>) = c.prepare(
        "SELECT CASE n.recipient_user_id WHEN o.buyer THEN 'buyer' WHEN o.seller THEN 'seller'
                    ELSE n.recipient_user_id END, n.payload_json
         FROM market_notification_outbox n JOIN market_voucher_orders o ON o.id=n.object_id
         WHERE n.event_kind='voucher_order_updated' AND o.id=?1 AND json_extract(n.payload_json,'$.action')=?2
         ORDER BY n.rowid",
    ).unwrap().query_map(params![id, action], |r| {
        Ok((r.get(0)?, serde_json::from_str(&r.get::<_,String>(1)?).unwrap()))
    }).unwrap().map(Result::unwrap).unzip();
    assert_eq!(roles, expected, "{action}");
    for (role, p) in roles.iter().zip(&payloads) {
        assert_eq!(
            p["role"],
            if role == "owner" {
                "handler"
            } else {
                role.as_str()
            }
        );
        assert!(p.as_object().unwrap().keys().all(|k| matches!(
            k.as_str(),
            "orderId"
                | "action"
                | "status"
                | "role"
                | "version"
                | "faceMinor"
                | "quantity"
                | "payMinor"
                | "currency"
                | "dueAt"
                | "minutes"
                | "deliveredBy"
        )));
    }
    payloads
}

#[test]
fn voucher_reminder_keeps_the_locked_total_and_escalation_time_across_notes_and_rounds() {
    use orders::Operation::{Note, Paid};
    let (c, seller, buyer) = fixture(2000);
    let now = parse_time(AT).unwrap().timestamp();
    c.execute("INSERT INTO market_fx_rate_cache(id,rate_micros,source_timestamp,fetched_at) VALUES(1,7200000,?1,?1)", params![now-3600]).unwrap();
    save_payment(&c, &seller, 0, &payment("CNY")).unwrap();
    let cards = [issue(&c, &seller, 1000), issue(&c, &seller, 1000)];
    let listing = listings::list_cards(&c, vault(), &seller, &cards, 5_000, AT).unwrap();
    let item = listing["id"].as_str().unwrap();
    let r = resolvers(OWNER);
    let bought = orders::buy(
        &c,
        &buyer,
        &r,
        item,
        1,
        2,
        unit(&c, item),
        false,
        "192.0.2.7",
        AT,
    )
    .unwrap();
    let id = bought["id"].as_str().unwrap();
    let ordered = order_notices(&c, id, "ordered", &["seller"]);
    assert_eq!(
        ordered[0]["dueAt"],
        view(&c, &buyer, "order", id, AT).unwrap()["deadline"]
    );
    orders::act(&c, &buyer, &r, id, 1, Paid, None, MIDNIGHT).unwrap();
    let paid = order_notices(&c, id, "paid", &["seller"]);
    let at = |hours: i64| after(MIDNIGHT, hours * 60).unwrap();
    orders::expire_orders(&c, &at(19)).unwrap();
    order_notices(&c, id, "reminder", &[]);
    orders::expire_orders(&c, &at(20)).unwrap();
    let reminder = order_notices(&c, id, "reminder", &["seller"]);
    for p in [&ordered[0], &paid[0], &reminder[0]] {
        assert_eq!(p["quantity"], 2);
        assert_eq!(p["faceMinor"], 1000);
        assert_eq!(p["payMinor"], 7200);
        assert_eq!(p["currency"], "CNY");
    }
    for p in [&paid[0], &reminder[0]] {
        assert_eq!(p["dueAt"], at(24));
        assert_eq!(p["status"], "paid");
        assert_eq!(p["version"], 2);
    }
    orders::act(
        &c,
        &buyer,
        &r,
        id,
        2,
        Note,
        Some("private receipt"),
        &at(21),
    )
    .unwrap();
    order_notices(&c, id, "note", &["seller"]);
    orders::act(&c, &seller, &r, id, 3, Note, Some("bank details"), &at(22)).unwrap();
    order_notices(&c, id, "note", &["seller", "buyer"]);
    for _ in 0..10 {
        orders::expire_orders(&c, &at(23)).unwrap();
    }
    order_notices(&c, id, "escalated", &[]);
    orders::expire_orders(&c, &at(24)).unwrap();
    order_notices(&c, id, "reminder", &["seller"]);
    let escalated = order_notices(&c, id, "escalated", &["buyer", "seller"]);
    assert_eq!(escalated[0]["status"], "disputed");
    assert_eq!(escalated[0]["version"], 5);
}

#[test]
fn voucher_owner_alerts_use_the_locked_card_price_and_no_payment_evidence() {
    use orders::Operation::{Dispute, Late, Paid};
    for (action, zh, en) in [
        (
            "late",
            "订单关闭后说已付款",
            "reported payment after the order closed",
        ),
        ("disputed", "付款有争议", "The payment is disputed"),
        (
            "escalated",
            "24 小时仍未解决",
            "reported payment 24 hours ago",
        ),
    ] {
        let (c, seller, buyer) = fixture(1000);
        let listing = listing(&c, &seller, &issue(&c, &seller, 1000));
        let id = buy(&c, &buyer, &listing);
        let r = resolvers(OWNER);
        if action != "late" {
            orders::act(&c, &buyer, &r, &id, 1, Paid, None, AT).unwrap();
        }
        let later = after(AT, 25 * 60).unwrap();
        if action != "disputed" {
            orders::expire_orders(&c, &later).unwrap();
        }
        if action != "escalated" {
            let op = if action == "late" { Late } else { Dispute };
            orders::act(
                &c,
                &buyer,
                &r,
                &id,
                2,
                op,
                Some("private-receipt"),
                if action == "late" { &later } else { AT },
            )
            .unwrap();
        }
        let copy = crate::notification_compose::check_owner_signal(
            &c,
            "market_voucher_dispute",
            &id,
            "$5.00",
            zh,
            en,
        );
        assert!(
            copy.summary_zh.contains("$10 卡密订单")
                && copy.summary_en.contains("$10 voucher order")
        );
    }
}

#[test]
fn delivery_or_dispute_before_twenty_hours_prevents_a_reminder() {
    use orders::Operation::{Deliver, Dispute, Paid};
    for op in [Deliver, Dispute] {
        let (c, seller, buyer) = fixture(100);
        let listing = listing(&c, &seller, &issue(&c, &seller, 100));
        let id = buy(&c, &buyer, &listing);
        let r = resolvers(OWNER);
        orders::act(&c, &buyer, &r, &id, 1, Paid, None, AT).unwrap();
        let party = if op == Deliver { &seller } else { &buyer };
        orders::act(&c, party, &r, &id, 2, op, Some("bank record"), AT).unwrap();
        let later = after(AT, 20 * 60).unwrap();
        orders::expire_orders(&c, &later).unwrap();
        order_notices(&c, &id, "reminder", &[]);
        if op == Deliver {
            let delivery = order_notices(&c, &id, "delivered", &["buyer", "seller"]);
            assert_eq!(delivery[1]["deliveredBy"], "seller");
        } else {
            order_notices(&c, &id, "disputed", &["seller"]);
            orders::resolve(
                &c,
                &actor(&c, "operator"),
                &id,
                3,
                orders::Decision::Return,
                "unpaid",
                &later,
            )
            .unwrap();
            order_notices(&c, &id, "returned", &["buyer", "seller"]);
        }
    }
}

#[test]
fn exactly_one_dollar_and_all_fixed_faces_are_fully_funded() {
    for face in FACES {
        let (c, seller, _) = fixture(face);
        assert!(cards::issue(&c, vault(), &seller, 200, 1, AT).is_err());
        assert!(cards::issue(&c, vault(), &seller, face, 2, AT).is_err());
        let card = issue(&c, &seller, face);
        assert_eq!(balance(&c, &seller), 0);
        assert!(!audit::card_broken(&c, &card).unwrap());
        redeem_own(&c, &seller, &card, AT).unwrap();
        assert!(redeem_own(&c, &seller, &card, AT).is_err());
        assert_eq!(balance(&c, &seller), units_from_minor(face).unwrap());
        assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);
    }
}
#[test]
fn minting_preserves_only_the_unheld_part_of_running_paid_orders() {
    let (c, seller, _) = fixture(400);
    let finish = crate::token_market::running_paid_request(&c, &seller.user_id);
    let policy = || view(&c, &seller, "policy", "", AT).unwrap();
    assert_eq!(
        policy()["mintableUnits"],
        units_from_minor(200).unwrap().to_string()
    );
    assert_eq!(
        policy()["tokenReserve"],
        json!({"runningOrders":1,"setAsideUnits":units_from_minor(190).unwrap().to_string()})
    );
    let mint = |n| transaction(&c, |tx| cards::issue(tx, vault(), &seller, 100, n, AT));
    assert!(mint(3).is_err());
    mint(2).unwrap();
    assert_eq!(mintable(&c, &seller.user_id, AT).unwrap(), 0);
    finish();
    assert_eq!(
        policy()["mintableUnits"],
        units_from_minor(200).unwrap().to_string()
    );
    assert!(policy()["tokenReserve"].is_null());
    mint(2).unwrap();
}

#[test]
fn issuance_leaves_reserved_and_due_service_funds_in_the_wallet() {
    let (c, seller, _) = fixture(400);
    crate::market_wallet::reserve_wallet_tx(
        &c,
        &seller.user_id,
        "service",
        "reserved",
        "rental",
        units_from_minor(100).unwrap(),
        None,
        AT,
    )
    .unwrap();
    c.execute(
        "INSERT INTO market_platform_contracts(
            id, product_kind, product_ref, trial_scope_ref, quote_id, request_fingerprint,
            buyer_user_id, provider_user_id, offer_revision, billing_model, cycle_price_minor,
            renewal_policy, status, created_at, updated_at, last_evaluated_at)
         VALUES ('due','share','due','due','service-quote','fp',?1,'provider',1,'calendar_month',
                 200,'manual','trialing',?2,?2,?2)",
        params![seller.user_id, AT],
    )
    .unwrap();
    assert_eq!(
        mintable(&c, &seller.user_id, AT).unwrap(),
        units_from_minor(100).unwrap()
    );
    assert!(transaction(&c, |tx| cards::issue(tx, vault(), &seller, 100, 2, AT)).is_err());
    issue(&c, &seller, 100);
    assert_eq!(mintable(&c, &seller.user_id, AT).unwrap(), 0);
    let wallet = wallet_snapshot_tx(&c, &seller.user_id).unwrap();
    assert_eq!(wallet.held_units, units_from_minor(100).unwrap());
    assert_eq!(wallet.available_units, units_from_minor(200).unwrap());
}

#[test]
fn discounted_sale_reserves_across_midnight_and_credits_only_on_redemption() {
    let (c, seller, buyer) = fixture(1000);
    let card = issue(&c, &seller, 1000);
    let item = listing(&c, &seller, &card);
    let price = unit(&c, &item);
    assert!(
        transaction(&c, |tx| orders::buy(
            tx,
            &buyer,
            &resolvers(OWNER),
            &item,
            1,
            2,
            price,
            false,
            "192.0.2.7",
            AT
        ))
        .is_err()
    );
    let oid = buy(&c, &buyer, &item);
    let stranger = actor(&c, "stranger");
    assert!(view(&c, &stranger, "order", &oid, AT).is_err());
    assert!(
        !view(&c, &stranger, "listings", "", AT)
            .unwrap()
            .to_string()
            .contains("Reference account A")
    );
    // A card reserved by an order neither moves price tiers nor shows a code.
    assert!(listings::reprice_cards(&c, &seller, std::slice::from_ref(&card), 15_000, AT).is_err());
    let detail = view(&c, &buyer, "order", &oid, AT).unwrap();
    assert_eq!(detail["priceMinor"], 500);
    assert_eq!(detail["multiplierBps"], 5_000);
    assert_eq!(detail["faceMinor"], 1000);
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, MIDNIGHT).unwrap(),
        units_from_minor(1000).unwrap()
    );
    assert!(reveal(&c, &seller, std::slice::from_ref(&card), MIDNIGHT).is_err());
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        1,
        orders::Operation::Paid,
        None,
        MIDNIGHT,
    )
    .unwrap();
    orders::expire_orders(&c, "2026-12-02T00:00:00Z").unwrap();
    assert_eq!(
        view(&c, &buyer, "order", &oid, MIDNIGHT).unwrap()["state"],
        "disputed"
    );
    assert!(
        orders::resolve(
            &c,
            &seller,
            &oid,
            3,
            orders::Decision::Return,
            "own order",
            MIDNIGHT
        )
        .is_err()
    );
    orders::resolve(
        &c,
        &stranger,
        &oid,
        3,
        orders::Decision::Deliver,
        "Payment verified against bank record",
        "2026-12-02T00:01:00Z",
    )
    .unwrap();
    order_notices(&c, &oid, "reminder", &[]);
    let delivery = order_notices(&c, &oid, "delivered", &["buyer", "seller"]);
    assert_eq!(delivery[1]["deliveredBy"], "handler");
    assert_eq!(balance(&c, &buyer), 0);
    assert!(redeem_own(&c, &seller, &card, MIDNIGHT).is_err());
    redeem_own(&c, &buyer, &card, "2026-12-02T00:02:00Z").unwrap();
    assert_eq!(balance(&c, &buyer), units_from_minor(1000).unwrap());
    assert_eq!(audit::audit_tx(&c, "2026-12-02T00:02:00Z").unwrap(), 0);
}
fn hundreds(c: &Connection, a: &AuthSession, count: i64) -> Vec<String> {
    let batch = transaction(c, |tx| cards::issue(tx, vault(), a, 10_000, count, AT)).unwrap();
    cards::batch_cards(c, batch["id"].as_str().unwrap()).unwrap()
}

fn reveal_risk(c: &Connection, a: &AuthSession, ids: &[String], time: &str) -> Risk {
    let body = json!({"actor":a.user_id,"command":{"action":"revealCodes","cardIds":ids}});
    request_risk_tx(c, a, &serde_json::to_vec(&body).unwrap(), time).unwrap()
}

fn reveal_free(c: &Connection, a: &AuthSession, time: &str) -> i64 {
    view(c, a, "policy", "", time).unwrap()["revealFreeMinor"]
        .as_i64()
        .unwrap()
}

#[test]
fn reveal_window_uses_the_actor_holder_and_redemption_indexes() {
    let c = crate::test_support::database().unwrap();
    for (sql, indexes) in [
        (
            cards::CONFIRMED_REVEALS,
            &["market_voucher_events_actor"][..],
        ),
        (
            cards::REVEALED_CARDS,
            &[
                "market_voucher_cards_holder",
                "market_voucher_cards_redeemed_from",
            ][..],
        ),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(params!["issuer", AT], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap();
        for &index in indexes {
            assert!(
                plan.iter()
                    .any(|s| s.contains("SEARCH") && s.contains(index)),
                "{plan:?}"
            );
        }
    }
}

#[test]
fn two_preflighted_reveals_recheck_inside_the_write_transaction_and_reset_on_confirmation() {
    let (c, seller, _) = fixture(140_000);
    let cards = hundreds(&c, &seller, 14);
    let (first, second) = (&cards[..4], &cards[4..8]);
    let confirmed = "2026-11-29T23:55:00.100000001+00:00";
    let next = "2026-11-29T23:55:00.100000002Z";
    c.execute(
        "INSERT INTO auth_devices(id,public_key,kind,platform,app_version,created_at,last_seen_at)
        VALUES(?1,'key','browser','test','test',?2,?2)",
        params![seller.auth_source_id, AT],
    )
    .unwrap();
    c.execute("INSERT INTO user_password_credentials(user_id,password_hash,updated_at) VALUES(?1,'hash',?2)",
        params![seller.user_id,AT]).unwrap();
    // Each attempt has a separate proof. Confirmations bind the selection.
    let submit = |ids: &[String], key: &str, stepup: Option<&str>, time: &str| {
        let mut a = seller.clone();
        a.financial_proof_id = Some(key.into());
        c.execute("INSERT INTO market_financial_request_proofs(id,user_id,session_id,device_id,nonce,binding,canonical,signature,public_key,stepup_id,created_at,expires_at)
            VALUES(?1,?2,?3,?4,?1,?5,'','','key',?6,?7,'2100-01-01T00:00:00Z')",
            params![key,a.user_id,a.session_id,a.auth_source_id,digest(ids.join(",")),stepup,time]).unwrap();
        let command = Action::RevealCodes {
            card_ids: ids.to_vec(),
            hand_off: true,
        };
        transaction(&c, |tx| {
            crate::market_finance_auth::require_live_session_tx(tx, &a, time)?;
            http::apply_once(tx, &a, key, "user", &command, time, |tx, t| {
                command.authorize(tx, &a, t)?;
                cards::reveal(tx, vault(), &a, ids, true, t)
            })
        })
    };
    assert_eq!(reveal_risk(&c, &seller, first, AT), Risk::None);
    assert_eq!(reveal_risk(&c, &seller, second, AT), Risk::None);
    submit(first, "first-400", None, AT).unwrap();
    assert_eq!(reveal_free(&c, &seller, confirmed), 10_000);
    assert_eq!(reveal_risk(&c, &seller, second, confirmed), Risk::Immediate);
    assert!(matches!(
        submit(second, "second-400", None, confirmed),
        Err(AppError::Coded {
            code: "FINANCIAL_STEPUP_INVALID",
            ..
        })
    ));
    let counts: (i64, i64, i64, i64) = c
        .query_row(
            "SELECT COUNT(code_revealed_at),COUNT(handed_off_at),
         (SELECT COUNT(*) FROM market_voucher_events WHERE action IN('reveal','handoff')),
         (SELECT COUNT(*) FROM market_voucher_receipts) FROM market_voucher_cards",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(counts, (4, 4, 2, 1));
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, confirmed).unwrap(),
        units_from_minor(40_000).unwrap()
    );

    c.execute("INSERT INTO market_password_confirmations(id,user_id,session_id,binding,risk,created_at,completed_at,expires_at)
        VALUES('step',?1,?2,?3,'immediate',?4,?4,'2026-11-30T00:00:00Z')",
        params![seller.user_id,seller.session_id,digest(second.join(",")),confirmed]).unwrap();
    assert!(matches!(
        submit(first, "wrong-cards", Some("step"), confirmed),
        Err(AppError::Coded {
            code: "FINANCIAL_STEPUP_INVALID",
            ..
        })
    ));
    submit(second, "confirmed-400", Some("step"), confirmed).unwrap();
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, confirmed).unwrap(),
        units_from_minor(80_000).unwrap()
    );
    assert_eq!(reveal_free(&c, &seller, next), 50_000);
    // A first view at the same instant in another offset is covered too.
    let same = "2026-11-30T07:55:00.100000001+08:00";
    reveal(&c, &seller, &cards[8..9], same).unwrap();
    assert_eq!(reveal_free(&c, &seller, next), 50_000);
    assert_eq!(reveal_risk(&c, &seller, &cards[9..10], next), Risk::None);
    reveal(&c, &seller, &cards[9..10], next).unwrap();
    assert_eq!(reveal_free(&c, &seller, next), 40_000);
    assert_eq!(reveal_risk(&c, &seller, &cards[9..13], next), Risk::None);
    assert_eq!(
        reveal_risk(&c, &seller, &cards[10..], next),
        Risk::Immediate
    );
}

#[test]
fn reveal_threshold_counts_distinct_cards_and_only_new_value_against_the_window() {
    let (c, seller, _) = fixture(50_000);
    let mut cards = hundreds(&c, &seller, 4);
    for face in [5000, 2000, 2000].into_iter().chain([100; 10]) {
        cards.push(issue(&c, &seller, face));
    }
    let last = cards.len() - 1;
    let risk = |ids: &[String]| reveal_risk(&c, &seller, ids, MIDNIGHT);
    assert_eq!(risk(&[&cards[..4], &cards[..1]].concat()), Risk::None);
    assert_eq!(risk(&cards[..last]), Risk::None); // $499
    assert_eq!(risk(&cards), Risk::Immediate); // $500
    reveal(&c, &seller, &cards[..4], AT).unwrap();
    assert_eq!(risk(&[cards[4].clone(), cards[4].clone()]), Risk::None);
    assert_eq!(risk(&cards[..last]), Risk::None);
    assert_eq!(risk(&cards[4..last]), Risk::None);
    assert_eq!(risk(&cards[4..]), Risk::Immediate);
    reveal(&c, &seller, &cards[4..last], MIDNIGHT).unwrap();
    assert_eq!(reveal_free(&c, &seller, MIDNIGHT), 100);
    assert_eq!(risk(&cards[last..]), Risk::Immediate);
    assert_eq!(risk(&cards[..4]), Risk::None);
}

#[test]
fn rewatching_does_not_extend_the_exact_24_hour_window() {
    let (c, seller, _) = fixture(50_000);
    let cards = hundreds(&c, &seller, 5);
    reveal(&c, &seller, &cards[..4], AT).unwrap();
    reveal(&c, &seller, &cards[..4], MIDNIGHT).unwrap();
    let risk = |time| reveal_risk(&c, &seller, &cards[4..], time);
    assert_eq!(risk("2026-12-01T07:54:59.999999999+08:00"), Risk::Immediate);
    assert_eq!(risk("2026-12-01T07:55:00+08:00"), Risk::None);
    assert_eq!(risk("2026-11-30T23:55:01Z"), Risk::None);
}

#[test]
fn legacy_views_at_the_limit_only_gate_new_codes_or_a_large_batch() {
    let (c, seller, _) = fixture(70_000);
    let cards = hundreds(&c, &seller, 6);
    // Before the cumulative rule these could all be flipped without a password.
    c.execute(
        "UPDATE market_voucher_cards SET code_revealed_at=?1",
        params![AT],
    )
    .unwrap();
    let new = issue(&c, &seller, 10_000);
    assert_eq!(reveal_free(&c, &seller, MIDNIGHT), 0);
    assert_eq!(reveal_risk(&c, &seller, &cards[..1], MIDNIGHT), Risk::None);
    assert_eq!(
        reveal_risk(&c, &seller, &cards[..5], MIDNIGHT),
        Risk::Immediate
    );
    assert_eq!(reveal_risk(&c, &seller, &[new], MIDNIGHT), Risk::Immediate);
}

#[test]
fn only_live_codes_and_redemptions_by_someone_else_stay_in_the_holders_window() {
    let (c, seller, buyer) = fixture(70_000);
    let cards = hundreds(&c, &seller, 7);
    let codes = reveal(&c, &seller, &cards[..4], AT).unwrap();
    let free = || reveal_free(&c, &seller, MIDNIGHT);
    listing(&c, &seller, &cards[0]);
    listings::unlist_cards(&c, &seller, &cards[..1], AT).unwrap();
    assert_eq!(free(), 20_000);
    redeem_own(&c, &seller, &cards[1], AT).unwrap();
    assert_eq!(free(), 30_000);
    redeem_code(&c, &buyer, &codes[2], AT).unwrap();
    assert_eq!(free(), 30_000);
    assert_eq!(reveal_free(&c, &buyer, MIDNIGHT), 50_000);
    let other = [issue(&c, &buyer, 10_000)];
    assert_eq!(
        reveal_risk(&c, &seller, &[&cards[4..6], &other].concat(), AT),
        Risk::None
    );
    reveal(&c, &buyer, &other, AT).unwrap();
    assert_eq!(free(), 30_000);
    assert_eq!(
        reveal_risk(&c, &seller, &cards[4..], MIDNIGHT),
        Risk::Immediate
    );
}

#[test]
fn recent_views_do_not_change_issue_delivery_reclaim_or_handoff_review_risk() {
    let (c, seller, _) = fixture(50_100);
    let cards = hundreds(&c, &seller, 5);
    let listing = listing(&c, &seller, &issue(&c, &seller, 100));
    reveal(&c, &seller, &cards[..4], AT).unwrap();
    for (n, expected) in [(4, Risk::None), (5, Risk::Immediate)] {
        let order_id = format!("{n:048x}");
        c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,paid_at,created_ip)
            VALUES(?1,?2,1,'issuer','buyer',10000,?3,5000,'USD','Bank','account','paid',?4,?4,?4,'ip')",
            params![order_id,listing,n,AT]).unwrap();
        let card_ids = cards[5 - n as usize..].to_vec();
        for action in [
            Action::Issue {
                face_minor: 10_000,
                quantity: n,
                list_multiplier_bps: None,
            },
            Action::Order {
                order_id,
                version: 1,
                operation: orders::Operation::Deliver,
                note: None,
            },
            Action::ReclaimCards {
                card_ids: card_ids.clone(),
            },
            Action::ResolveHandoff {
                card_ids,
                handed_off: false,
            },
        ] {
            assert_eq!(action.risk(&c, &seller, MIDNIGHT).unwrap(), expected);
        }
    }
}

#[test]
fn a_shown_code_redeems_for_anyone_and_a_replay_never_repeats_it() {
    let (c, seller, buyer) = fixture(100);
    let card = issue(&c, &seller, 100);
    let command = Action::RevealCodes {
        card_ids: vec![card.clone()],
        hand_off: false,
    };
    let key = "flip-card-intent";
    let show = || {
        transaction(&c, |tx| {
            http::apply_once(tx, &seller, key, "user", &command, AT, |tx, t| {
                cards::reveal(tx, vault(), &seller, std::slice::from_ref(&card), false, t)
            })
        })
    };
    let shown = show().unwrap();
    let rid = shown["id"].as_str().unwrap();
    let code = shown["codes"][0]["code"].as_str().unwrap().to_owned();
    assert!(cards::is_code(&code));
    assert_eq!(shown["codes"][0]["cardId"], json!(card));
    assert_eq!(shown["codes"][0]["faceMinor"], json!(100));
    // The database keeps no plaintext.
    let stored: String = c
        .query_row(
            "SELECT code_lookup||code_cipher FROM market_voucher_cards WHERE id=?1",
            params![card],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!stored.contains(&code));
    let receipt = json!({"id":rid,"replayed":true});
    assert_eq!(show().unwrap(), receipt);
    assert_eq!(view(&c, &seller, "receipt", key, AT).unwrap(), receipt);
    assert!(view(&c, &buyer, "receipt", key, AT).is_err());
    assert!(
        transaction(&c, |tx| http::apply_once(
            tx,
            &seller,
            key,
            "user",
            &Action::Issue {
                face_minor: 100,
                quantity: 1,
                list_multiplier_bps: None,
            },
            AT,
            |_, _| panic!("must detect a changed intent")
        ))
        .is_err()
    );
    // Viewing the code uses the holder's outflow budget once; flipping the
    // card again shows the same code.
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, AT).unwrap(),
        units_from_minor(100).unwrap()
    );
    assert_eq!(
        reveal(&c, &seller, std::slice::from_ref(&card), AT).unwrap(),
        vec![code.clone()]
    );
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, AT).unwrap(),
        units_from_minor(100).unwrap()
    );
    assert!(reveal(&c, &buyer, std::slice::from_ref(&card), AT).is_err());
    // Codes are case-sensitive.
    let swapped: String = code
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect();
    if swapped != code {
        assert!(matches!(
            redeem_code(&c, &buyer, &swapped, AT),
            Err(AppError::NotFound(_))
        ));
    }
    let redeem = || {
        transaction(&c, |tx| {
            http::apply_once(
                tx,
                &buyer,
                "redeem-intent",
                "user",
                &Action::RedeemCode { code: code.clone() },
                AT,
                |conn, t| cards::redeem_code(conn, vault(), &buyer, &code, "192.0.2.9", t),
            )
        })
    };
    assert_eq!(redeem().unwrap(), json!({"id":card, "creditedMinor":100}));
    let credited = json!({"id":card, "creditedMinor":100, "replayed":true});
    assert_eq!(redeem().unwrap(), credited);
    assert_eq!(
        view(&c, &buyer, "receipt", "redeem-intent", AT).unwrap(),
        credited
    );
    assert_eq!(
        redeem_code(&c, &seller, &code, AT).unwrap_err().code(),
        Some("VOUCHER_ALREADY_REDEEMED")
    );
    assert_eq!(balance(&c, &buyer), units_from_minor(100).unwrap());
    // The value left the holder once, now as a redemption by another account.
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, AT).unwrap(),
        units_from_minor(100).unwrap()
    );
    // The holder is told, and still sees the card in their history.
    let told: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind='voucher_card_redeemed' AND object_id=?2",
            params![seller.user_id, card],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(told, 1);
    let history = own_cards(&c, &seller, "redeemed", 0);
    assert_eq!(history["items"][0]["redeemedByOther"], json!(true));
    // "spent" lists redeemed and exported cards together, and nothing in hand.
    let spent = own_cards(&c, &seller, "spent", 0);
    assert_eq!(spent["items"][0]["id"], json!(card));
    assert!(
        own_cards(&c, &seller, "", 0)["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != json!(card))
    );
    assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);
}
#[test]
fn listing_replaces_a_seen_code_and_hides_codes_until_delivery() {
    let (c, seller, buyer) = fixture(1100);
    let ten = issue(&c, &seller, 1000);
    let one = issue(&c, &seller, 100);
    let codes = reveal(&c, &seller, &[ten.clone(), one.clone()], AT).unwrap();
    assert_eq!(codes.len(), 2);
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, AT).unwrap(),
        units_from_minor(1100).unwrap()
    );
    let item = listing(&c, &seller, &ten);
    // The code seen before listing stops working, nobody can view the new
    // one, and the outflow it used is released.
    assert!(matches!(
        redeem_code(&c, &buyer, &codes[0], AT),
        Err(AppError::NotFound(_))
    ));
    assert!(reveal(&c, &seller, std::slice::from_ref(&ten), AT).is_err());
    assert_eq!(
        outgoing_units_tx(&c, &seller.user_id, AT).unwrap(),
        units_from_minor(100).unwrap()
    );
    // The unused card still redeems with its code.
    let result = redeem_code(&c, &buyer, &codes[1], AT).unwrap();
    assert_eq!(result["id"], json!(one));
    // The buyer receives the listed card and may view its new code.
    let oid = buy(&c, &buyer, &item);
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    orders::act(
        &c,
        &seller,
        &resolvers(OWNER),
        &oid,
        2,
        orders::Operation::Deliver,
        None,
        AT,
    )
    .unwrap();
    assert_eq!(state(&c, &ten), "held");
    let delivered = reveal(&c, &buyer, std::slice::from_ref(&ten), AT).unwrap();
    assert_ne!(delivered[0], codes[0]);
    assert!(reveal(&c, &seller, std::slice::from_ref(&ten), AT).is_err());
    let mine = own_cards(&c, &buyer, "", 0);
    assert_eq!(mine["items"][0]["sourceOrderId"], json!(oid));
    assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);
}
#[test]
fn wrong_codes_are_limited_per_account_and_address() {
    let (c, seller, buyer) = fixture(100);
    let card = issue(&c, &seller, 100);
    let code = reveal(&c, &seller, std::slice::from_ref(&card), AT)
        .unwrap()
        .remove(0);
    assert!(matches!(
        redeem_code(&c, &buyer, "VC-0000", AT),
        Err(AppError::NotFound(_))
    ));
    for _ in 0..cards::REDEEM_FAILURES_PER_HOUR {
        cards::record_failure(&c, &buyer.user_id, "198.51.100.1", AT).unwrap();
    }
    assert!(matches!(
        redeem_code(&c, &buyer, &code, AT),
        Err(AppError::TooManyRequests(_))
    ));
    // An hour later the attempts no longer count, and a day later they go.
    let later = "2026-11-30T01:00:00Z";
    assert_eq!(
        redeem_code(&c, &buyer, &code, later).unwrap()["id"],
        json!(card)
    );
    cards::prune_failures(&c, "2026-12-01T00:00:00Z").unwrap();
    let left: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM market_voucher_redeem_failures",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}
#[test]
fn released_stock_stays_listed_while_a_handler_reviews_a_late_payment() {
    let (c, seller, buyer) = fixture(100);
    let card = issue(&c, &seller, 100);
    let later = "2026-11-30T01:00:00Z";
    let item = listing(&c, &seller, &card);
    let oid = buy(&c, &buyer, &item);
    assert!(view(&c, &buyer, "order", &oid, later).unwrap()["instructions"].is_null());
    assert!(listings::unlist_cards(&c, &seller, std::slice::from_ref(&card), AT).is_err());
    orders::expire_orders(&c, later).unwrap();
    assert_eq!(state(&c, &card), "listed");
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        2,
        orders::Operation::Late,
        Some("Bank confirmed late payment"),
        later,
    )
    .unwrap();
    let todo = |user, owner, kind| {
        crate::market_todos::find(
            &c,
            user,
            owner,
            parse_time(later).unwrap().timestamp_millis(),
            kind,
        )
    };
    assert_eq!(todo("issuer", false, "voucher_late")["objectId"], oid);
    assert!(todo("buyer", false, "voucher_late").is_null());
    assert_eq!(todo("owner", true, "owner_vouchers")["count"], 1);
    assert!(todo("issuer", true, "owner_vouchers").is_null());
    let mut version = 3;
    for (who, reply, waiting) in [
        (&seller, "Not received", false),
        (&buyer, "Receipt attached", true),
    ] {
        orders::act(
            &c,
            who,
            &resolvers(OWNER),
            &oid,
            version,
            orders::Operation::Note,
            Some(reply),
            later,
        )
        .unwrap();
        version += 1;
        // The seller has work again only after the buyer answers, but can
        // deliver from the order at any time.
        assert_eq!(todo("issuer", false, "voucher_late").is_null(), !waiting);
        assert_eq!(
            view(&c, &seller, "order", &oid, later).unwrap()["missingCards"],
            0
        );
        assert_eq!(state(&c, &card), "listed");
        assert_eq!(todo("owner", true, "owner_vouchers")["count"], 1);
    }
    let third = actor(&c, "operator");
    orders::resolve(
        &c,
        &third,
        &oid,
        version,
        orders::Decision::CloseLate,
        "Bank transfer returned",
        later,
    )
    .unwrap();
    assert!(todo("issuer", false, "voucher_late").is_null());
    assert!(todo("owner", true, "owner_vouchers").is_null());
    order_notices(&c, &oid, "expired", &["buyer", "seller"]);
    order_notices(&c, &oid, "late", &["seller"]);
    order_notices(&c, &oid, "lateClosed", &["buyer", "seller"]);
    listings::unlist_cards(&c, &seller, std::slice::from_ref(&card), later).unwrap();
    redeem_own(&c, &seller, &card, later).unwrap();
    assert_eq!(balance(&c, &buyer), 0);
    assert!(!audit::order_broken(&c, &oid).unwrap());
}
#[test]
fn false_payment_correction_retains_original_evidence_and_does_not_move_money() {
    let (c, seller, buyer) = fixture(1000);
    let card = issue(&c, &seller, 1000);
    let item = listing(&c, &seller, &card);
    let oid = buy(&c, &buyer, &item);
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    orders::act(
        &c,
        &seller,
        &resolvers(OWNER),
        &oid,
        2,
        orders::Operation::Dispute,
        Some("Bank found no matching receipt"),
        AT,
    )
    .unwrap();
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        3,
        orders::Operation::Note,
        Some("Checking transfer"),
        AT,
    )
    .unwrap();
    let handler = actor(&c, "operator");
    orders::resolve(
        &c,
        &handler,
        &oid,
        4,
        orders::Decision::FalsePayment,
        "Payment statement reviewed",
        AT,
    )
    .unwrap();
    assert!(read::handler_can_read(&c, &handler.user_id, &oid).unwrap());
    let price = unit(&c, &item);
    assert!(
        transaction(&c, |tx| orders::buy(
            tx,
            &buyer,
            &resolvers(OWNER),
            &item,
            1,
            1,
            price,
            false,
            "192.0.2.7",
            AT
        ))
        .is_err()
    );
    assert!(
        orders::resolve(
            &c,
            &buyer,
            &oid,
            5,
            orders::Decision::ClearRestriction,
            "Correction",
            AT
        )
        .is_err()
    );
    orders::resolve(
        &c,
        &handler,
        &oid,
        5,
        orders::Decision::ClearRestriction,
        "New evidence reverses the decision",
        AT,
    )
    .unwrap();
    order_notices(&c, &oid, "disputed", &["buyer"]);
    order_notices(&c, &oid, "falsePayment", &["buyer", "seller"]);
    order_notices(&c, &oid, "clearRestriction", &["buyer", "seller"]);
    assert!(orders::restriction(&c, &oid).unwrap().is_none());
    assert!(
        orders::act(
            &c,
            &buyer,
            &resolvers(OWNER),
            &oid,
            6,
            orders::Operation::Appeal,
            Some("already corrected"),
            AT
        )
        .is_err()
    );
    assert!(!read::handler_can_read(&c, &handler.user_id, &oid).unwrap());
    assert_eq!(balance(&c, &buyer), 0);
    assert_ne!(buy(&c, &buyer, &item), oid);
    // Clearing the buyer restriction doesn't retroactively penalize the seller.
    sales(&c, &seller, &buyer, &item, AT, &[60; 5]);
    assert_eq!(seller_record(&c, &seller, AT)["onTimePercent"], 100.0);
}
#[test]
fn owner_delegates_disputes_and_a_suspended_seller_cannot_sell() {
    let (c, seller, buyer) = fixture(100);
    let owner = actor(&c, "owner");
    let operator = actor(&c, "operator");
    let email: String = c
        .query_row(
            "SELECT email_normalized FROM users WHERE id=?1",
            params![operator.user_id],
            |r| r.get(0),
        )
        .unwrap();
    let own_email: String = c
        .query_row(
            "SELECT email_normalized FROM users WHERE id=?1",
            params![owner.user_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(trust::set_dispute_handler_tx(&c, &owner.user_id, &own_email, 0, true, AT).is_err());
    assert!(trust::set_dispute_handler_tx(&c, &owner.user_id, &email, 1, true, AT).is_err());
    trust::set_dispute_handler_tx(&c, &owner.user_id, &email, 0, true, AT).unwrap();
    assert!(trust::dispute_handler_tx(&c, &operator.user_id).unwrap());
    trust::set_dispute_handler_tx(&c, &owner.user_id, &email, 1, false, AT).unwrap();
    assert!(!trust::dispute_handler_tx(&c, &operator.user_id).unwrap());

    let card = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &card);
    trust::set_suspension_tx(
        &c,
        &owner.user_id,
        &seller.user_id,
        0,
        true,
        "Chargeback",
        AT,
    )
    .unwrap();
    assert!(
        trust::set_suspension_tx(&c, &owner.user_id, &seller.user_id, 0, false, "Stale", AT)
            .is_err()
    );
    let market = view(&c, &buyer, "listings", "", AT).unwrap();
    assert!(market["items"].as_array().unwrap().is_empty());
    let price = unit(&c, &item);
    assert!(
        transaction(&c, |tx| orders::buy(
            tx,
            &buyer,
            &resolvers(OWNER),
            &item,
            1,
            1,
            price,
            false,
            "192.0.2.7",
            AT
        ))
        .is_err()
    );
    trust::set_suspension_tx(
        &c,
        &owner.user_id,
        &seller.user_id,
        1,
        false,
        "Reviewed",
        AT,
    )
    .unwrap();
    buy(&c, &buyer, &item);
}

/// Seed completed history independently of inventory and live purchase limits.
fn sales(
    c: &Connection,
    seller: &AuthSession,
    buyer: &AuthSession,
    listing: &str,
    at: &str,
    seconds: &[i64],
) {
    for &delay in seconds {
        let order = id();
        let paid = (parse_time(at).unwrap() - Duration::seconds(delay)).to_rfc3339();
        c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,quantity,price_minor,currency,method,instructions,state,created_at,deadline,created_ip,paid_at,delivered_at)
            SELECT ?1,id,version,seller,?2,face_minor,1,price_minor,currency,method,instructions,'delivered',?3,?3,'',?3,?4 FROM market_voucher_listings WHERE id=?5",
            params![order,buyer.user_id,paid,at,listing]).unwrap();
        record(c, "order", &order, "delivered", Some(seller), "", at).unwrap();
    }
}

fn seller_record(c: &Connection, seller: &AuthSession, at: &str) -> Value {
    view(c, seller, "paymentProfile", "", at).unwrap()["sellerRecord"].take()
}

#[tokio::test]
async fn monthly_sales_follow_the_session_and_utc_delivery_month() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    let state = proxy_test_state(&proxy_test_config("voucher-sales"), Default::default());
    let dec = "2025-12-31T23:59:59.999Z";
    let jan = "2026-01-01T00:00:00+00:00";
    {
        let c = state.store.conn.lock().await;
        for user in ["chen", "ben", "buyer-id"] {
            let session = crate::market_finance_auth::test_session(&c, user);
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![STANDARD.encode(Sha256::digest(user)), session.session_id],
            )
            .unwrap();
        }
        c.execute("INSERT INTO market_voucher_listings(id,seller,face_minor,currency,price_minor,method,instructions,active,version,created_at)
            VALUES('item','chen',100,'USD',100,'Bank','private',1,1,?1)", params![dec]).unwrap();
        let order = |id: &str,
                     state: &str,
                     at: &str,
                     currency: &str,
                     method: &str,
                     qty: i64,
                     price: i64| {
            c.execute("INSERT INTO market_voucher_orders(id,listing_id,listing_version,seller,buyer,face_minor,
                quantity,price_minor,currency,method,instructions,qr,state,created_at,deadline,created_ip,paid_at,delivered_at)
                VALUES(?1,'item',1,'chen','buyer-id',100,?2,?3,?4,?5,'secret instructions','secret QR',?6,?7,?7,'',
                    CASE WHEN ?6 IN ('paid','disputed','delivered','returned') THEN ?7 END,
                    CASE WHEN ?6='delivered' THEN ?8 END)",
                params![id,qty,price,currency,method,state,dec,at]).unwrap();
        };
        order("previous", "delivered", dec, "USD", "Bank", 1, 85);
        order("one", "delivered", jan, "USD", "=Pay", 3, 101);
        order("two", "delivered", jan, "USD", "=Pay", 1, 99);
        order("three", "delivered", jan, "USD", "Bank", 1, 110);
        order("four", "delivered", jan, "CNY", "Bank", 2, 712);
        for state in [
            "cancelled",
            "expired",
            "returned",
            "awaiting_payment",
            "paid",
            "disputed",
        ] {
            order(state, state, jan, "USD", "Bank", 1, 500);
        }
    }
    let app = router().with_state(state);
    for ext in ["", ".csv"] {
        for (user, month, status) in [
            ("expired", "2026-01", 401),
            ("chen", "2026-1", 400),
            ("chen", "9999-01", 400),
            ("ben", "2026-01&userId=chen", 400),
            ("ben", "2026-01", 200),
            ("buyer-id", "2026-01", 200),
            ("chen", "2025-12", 200),
            ("chen", "2026-01", 200),
        ] {
            let request = Request::builder()
                .uri(format!(
                    "/v1/market-wallet/voucher-sales{ext}?month={month}&locale=en"
                ))
                .header("authorization", format!("Bearer {user}"))
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{user} {month}{ext}");
            if status != 200 {
                continue;
            }
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            let body = String::from_utf8(
                to_bytes(response.into_body(), 10000)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            for private in ["buyer-id", "@", "secret", "instructions", "qr"] {
                assert!(!body.contains(private));
            }
            if ext.is_empty() {
                let v: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(v["month"], month);
                if user != "chen" {
                    assert_eq!(v["months"], json!([]));
                    assert_eq!(v["totals"], json!([]));
                    continue;
                }
                assert_eq!(v["months"], json!(["2026-01", "2025-12"]));
                if month == "2025-12" {
                    assert_eq!(v["totals"][0]["totalMinor"], 85);
                    continue;
                }
                assert_eq!(
                    v["totals"],
                    json!([
                        {"currency":"CNY","method":"Bank","orders":1,"quantity":2,"faceMinor":200,"totalMinor":1424,"unrecoveredOrders":0,"unrecoveredMinor":0},
                        {"currency":"USD","method":"=Pay","orders":2,"quantity":4,"faceMinor":400,"totalMinor":402,"unrecoveredOrders":0,"unrecoveredMinor":0},
                        {"currency":"USD","method":"Bank","orders":1,"quantity":1,"faceMinor":100,"totalMinor":110,"unrecoveredOrders":0,"unrecoveredMinor":0}
                    ])
                );
            } else if user != "chen" {
                assert_eq!(body.lines().count(), 1);
            } else if month == "2025-12" {
                assert_eq!(body.lines().count(), 2);
                assert!(body.contains("\"previous\",\"VPPREVIOUS\""));
            } else {
                assert!(body.starts_with("\u{feff}Delivered (UTC)"));
                assert_eq!(body.lines().count(), 5);
                assert!(body.contains(&format!(
                    "\"{jan}\",\"{dec}\",\"one\",\"VPONE\",1.00,3,USD,1.01,3.03,\"'=Pay\","
                )));
                assert!(body.contains(",1.00,1,USD,0.99,0.99,\"'=Pay\","));
                assert!(body.contains(",1.00,1,USD,1.10,1.10,\"Bank\","));
                assert!(body.contains(",1.00,2,CNY,7.12,14.24,\"Bank\","));
            }
        }
    }
}

#[test]
fn monthly_sales_use_the_seller_index_for_the_whole_range() {
    let c = crate::test_support::database().unwrap();
    for (sql, args) in [
        (sales::totals_sql(), params!["chen", "2025-12", "2026-01"]),
        (
            sales::export_sql(),
            params!["chen", "2025-12", "2026-01", 0, 512],
        ),
    ] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(args, |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<crate::db::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.lines().any(|l| l.contains("SEARCH o")
                && l.contains("market_voucher_orders_seller")
                && l.contains("delivered_at>")
                && l.contains("delivered_at<")),
            "{plan}"
        );
        assert!(
            !plan.contains("SCAN o") && !plan.contains("SCAN market_voucher_orders"),
            "{plan}"
        );
    }
}

#[test]
fn seller_sales_use_delivery_time_and_publish_only_the_summary() {
    let (c, seller, buyer) = fixture(100);
    let item = listing(&c, &seller, &issue(&c, &seller, 100));
    let cancelled = buy(&c, &buyer, &item);
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &cancelled,
        1,
        orders::Operation::Cancel,
        None,
        AT,
    )
    .unwrap();
    assert_eq!(seller_record(&c, &seller, AT)["newSeller"], true);

    let cutoff = after(AT, -90 * 1440).unwrap();
    sales(
        &c,
        &seller,
        &buyer,
        &item,
        &after(&cutoff, -1).unwrap(),
        &[10],
    );
    assert_eq!(
        seller_record(&c, &seller, AT),
        json!({
            "sold":0, "buyers":0, "releaseMinutes":null, "onTimePercent":null, "newSeller":false
        })
    );
    sales(&c, &seller, &buyer, &item, &cutoff, &[60, 600]);
    let two = seller_record(&c, &seller, AT);
    assert_eq!(two["sold"], 2);
    assert_eq!(two["releaseMinutes"], Value::Null);
    let other = actor(&c, "another-customer");
    sales(&c, &seller, &other, &item, AT, &[180]);
    let expected =
        json!({"sold":3,"buyers":2,"releaseMinutes":3.0,"onTimePercent":null,"newSeller":false});
    assert_eq!(seller_record(&c, &seller, AT), expected);
    let page = read::public_listings(&c, None, &resolvers(OWNER), &Default::default(), AT).unwrap();
    assert_eq!(page["items"][0]["sellerTag"], "");
    assert_eq!(page["items"][0]["sellerRecord"], expected);
    for private in [&seller.user_id, &buyer.user_id, &other.user_id, &cancelled] {
        assert!(!page.to_string().contains(&json!(private).to_string()));
    }
    // The two boundary sales were paid before the window.
    sales(&c, &seller, &buyer, &item, AT, &[120, 120, 120]);
    assert_eq!(seller_record(&c, &seller, AT)["onTimePercent"], Value::Null);
    sales(&c, &seller, &buyer, &item, AT, &[3600]);
    assert_eq!(seller_record(&c, &seller, AT)["onTimePercent"], 80.0);
}

#[test]
fn release_time_uses_the_middle_pair_of_the_latest_thirty() {
    let (c, seller, buyer) = fixture(100);
    let item = listing(&c, &seller, &issue(&c, &seller, 100));
    sales(&c, &seller, &buyer, &item, &after(AT, -1).unwrap(), &[5]);
    sales(&c, &seller, &buyer, &item, AT, &[30; 15]);
    sales(&c, &seller, &buyer, &item, AT, &[60; 15]);
    let record = seller_record(&c, &seller, AT);
    assert_eq!(record["sold"], 31);
    assert_eq!(record["releaseMinutes"], 0.75);
    // Late payments delivered in one step are sales without a waiting time.
    sales(&c, &seller, &buyer, &item, AT, &[0; 10]);
    let record = seller_record(&c, &seller, AT);
    assert_eq!(record["sold"], 41);
    assert_eq!(record["releaseMinutes"], 0.75);
}

#[test]
fn public_listings_show_terms_but_never_payment_details() {
    let (c, seller, buyer) = fixture(10_100);
    let small = issue(&c, &seller, 100);
    let large = issue(&c, &seller, 10_000);
    listing(&c, &seller, &small);
    listing(&c, &seller, &large);
    let query = |value: Value| -> read::PublicQuery { serde_json::from_value(value).unwrap() };

    let anonymous =
        read::public_listings(&c, None, &resolvers(OWNER), &query(json!({})), AT).unwrap();
    assert_eq!(anonymous["trading"], json!(true));
    assert_eq!(anonymous["items"].as_array().unwrap().len(), 2);
    let text = anonymous.to_string();
    assert!(!text.contains("Reference account A") && !text.contains(&seller.user_id));
    assert_eq!(anonymous["items"][0]["sellerTag"], json!(""));
    assert!(
        anonymous["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| l["sellerRecord"]["newSeller"] == true)
    );

    let one_face = read::public_listings(
        &c,
        Some(&buyer.user_id),
        &resolvers(OWNER),
        &query(json!({"face":100})),
        AT,
    )
    .unwrap();
    assert_eq!(one_face["items"].as_array().unwrap().len(), 1);
    assert_eq!(one_face["items"][0]["faceMinor"], json!(100));
    assert_ne!(one_face["items"][0]["sellerTag"], json!(""));
    assert_eq!(one_face["items"][0]["mine"], json!(false));
    // Sellers see their own listings exactly as buyers do, marked as theirs.
    let own = read::public_listings(
        &c,
        Some(&seller.user_id),
        &resolvers(OWNER),
        &query(json!({})),
        AT,
    )
    .unwrap();
    let own = own["items"].as_array().unwrap();
    assert_eq!(own.len(), 2);
    assert!(own.iter().all(|item| item["mine"] == json!(true)));
    assert!(
        read::public_listings(&c, None, &resolvers(OWNER), &query(json!({"face":200})), AT)
            .is_err()
    );

    // One listing by ID ignores the face filter; one off the market is empty.
    let small_id = one_face["items"][0]["id"].as_str().unwrap().to_owned();
    let one = read::public_listings(
        &c,
        None,
        &resolvers(OWNER),
        &query(json!({"id":small_id,"face":10_000})),
        AT,
    )
    .unwrap();
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    assert_eq!(one["items"][0]["id"], json!(small_id));
    assert_eq!(one["items"][0]["purchasable"], json!(true));
    let none = read::public_listings(
        &c,
        None,
        &resolvers(OWNER),
        &query(json!({"id":"missing"})),
        AT,
    )
    .unwrap();
    assert!(none["items"].as_array().unwrap().is_empty());
    assert!(
        read::public_listings(
            &c,
            None,
            &resolvers(OWNER),
            &query(json!({"id":"x".repeat(101)})),
            AT
        )
        .is_err()
    );
    // A card that would not fit the seller's outflow cap stays listed but is
    // not purchasable; the cap itself is never shown.
    c.execute(
        "UPDATE market_wallet_policy SET transfer_max_minor=5000",
        [],
    )
    .unwrap();
    let capped = read::public_listings(&c, None, &resolvers(OWNER), &query(json!({})), AT).unwrap();
    let purchasable = |face: i64| {
        capped["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["faceMinor"] == json!(face))
            .unwrap()["purchasable"]
            .clone()
    };
    assert_eq!(
        (purchasable(100), purchasable(10_000)),
        (json!(true), json!(false))
    );
    assert!(!capped.to_string().contains("Remaining"));

    // Pausing wallet transfers is the voucher market's emergency stop.
    c.execute("UPDATE market_wallet_policy SET transfers_paused=1", [])
        .unwrap();
    let closed = read::public_listings(&c, None, &resolvers(OWNER), &query(json!({})), AT).unwrap();
    assert_eq!(closed["trading"], json!(false));
    assert!(closed["items"].as_array().unwrap().is_empty());
}

#[test]
fn price_tiers_group_cards_and_unlisting_leaves_reserved_cards() {
    let (c, seller, buyer) = fixture(1_500);
    let first = issue(&c, &seller, 100);
    let id = listing(&c, &seller, &first);
    let more: Vec<String> = (0..3).map(|_| issue(&c, &seller, 100)).collect();
    let other = issue(&c, &seller, 1000);
    let list = |ids: &[String], bps: i64| {
        transaction(&c, |tx| {
            listings::list_cards(tx, vault(), &seller, ids, bps, AT)
        })
    };
    // Cards of one face at one price share a listing; faces never mix.
    assert_eq!(list(&more, 5_000).unwrap()["id"], json!(id));
    assert_ne!(listing(&c, &seller, &other), id);
    assert!(list(&more, 5_000).is_err(), "listed cards are not unused");
    let mine = |c: &Connection| -> Value {
        view(c, &seller, "myListings", "", AT).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == json!(id))
            .cloned()
            .unwrap()
    };
    assert_eq!(mine(&c)["stock"], json!(4));
    assert_eq!(mine(&c)["version"], json!(1));
    assert!(mine(&c)["hiddenReason"].is_null());

    // A buyer holding version 1 still orders after more cards joined.
    buy(&c, &buyer, &id);
    let locked: String = c
        .query_row(
            "SELECT id FROM market_voucher_cards WHERE listing_id=?1 AND state='locked'",
            params![id],
            |r| r.get(0),
        )
        .unwrap();
    let listed: Vec<String> = c
        .prepare("SELECT id FROM market_voucher_cards WHERE listing_id=?1 AND state='listed' ORDER BY id")
        .unwrap()
        .query_map(params![id], |r| r.get(0))
        .unwrap()
        .collect::<crate::db::Result<_>>()
        .unwrap();
    let unlist = |who: &AuthSession, ids: &[String]| {
        transaction(&c, |tx| listings::unlist_cards(tx, who, ids, AT))
    };
    assert!(unlist(&buyer, &listed).is_err(), "only the seller unlists");
    assert!(
        unlist(&seller, std::slice::from_ref(&locked)).is_err(),
        "reserved cards stay with the order"
    );
    unlist(&seller, &listed).unwrap();
    assert_eq!(mine(&c)["stock"], json!(0));
    assert_eq!(mine(&c)["hiddenReason"], json!("empty"));
    let count = |state: &str| -> i64 {
        c.query_row(
            "SELECT COUNT(*) FROM market_voucher_cards WHERE holder=?1 AND state=?2 AND face_minor=100",
            params![seller.user_id, state],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!((count("held"), count("locked")), (3, 1));

    // The tier kept its terms, so listing again rejoins it.
    assert_eq!(list(&listed, 5_000).unwrap()["id"], json!(id));
    // Another price is another tier; moving there leaves the rest behind.
    let moved = transaction(&c, |tx| {
        listings::reprice_cards(tx, &seller, &listed[..2], 6_000, AT)
    })
    .unwrap();
    assert_ne!(moved["id"], json!(id));
    assert_eq!(mine(&c)["stock"], json!(1));
    // Moving cards to the tier they are in changes nothing.
    assert_eq!(
        transaction(&c, |tx| listings::reprice_cards(
            tx,
            &seller,
            &listed[..2],
            6_000,
            AT
        ))
        .unwrap()["id"],
        moved["id"]
    );
    c.execute("UPDATE market_wallet_policy SET transfers_paused=1", [])
        .unwrap();
    assert_eq!(mine(&c)["hiddenReason"], json!("closed"));
}

#[test]
fn one_payment_setup_feeds_every_listing_and_a_currency_switch_reprices() {
    let (c, seller, buyer) = fixture(1_200);
    let small = issue(&c, &seller, 100);
    assert!(
        listings::list_cards(
            &c,
            vault(),
            &seller,
            std::slice::from_ref(&small),
            10_000,
            AT
        )
        .is_err(),
        "listing needs a payment setup"
    );
    assert!(save_payment(&c, &seller, 1, &payment("USD")).is_err());
    save_payment(&c, &seller, 0, &payment("USD")).unwrap();
    assert!(
        save_payment(&c, &seller, 0, &payment("USD")).is_err(),
        "a stale version is refused"
    );
    let small_listing = listing(&c, &seller, &small);
    let large = issue(&c, &seller, 1000);
    let large_listing = listing(&c, &seller, &large);
    let again = issue(&c, &seller, 100);
    assert_eq!(
        listing(&c, &seller, &again),
        small_listing,
        "one listing per face value and price"
    );
    listings::unlist_cards(&c, &seller, std::slice::from_ref(&again), AT).unwrap();
    let order = buy(&c, &buyer, &small_listing);

    // Same currency: the new account reaches every listing as a new version.
    let mut updated = payment("USD");
    updated.instructions = "Reference account B".into();
    save_payment(&c, &seller, 1, &updated).unwrap();
    let terms = view(&c, &seller, "listing", &large_listing, AT).unwrap();
    assert_eq!(terms["instructions"], json!("Reference account B"));
    assert_eq!(terms["version"], json!(2));
    let profile = view(&c, &seller, "paymentProfile", "", AT).unwrap();
    assert_eq!(profile["payment"]["version"], json!(2));
    // The open order keeps the account it was placed under.
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &order,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    let detail = view(&c, &buyer, "order", &order, AT).unwrap();
    assert_eq!(detail["instructions"], json!("Reference account A"));

    // Prices follow the face value, so a switch to CNY keeps both listings on
    // sale at the live rate: $10.00 x 7.2 x 0.5 = 36.00 yuan.
    let now = parse_time(AT).unwrap().timestamp();
    c.execute(
        "INSERT INTO market_fx_rate_cache(id,rate_micros,source_timestamp,fetched_at) VALUES(1,7200000,?1,?1)",
        params![now - 3600],
    )
    .unwrap();
    let saved = save_payment(&c, &seller, 2, &payment("CNY")).unwrap();
    assert_eq!(saved["delisted"], json!(0));
    let market = view(&c, &buyer, "listings", "", AT).unwrap();
    let small_item = market["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(small_listing))
        .cloned();
    assert!(small_item.is_none(), "its only card is in the open order");
    let large_item = market["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(large_listing))
        .cloned()
        .unwrap();
    assert_eq!(
        (
            large_item["currency"].clone(),
            large_item["priceMinor"].clone()
        ),
        (json!("CNY"), json!(3_600))
    );
    let terms = view(&c, &seller, "listing", &large_listing, AT).unwrap();
    assert_eq!(terms["version"], json!(3));
    // A price the buyer did not see is refused, the live one goes through.
    let version = 3;
    assert!(matches!(
        transaction(&c, |tx| orders::buy(
            tx,
            &buyer,
            &resolvers(OWNER),
            &large_listing,
            version,
            1,
            3_500,
            false,
            "192.0.2.7",
            AT
        )),
        Err(AppError::Conflict(message)) if message.contains("price moved")
    ));
    // A stale rate takes CNY listings off the market and refuses orders.
    c.execute(
        "UPDATE market_fx_rate_cache SET source_timestamp=?1",
        params![now - 3 * 24 * 3600],
    )
    .unwrap();
    let market = view(&c, &buyer, "listings", "", AT).unwrap();
    assert!(market["items"].as_array().unwrap().is_empty());
    let mine = view(&c, &seller, "myListings", "", AT).unwrap();
    let large_mine = mine["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(large_listing))
        .cloned()
        .unwrap();
    assert_eq!(large_mine["hiddenReason"], json!("rate"));
    assert!(large_mine["priceMinor"].is_null());
    assert!(matches!(
        transaction(&c, |tx| orders::buy(
            tx,
            &buyer,
            &resolvers(OWNER),
            &large_listing,
            version,
            1,
            3_600,
            false,
            "192.0.2.7",
            AT
        )),
        Err(AppError::Conflict(message)) if message.contains("exchange rate")
    ));
    // Outside the Owner's range is refused; inside it is accepted.
    let large_card = std::slice::from_ref(&large);
    assert!(listings::reprice_cards(&c, &seller, large_card, 16_000, AT).is_err());
    assert!(listings::reprice_cards(&c, &seller, large_card, 12_345, AT).is_err());
    let tier = listings::reprice_cards(&c, &seller, large_card, 12_000, AT).unwrap();
    let tier = tier["id"].as_str().unwrap();
    assert_eq!(
        view(&c, &seller, "listing", tier, AT).unwrap()["multiplierBps"],
        json!(12_000)
    );
    // The emptied tier closed.
    let active: bool = c
        .query_row(
            "SELECT active FROM market_voucher_listings WHERE id=?1",
            params![large_listing],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!active);
}

#[test]
fn seller_setup_remembers_issued_cards_even_after_redemption() {
    let (c, seller, buyer) = fixture(100);
    let has_cards = |user| view(&c, user, "paymentProfile", "", AT).unwrap()["hasCards"].clone();
    assert_eq!(has_cards(&seller), json!(false));
    let card = issue(&c, &seller, 100);
    assert_eq!(has_cards(&seller), json!(true));
    redeem_own(&c, &seller, &card, AT).unwrap();
    assert_eq!(has_cards(&seller), json!(true));
    assert_eq!(has_cards(&buyer), json!(false));
}

#[test]
fn selected_cards_redeem_together_and_show_one_by_one() {
    let (c, seller, _) = fixture(1_300);
    let cards: Vec<String> = (0..3).map(|_| issue(&c, &seller, 100)).collect();
    let ten = issue(&c, &seller, 1000);
    c.execute(
        "UPDATE market_voucher_cards SET frozen=1 WHERE id=?1",
        params![cards[0]],
    )
    .unwrap();
    let redeem = |ids: &[String]| transaction(&c, |tx| cards::redeem_cards(tx, &seller, ids, AT));
    assert!(redeem(&cards).is_err(), "frozen cards are refused");
    assert!(redeem(&[cards[1].clone(), cards[1].clone()]).is_err());
    assert!(reveal(&c, &seller, std::slice::from_ref(&cards[0]), AT).is_err());
    let before = balance(&c, &seller);
    let redeemed = redeem(&cards[1..]).unwrap();
    assert_eq!(redeemed["creditedMinor"], json!(200));
    assert_eq!(
        balance(&c, &seller) - before,
        units_from_minor(200).unwrap()
    );
    let held = own_cards(&c, &seller, "", 0);
    assert_eq!(held["items"].as_array().unwrap().len(), 2);
    assert_eq!(held["summary"][0]["faceMinor"], json!(100));
    assert_eq!(held["summary"][0]["held"], json!(0));
    assert_eq!(held["summary"][0]["frozen"], json!(1));
    assert_eq!(held["summary"][1]["held"], json!(1));
    // Frozen cards have their own filter and leave "held".
    assert!(
        own_cards(&c, &seller, "held", 100)["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let frozen = own_cards(&c, &seller, "frozen", 0);
    assert_eq!(frozen["items"].as_array().unwrap().len(), 1);
    assert_eq!(frozen["items"][0]["id"], json!(cards[0]));
    let tens = own_cards(&c, &seller, "held", 1000);
    assert_eq!(tens["items"][0]["id"], json!(ten));
    assert_eq!(tens["items"][0]["hasCode"], json!(true));
    assert!(tens["items"][0]["issuedAt"].is_string());
    assert!(!tens.to_string().contains("code_cipher"));
    assert_eq!(
        own_cards(&c, &seller, "redeemed", 0)["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);

    // A replayed batch still reports what it credited.
    let replay = || {
        transaction(&c, |tx| {
            http::apply_once(
                tx,
                &seller,
                "redeem-batch",
                "user",
                &Action::RedeemCards {
                    card_ids: vec![ten.clone()],
                },
                AT,
                |tx, time| cards::redeem_cards(tx, &seller, std::slice::from_ref(&ten), time),
            )
        })
    };
    assert_eq!(replay().unwrap()["creditedMinor"], json!(1000));
    let again = replay().unwrap();
    assert_eq!(
        (again["creditedMinor"].clone(), again["replayed"].clone()),
        (json!(1000), json!(true))
    );
}

#[test]
fn text_fields_keep_one_line_break_style_and_tabs() {
    assert_eq!(bounded(" a\r\nb\rc\td ", 20).unwrap(), "a\nb\nc\td");
    assert!(bounded("a\u{7}b", 20).is_err());
    assert!(bounded("\r\n", 20).is_err());
    // The limit applies to the stored, normalised text.
    assert_eq!(bounded("ab\r\ncd", 5).unwrap(), "ab\ncd");
}

#[test]
fn saving_the_same_payment_setup_changes_nothing() {
    let (c, seller, _) = fixture(100);
    let card = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &card);
    let before = view(&c, &seller, "listing", &item, AT).unwrap()["version"].clone();
    let saved = save_payment(&c, &seller, 1, &payment("USD")).unwrap();
    assert_eq!(saved["delisted"], json!(0));
    assert_eq!(payment_version(&c, &seller), 1);
    assert_eq!(
        view(&c, &seller, "listing", &item, AT).unwrap()["version"],
        before
    );
    assert!(
        save_payment(&c, &seller, 0, &payment("USD")).is_err(),
        "still versioned"
    );
    let mut bad = payment("USD");
    bad.currency = "EUR".into();
    assert!(bad.validated().is_err());
}

#[test]
fn a_dispute_does_not_hide_the_seller_but_an_unanswered_payment_does() {
    let (c, seller, buyer) = fixture(200);
    let first = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &first);
    let second = issue(&c, &seller, 100);
    assert_eq!(listing(&c, &seller, &second), item);
    let oid = buy(&c, &buyer, &item);
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    let later = "2026-11-30T01:30:00Z";
    let visible = |who: &AuthSession| {
        view(&c, who, "myListings", "", later).unwrap()["items"][0]["hiddenReason"].clone()
    };
    assert_eq!(visible(&seller), json!("overdue"));
    orders::act(
        &c,
        &seller,
        &resolvers(OWNER),
        &oid,
        2,
        orders::Operation::Dispute,
        Some("Bank found no matching receipt"),
        AT,
    )
    .unwrap();
    assert_eq!(visible(&seller), Value::Null);
}

#[test]
fn an_order_escalated_by_silence_still_hides_the_seller() {
    let (c, seller, buyer) = fixture(200);
    let card = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &card);
    let oid = buy(&c, &buyer, &item);
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    sales(&c, &seller, &buyer, &item, AT, &[180; 4]);
    assert_eq!(seller_record(&c, &seller, AT)["onTimePercent"], Value::Null);
    assert_eq!(
        view(&c, &buyer, "order", &oid, AT).unwrap()["releaseMinutes"],
        3.0
    );
    assert_eq!(
        view(&c, &seller, "order", &oid, AT).unwrap()["releaseMinutes"],
        Value::Null
    );
    let overdue = after(AT, 60).unwrap();
    assert_eq!(
        view(&c, &buyer, "order", &oid, &overdue).unwrap()["releaseMinutes"],
        Value::Null
    );
    assert_eq!(seller_record(&c, &seller, &overdue)["onTimePercent"], 80.0);
    let later = "2026-12-01T01:00:00Z";
    orders::expire_orders(&c, later).unwrap();
    assert_eq!(seller_record(&c, &seller, later)["onTimePercent"], 80.0);
    assert_eq!(
        view(&c, &seller, "myListings", "", later).unwrap()["items"][0]["hiddenReason"],
        json!("overdue")
    );
}

#[test]
fn a_handler_delivers_even_when_the_buyer_can_no_longer_trade() {
    let (c, seller, buyer) = fixture(100);
    let card = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &card);
    let oid = buy(&c, &buyer, &item);
    orders::act(
        &c,
        &buyer,
        &resolvers(OWNER),
        &oid,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    orders::act(
        &c,
        &seller,
        &resolvers(OWNER),
        &oid,
        2,
        orders::Operation::Dispute,
        Some("Bank found no matching receipt"),
        AT,
    )
    .unwrap();
    c.execute(
        "UPDATE users SET email_verified_at=NULL WHERE id=?1",
        params![buyer.user_id],
    )
    .unwrap();
    let handler = actor(&c, "operator");
    orders::resolve(
        &c,
        &handler,
        &oid,
        3,
        orders::Decision::Deliver,
        "Payment verified against bank record",
        AT,
    )
    .unwrap();
    assert_eq!(
        view(&c, &seller, "order", &oid, AT).unwrap()["state"],
        "delivered"
    );
    assert_eq!(state(&c, &card), "held");
    // An immediate award to the buyer is still a missed seller delivery.
    sales(&c, &seller, &buyer, &item, AT, &[60; 4]);
    let record = seller_record(&c, &seller, AT);
    assert_eq!(record["sold"], 5);
    assert_eq!(record["onTimePercent"], 80.0);
}

/// Shows the codes of unused cards and marks them handed to a third party.
fn hand_off(c: &Connection, a: &AuthSession, ids: &[String]) -> Vec<String> {
    let shown = transaction(c, |tx| cards::reveal(tx, vault(), a, ids, true, AT)).unwrap();
    shown["codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["code"].as_str().unwrap().to_owned())
        .collect()
}
fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_handed_off_card_cannot_be_listed_or_taken_back_by_its_holder() {
    let (c, seller, buyer) = fixture(200);
    let card = issue(&c, &seller, 100);
    let other = issue(&c, &seller, 100);
    let code = hand_off(&c, &seller, std::slice::from_ref(&card)).remove(0);
    // "held" (and the wallet's redeem picker) leave it out; it has its own view.
    assert_eq!(ids(&own_cards(&c, &seller, "held", 0)), vec![other.clone()]);
    let handed = own_cards(&c, &seller, "handedOff", 0);
    assert_eq!(ids(&handed), vec![card.clone()]);
    assert!(handed["items"][0]["handedOffAt"].is_string());
    assert_eq!(handed["items"][0]["hasCode"], json!(true));
    let all = own_cards(&c, &seller, "", 0);
    assert!(ids(&all).contains(&card));
    assert_eq!(all["summary"][0]["held"], json!(1));
    assert_eq!(all["summary"][0]["handedOff"], json!(1));
    // Listing would replace the code the third party holds: refused by name.
    save_payment(&c, &seller, 0, &payment("USD")).unwrap();
    let refused = transaction(&c, |tx| {
        listings::list_cards(
            tx,
            vault(),
            &seller,
            &[other.clone(), card.clone()],
            5_000,
            AT,
        )
    })
    .unwrap_err();
    assert_eq!(refused.code(), Some("VOUCHER_HANDED_OFF"));
    assert_eq!(state(&c, &card), "held");
    assert_eq!(state(&c, &other), "held");
    assert!(matches!(
        transaction(&c, |tx| cards::assign_code(tx, vault(), &card))
            .unwrap_err()
            .code(),
        Some("VOUCHER_HANDED_OFF")
    ));
    // Showing the code again is fine and shows the same code.
    assert_eq!(
        reveal(&c, &seller, std::slice::from_ref(&card), AT).unwrap(),
        vec![code.clone()]
    );
    // The holder cannot take the value back, by card or by code.
    assert_eq!(
        redeem_own(&c, &seller, &card, AT).unwrap_err().code(),
        Some("VOUCHER_HANDED_OFF")
    );
    assert_eq!(
        redeem_code(&c, &seller, &code, AT).unwrap_err().code(),
        Some("VOUCHER_HANDED_OFF")
    );
    // The third party redeems it, and the holder is told it was handed off.
    assert_eq!(
        redeem_code(&c, &buyer, &code, AT).unwrap()["id"],
        json!(card)
    );
    assert_eq!(balance(&c, &buyer), units_from_minor(100).unwrap());
    let payload: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind='voucher_card_redeemed' AND object_id=?2",
            params![seller.user_id, card],
            |r| r.get(0),
        )
        .unwrap();
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["handedOff"], json!(true));
    assert!(ids(&own_cards(&c, &seller, "handedOff", 0)).is_empty());
    assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);
}

#[test]
fn a_reclaimed_card_lists_again_with_a_new_code() {
    let (c, seller, buyer) = fixture(100);
    let card = issue(&c, &seller, 100);
    let code = hand_off(&c, &seller, std::slice::from_ref(&card)).remove(0);
    let reclaim = |a: &AuthSession| {
        transaction(&c, |tx| {
            cards::reclaim(tx, a, std::slice::from_ref(&card), AT)
        })
    };
    // Only the holder may take it back; doing it twice is harmless.
    assert!(reclaim(&buyer).is_err());
    assert_eq!(reclaim(&seller).unwrap()["reclaimed"], json!(1));
    assert_eq!(reclaim(&seller).unwrap()["reclaimed"], json!(0));
    assert_eq!(ids(&own_cards(&c, &seller, "held", 0)), vec![card.clone()]);
    // A reclaim of $500 or more asks for the password, as a reveal does.
    let action = Action::ReclaimCards {
        card_ids: vec![card.clone()],
    };
    assert!(matches!(action.risk(&c, &seller, AT).unwrap(), Risk::None));
    // Listing now replaces the code: the third party's copy stops working.
    listing(&c, &seller, &card);
    assert_eq!(state(&c, &card), "listed");
    assert!(matches!(
        redeem_code(&c, &buyer, &code, AT),
        Err(AppError::NotFound(_))
    ));
    assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);
}

#[test]
fn the_database_keeps_handed_off_cards_unused() {
    let (c, seller, _) = fixture(200);
    let listed = issue(&c, &seller, 100);
    listing(&c, &seller, &listed);
    assert!(
        c.execute(
            "UPDATE market_voucher_cards SET handed_off_at=?2 WHERE id=?1",
            params![listed, AT],
        )
        .is_err()
    );
    let held = issue(&c, &seller, 100);
    hand_off(&c, &seller, std::slice::from_ref(&held));
    let listing_id: String = c
        .query_row(
            "SELECT listing_id FROM market_voucher_cards WHERE id=?1",
            params![listed],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        c.execute(
            "UPDATE market_voucher_cards SET state='listed',listing_id=?2 WHERE id=?1",
            params![held, listing_id],
        )
        .is_err()
    );
    assert_eq!(state(&c, &held), "held");
}

#[test]
fn the_buyer_allowance_matches_what_an_order_may_take() {
    let (c, seller, buyer) = fixture(10_000);
    let check = |minor: i64| {
        trust::check_buyer_tx(
            &c,
            &resolvers(OWNER),
            &buyer.user_id,
            &seller.user_id,
            minor,
            AT,
        )
    };
    let allowance = trust::buyer_allowance_tx(&c, &buyer.user_id, AT).unwrap();
    // A new account: $100 per order, one order at a time.
    assert_eq!(allowance.per_order_minor, 10_000);
    assert_eq!(allowance.available_minor(), 10_000);
    assert!(check(10_000).is_ok());
    assert_eq!(
        check(10_100).unwrap_err().code(),
        Some("VOUCHER_ORDER_LIMIT")
    );
    let policy = view(&c, &buyer, "policy", "", AT).unwrap();
    assert_eq!(
        policy["buyer"],
        json!({"availableMinor": 10_000, "perOrderMinor": 10_000, "restriction": null})
    );
    // The checkout reads the same limit for one listing.
    let card = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &card);
    let spare = issue(&c, &seller, 100);
    assert_eq!(listing(&c, &seller, &spare), item);
    let limit = view(&c, &buyer, "buyLimit", &item, AT).unwrap();
    assert_eq!(
        (&limit["maxMinor"], &limit["reason"], &limit["openOrders"]),
        (&json!(10_000), &json!("perOrder"), &json!([]))
    );
    // With one order open, nothing more fits until it closes, and the
    // checkout can lead back to that order.
    let oid = buy(&c, &buyer, &item);
    let limit = view(&c, &buyer, "buyLimit", &item, AT).unwrap();
    assert_eq!(
        (&limit["maxMinor"], &limit["reason"]),
        (&json!(0), &json!("openOrders"))
    );
    assert_eq!(
        limit["openOrders"],
        json!([{"id": oid, "listingId": item, "state": "awaiting_payment"}])
    );
    assert!(view(&c, &buyer, "buyLimit", "missing", AT).is_err());
    let allowance = trust::buyer_allowance_tx(&c, &buyer.user_id, AT).unwrap();
    assert_eq!((allowance.open_count, allowance.open_minor), (1, 100));
    assert_eq!(allowance.available_minor(), 0);
    assert_eq!(check(100).unwrap_err().code(), Some("VOUCHER_ORDER_LIMIT"));
    assert_eq!(
        view(&c, &buyer, "policy", "", AT).unwrap()["buyer"]["availableMinor"],
        json!(0)
    );
    // Two slots: what is left of the total, never more than one order's cap.
    let two = trust::Allowance {
        per_order_minor: 50_000,
        slots: 2,
        open_count: 1,
        open_minor: 30_000,
        exempt_order: None,
        restriction: None,
    };
    assert_eq!(two.available_minor(), 50_000);
    let two = trust::Allowance {
        open_minor: 80_000,
        ..two
    };
    assert_eq!(two.available_minor(), 20_000);
    let restricted = trust::Allowance {
        restriction: Some(trust::Restriction::FalsePayment { order_id: None }),
        open_count: 0,
        open_minor: 0,
        ..two
    };
    assert_eq!(restricted.available_minor(), 0);
    assert_eq!(
        restricted.view()["restriction"]["reason"],
        json!("falsePayment")
    );
}

#[test]
fn reviews_still_block_buying_listing_and_redeeming_vouchers() {
    use crate::market_reconcile::{case_tx, is_finance_hold};
    for code in ["wallet_projection_mismatch", "journal_unsealed"] {
        let (c, seller, buyer) = fixture(10_000);
        let listed = listing(&c, &seller, &issue(&c, &seller, 100));
        let card = issue(&c, &seller, 100);
        let before = balance(&c, &seller);
        case_tx(&c, code, "test", &buyer.user_id, AT).unwrap();
        let order = transaction(&c, |tx| {
            orders::buy(
                tx,
                &buyer,
                &resolvers(OWNER),
                &listed,
                1,
                1,
                unit(tx, &listed),
                false,
                "192.0.2.7",
                AT,
            )
        });
        assert!(is_finance_hold(&order.unwrap_err()));
        case_tx(&c, code, "test", &seller.user_id, AT).unwrap();
        let list =
            listings::list_cards(&c, vault(), &seller, std::slice::from_ref(&card), 5_000, AT);
        assert!(is_finance_hold(&list.unwrap_err()));
        assert!(is_finance_hold(
            &redeem_own(&c, &seller, &card, AT).unwrap_err()
        ));
        assert_eq!(state(&c, &card), "held");
        assert_eq!(balance(&c, &seller), before);
    }
}

#[test]
fn checkout_distinguishes_own_hold_without_exposing_a_seller_hold() {
    let (c, seller, buyer) = fixture(10_000);
    let item = listing(&c, &seller, &issue(&c, &seller, 100));
    for (id, reason) in [
        (&seller.user_id, "unavailable"),
        (&buyer.user_id, "accountHold"),
    ] {
        crate::market_reconcile::case_tx(&c, "wallet_projection_mismatch", "wallet", id, AT)
            .unwrap();
        let checkout = view(&c, &buyer, "buyLimit", &item, AT).unwrap();
        assert_eq!(checkout["maxMinor"], 0);
        assert_eq!(checkout["reason"], reason);
        c.execute(
            "UPDATE market_finance_reconciliation_cases SET status='resolved'",
            [],
        )
        .unwrap();
    }
}

#[test]
fn checkout_and_buy_share_the_wallet_limits_of_both_parties() {
    let (c, seller, buyer) = fixture(10_000);
    let mut item = String::new();
    for _ in 0..3 {
        let card = issue(&c, &seller, 100);
        item = listing(&c, &seller, &card);
    }
    let checkout = || view(&c, &buyer, "buyLimit", &item, AT).unwrap();
    let reserve = |quantity| {
        transaction(&c, |tx| {
            orders::buy(
                tx,
                &buyer,
                &resolvers(OWNER),
                &item,
                1,
                quantity,
                unit(&c, &item),
                false,
                "192.0.2.7",
                AT,
            )
        })
    };
    c.execute(
        "UPDATE market_wallet_policy SET transfer_max_minor=200,transfer_daily_max_minor=200",
        [],
    )
    .unwrap();
    let limit = checkout();
    assert_eq!(
        (&limit["stock"], &limit["maxMinor"], &limit["reason"]),
        (&json!(3), &json!(200), &json!("sellerOutflow"))
    );
    assert_eq!(
        reserve(3).unwrap_err().to_string(),
        "Shared wallet outflow limit exceeded"
    );
    c.execute(
        "UPDATE market_financial_risk_policy SET incoming_user_day_minor=100",
        [],
    )
    .unwrap();
    let limit = checkout();
    assert_eq!(
        (&limit["maxMinor"], &limit["reason"]),
        (&json!(100), &json!("buyerIncoming"))
    );
    assert_eq!(
        reserve(2).unwrap_err().code(),
        Some("WALLET_INCOMING_LIMIT")
    );
    assert!(reserve(1).is_ok());
}

#[test]
fn each_open_order_says_who_it_waits_on() {
    let (c, seller, first) = fixture(300);
    let handler = actor(&c, "handler");
    trust::set_dispute_handler_tx(&c, "owner", &handler.email, 0, true, AT).unwrap();
    let second = actor(&c, "second-buyer");
    let third = actor(&c, "third-buyer");
    let cards: Vec<String> = (0..3).map(|_| issue(&c, &seller, 100)).collect();
    let item = listing(&c, &seller, &cards[0]);
    for card in &cards[1..] {
        listing(&c, &seller, card);
    }
    let stage =
        |oid: &str, time: &str| view(&c, &seller, "order", oid, time).unwrap()["stage"].clone();
    // The buyer's payment, then the seller's check.
    let checked = buy(&c, &first, &item);
    assert_eq!(stage(&checked, AT), json!("awaiting_payment"));
    orders::act(
        &c,
        &first,
        &resolvers(OWNER),
        &checked,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    assert_eq!(stage(&checked, AT), json!("seller_check"));
    // A dispute a party opens waits on an independent handler.
    let disputed = buy(&c, &second, &item);
    orders::act(
        &c,
        &second,
        &resolvers(OWNER),
        &disputed,
        1,
        orders::Operation::Paid,
        None,
        AT,
    )
    .unwrap();
    orders::act(
        &c,
        &seller,
        &resolvers(OWNER),
        &disputed,
        2,
        orders::Operation::Dispute,
        Some("Bank found no matching receipt"),
        AT,
    )
    .unwrap();
    assert_eq!(stage(&disputed, AT), json!("handler"));
    // A late payment reported on a cancelled order waits on a handler's review.
    let late = buy(&c, &third, &item);
    orders::act(
        &c,
        &third,
        &resolvers(OWNER),
        &late,
        1,
        orders::Operation::Cancel,
        None,
        AT,
    )
    .unwrap();
    assert_eq!(stage(&late, AT), Value::Null);
    orders::act(
        &c,
        &third,
        &resolvers(OWNER),
        &late,
        2,
        orders::Operation::Late,
        Some("Paid just after the deadline"),
        AT,
    )
    .unwrap();
    assert_eq!(stage(&late, AT), json!("late_review"));
    // An unanswered check is overdue an hour after payment, as `overdue_sql`
    // counts it, before housekeeping escalates anything.
    let later = "2026-12-01T01:00:00Z";
    assert_eq!(stage(&checked, later), json!("seller_overdue"));
    let overdue = |oid: &str, time: &str| {
        view(&c, &seller, "order", oid, time).unwrap()["sellerOverdue"].clone()
    };
    assert_eq!(overdue(&checked, later), json!(true));
    // A day of seller silence escalates to a handler; the order still counts
    // as the seller's lapse, as `overdue_sql` counts it.
    orders::expire_orders(&c, later).unwrap();
    assert_eq!(stage(&checked, later), json!("handler"));
    order_notices(&c, &late, "cancelled", &["seller"]);
    order_notices(&c, &late, "late", &["seller", "handler"]);
    order_notices(&c, &disputed, "disputed", &["buyer", "handler"]);
    order_notices(&c, &checked, "escalated", &["buyer", "seller", "handler"]);
    assert_eq!(overdue(&checked, later), json!(true));
    // A dispute a party opened waits on the handler, not on a late seller.
    assert_eq!(stage(&disputed, later), json!("handler"));
    assert_eq!(overdue(&disputed, later), json!(false));
    // The list view carries the same stage.
    let listed = view(&c, &seller, "orders", "", later).unwrap();
    let staged: Vec<_> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["id"].as_str().unwrap().to_owned(), o["stage"].clone()))
        .collect();
    assert!(staged.contains(&(checked.clone(), json!("handler"))));
    assert!(staged.contains(&(late.clone(), json!("late_review"))));
}

/// Runs migration 0156's backfill, as the upgrade did for cards whose code
/// was shown before hand-offs were recorded.
fn backfill_handoff_reviews(c: &Connection) {
    let sql = include_str!("../../schema/0156_voucher_handoff.sql");
    let start = sql
        .find("UPDATE market_voucher_cards SET handoff_review_at")
        .unwrap();
    let end = start + sql[start..].find(';').unwrap();
    c.execute(&sql[start..end], []).unwrap();
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[test]
fn codes_shown_before_the_upgrade_wait_for_the_holder_to_say_where_they_went() {
    let (c, seller, buyer) = fixture(500);
    let shown: Vec<String> = (0..4).map(|_| issue(&c, &seller, 100)).collect();
    let unseen = issue(&c, &seller, 100);
    let codes = reveal(&c, &seller, &shown, AT).unwrap();
    backfill_handoff_reviews(&c);
    // Only the cards whose code was shown wait, in their own view.
    let review = own_cards(&c, &seller, "handoffReview", 0);
    assert_eq!(sorted(ids(&review)), sorted(shown.clone()));
    assert!(review["items"][0]["handoffReviewAt"].is_string());
    assert_eq!(
        ids(&own_cards(&c, &seller, "held", 0)),
        vec![unseen.clone()]
    );
    let all = own_cards(&c, &seller, "", 0);
    assert_eq!(all["summary"][0]["held"], json!(1));
    assert_eq!(all["summary"][0]["handoffReview"], json!(4));
    // Listing (a new code) or the holder's own redemption could void a code
    // someone else holds: both wait for the holder's answer.
    save_payment(&c, &seller, 0, &payment("USD")).unwrap();
    let refused = transaction(&c, |tx| {
        listings::list_cards(tx, vault(), &seller, &shown[..1], 5_000, AT)
    })
    .unwrap_err();
    assert_eq!(refused.code(), Some("VOUCHER_HANDOFF_UNCONFIRMED"));
    assert_eq!(
        redeem_own(&c, &seller, &shown[0], AT).unwrap_err().code(),
        Some("VOUCHER_HANDOFF_UNCONFIRMED")
    );
    assert_eq!(
        redeem_code(&c, &seller, &codes[0], AT).unwrap_err().code(),
        Some("VOUCHER_HANDOFF_UNCONFIRMED")
    );
    let resolve = |a: &AuthSession, cards: &[String], handed_off: bool| {
        transaction(&c, |tx| {
            cards::resolve_handoff(tx, a, cards, handed_off, AT)
        })
    };
    // Only the holder answers. "Still mine" returns the card to ordinary
    // stock; answering twice is harmless.
    assert!(resolve(&buyer, &shown[..1], false).is_err());
    assert_eq!(
        resolve(&seller, &shown[..1], false).unwrap()["resolved"],
        json!(1)
    );
    assert_eq!(
        resolve(&seller, &shown[..1], false).unwrap()["resolved"],
        json!(0)
    );
    assert!(resolve(&seller, &shown[..1], true).is_err());
    assert!(redeem_own(&c, &seller, &shown[0], AT).is_ok());
    // "Handed off" marks the card as a hand-off reveal would.
    assert_eq!(
        resolve(&seller, &shown[1..2], true).unwrap()["handedOff"],
        json!(true)
    );
    assert_eq!(
        ids(&own_cards(&c, &seller, "handedOff", 0)),
        vec![shown[1].clone()]
    );
    assert!(resolve(&seller, &shown[1..2], false).is_err());
    // Showing a code again as a hand-off settles it too, and the receipt says
    // the cards are now marked; a plain view says they are not.
    let receipt = transaction(&c, |tx| {
        cards::reveal(tx, vault(), &seller, &shown[2..3], true, AT)
    })
    .unwrap();
    assert_eq!(receipt["handedOff"], json!(true));
    let plain = transaction(&c, |tx| {
        cards::reveal(
            tx,
            vault(),
            &seller,
            std::slice::from_ref(&unseen),
            false,
            AT,
        )
    })
    .unwrap();
    assert_eq!(plain["handedOff"], json!(false));
    // Whoever holds a code still under review redeems it; the review ends.
    assert_eq!(
        redeem_code(&c, &buyer, &codes[3], AT).unwrap()["id"],
        json!(shown[3])
    );
    assert!(ids(&own_cards(&c, &seller, "handoffReview", 0)).is_empty());
    // Settling a review asks for the password at the same amounts a reveal does.
    let action = Action::ResolveHandoff {
        card_ids: vec![shown[1].clone()],
        handed_off: false,
    };
    assert!(matches!(action.risk(&c, &seller, AT).unwrap(), Risk::None));
    assert_eq!(audit::audit_tx(&c, AT).unwrap(), 0);
}

#[test]
fn an_order_needs_someone_independent_to_settle_a_dispute() {
    let (c, seller, buyer) = fixture(100);
    let card = issue(&c, &seller, 100);
    let item = listing(&c, &seller, &card);
    let price = unit(&c, &item);
    // The Owner is selling: no one else could decide a dispute.
    let owner = Some("issuer@example.test");
    assert!(
        !trust::has_independent_resolver_tx(&c, &resolvers(owner), &buyer.user_id, &seller.user_id)
            .unwrap()
    );
    let order = |owner: Option<&str>| {
        transaction(&c, |tx| {
            orders::buy(
                tx,
                &buyer,
                &resolvers(owner),
                &item,
                1,
                1,
                price,
                false,
                "192.0.2.7",
                AT,
            )
        })
    };
    assert_eq!(
        order(owner).unwrap_err().code(),
        Some("VOUCHER_NO_INDEPENDENT_HANDLER")
    );
    // The market and the checkout say so before the buyer tries.
    let public = |owner: Option<&str>| {
        let query = serde_json::from_value(json!({})).unwrap();
        read::public_listings(&c, Some(&buyer.user_id), &resolvers(owner), &query, AT).unwrap()
    };
    assert_eq!(public(owner)["items"][0]["purchasable"], json!(false));
    assert_eq!(public(OWNER)["items"][0]["purchasable"], json!(true));
    let limit = |owner: Option<&str>| {
        let query = serde_json::from_value(json!({"view": "buyLimit", "id": item})).unwrap();
        read::get(&c, &buyer, &resolvers(owner), &query, false, None, AT).unwrap()
    };
    assert_eq!(
        (&limit(owner)["maxMinor"], &limit(owner)["reason"]),
        (&json!(0), &json!("noResolver"))
    );
    c.execute(
        "UPDATE users SET email_verified_at=NULL WHERE email_normalized='owner@example.test'",
        [],
    )
    .unwrap();
    assert_eq!(public(OWNER)["items"][0]["purchasable"], json!(false));
    assert_eq!(limit(OWNER)["reason"], json!("noResolver"));
    assert_eq!(
        order(OWNER).unwrap_err().code(),
        Some("VOUCHER_NO_INDEPENDENT_HANDLER")
    );
    c.execute(
        "UPDATE users SET email_verified_at=?1 WHERE email_normalized='owner@example.test'",
        params![AT],
    )
    .unwrap();
    // An independent dispute handler can decide it instead.
    actor(&c, "handler");
    trust::set_dispute_handler_tx(&c, &seller.user_id, "handler@example.test", 0, true, AT)
        .unwrap();
    assert_eq!(limit(owner)["reason"], json!("perOrder"));
    let oid = order(owner).unwrap()["id"].as_str().unwrap().to_owned();
    let flagged = |owner: Option<&str>| {
        let query = serde_json::from_value(json!({"view": "order", "id": oid})).unwrap();
        read::get(&c, &buyer, &resolvers(owner), &query, false, None, AT).unwrap()["noResolver"]
            .clone()
    };
    assert_eq!(flagged(owner), json!(false));
    let current_admins = std::collections::HashSet::from(["issuer@example.test".into()]);
    let without_handler = trust::Resolvers::new(owner, &current_admins);
    let query = serde_json::from_value(json!({"view": "order", "id": oid})).unwrap();
    assert_eq!(
        read::get(&c, &buyer, &without_handler, &query, false, None, AT).unwrap()["noResolver"],
        json!(true)
    );
    // Once the handler steps down the open order is flagged, and its buyer
    // may cancel it past the free-cancel window without an unpaid strike.
    trust::set_dispute_handler_tx(&c, &seller.user_id, "handler@example.test", 1, false, AT)
        .unwrap();
    assert_eq!(flagged(owner), json!(true));
    assert_eq!(flagged(OWNER), json!(false));
    let late = "2026-11-30T00:20:00Z";
    orders::act(
        &c,
        &buyer,
        &resolvers(owner),
        &oid,
        1,
        orders::Operation::Cancel,
        None,
        late,
    )
    .unwrap();
    let strikes: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM market_financial_risk_events WHERE subject_id=?1 AND kind=?2",
            params![buyer.user_id, trust::UNPAID_STRIKE],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(strikes, 0);
}

fn alert_stock(c: &Connection, user: &str) -> i64 {
    let admins = [
        "owner@example.test",
        "issuer@example.test",
        "handler@example.test",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    purchasable_face_minor_tx(c, user, OWNER, &admins, AT).unwrap()
}

#[test]
fn voucher_alert_stock_sums_face_value_across_sellers_but_not_the_buyer() {
    let (c, seller, buyer) = fixture(3_000);
    let second = actor(&c, "second");
    crate::market_wallet::credit_verified_topup_tx(
        &c,
        &second.user_id,
        "second-balance",
        1_000,
        "topup",
        AT,
    )
    .unwrap();
    let first = issue(&c, &seller, 1_000);
    listing(&c, &seller, &first);
    let other = issue(&c, &second, 1_000);
    listing(&c, &second, &other);
    assert_eq!(alert_stock(&c, &buyer.user_id), 2_000);
    let amount = |usd: i64| crate::market_alerts::Criteria::Voucher {
        amount_usd: Some(usd),
    };
    assert!(crate::market_alerts::worker::voucher_matches(2_000, &amount(20)).0);
    assert!(!crate::market_alerts::worker::voucher_matches(2_000, &amount(21)).0);
    assert!(
        crate::market_alerts::worker::voucher_matches(
            1,
            &crate::market_alerts::Criteria::Voucher { amount_usd: None }
        )
        .0
    );

    // A buyer's own listing is visible in the shop marked mine, but is not
    // stock they can buy and never feeds their alert.
    crate::market_wallet::credit_verified_topup_tx(
        &c,
        &buyer.user_id,
        "buyer-balance",
        1_000,
        "topup",
        AT,
    )
    .unwrap();
    let own = issue(&c, &buyer, 1_000);
    listing(&c, &buyer, &own);
    assert_eq!(alert_stock(&c, &buyer.user_id), 2_000);
}

#[test]
fn voucher_alert_stock_stops_with_the_public_shop_rules() {
    let (c, seller, buyer) = fixture(1_000);
    let card = issue(&c, &seller, 1_000);
    let item = listing(&c, &seller, &card);
    assert_eq!(alert_stock(&c, &buyer.user_id), 1_000);

    c.execute("UPDATE market_wallet_policy SET transfers_paused=1", [])
        .unwrap();
    assert_eq!(alert_stock(&c, &buyer.user_id), 0);
    c.execute("UPDATE market_wallet_policy SET transfers_paused=0", [])
        .unwrap();

    let now = parse_time(AT).unwrap().timestamp();
    c.execute(
        "INSERT OR REPLACE INTO market_fx_rate_cache(id,rate_micros,source_timestamp,fetched_at) VALUES(1,7200000,?1,?1)",
        params![now - 3_600],
    )
    .unwrap();
    c.execute(
        "UPDATE market_voucher_listings SET currency='CNY' WHERE id=?1",
        params![item],
    )
    .unwrap();
    assert_eq!(alert_stock(&c, &buyer.user_id), 1_000);
    c.execute(
        "UPDATE market_fx_rate_cache SET source_timestamp=?1",
        params![now - 3 * 24 * 3_600],
    )
    .unwrap();
    assert_eq!(alert_stock(&c, &buyer.user_id), 0);

    c.execute("UPDATE market_voucher_listings SET currency='USD'", [])
        .unwrap();
    c.execute(
        "INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
         VALUES('hold','voucher_orphan_journal','journal','j','open',?1)",
        params![AT],
    )
    .unwrap();
    assert_eq!(alert_stock(&c, &buyer.user_id), 0);
}

#[test]
fn voucher_todos_follow_the_parties_and_the_escalation_clock() {
    use orders::Operation::*;
    let (c, s, b) = fixture(100);
    let id = buy(&c, &b, &listing(&c, &s, &issue(&c, &s, 100)));
    let ts = parse_time(AT).unwrap().timestamp_millis();
    let todo = |user, owner, kind| crate::market_todos::find(&c, user, owner, ts, kind);
    let r = resolvers(OWNER);
    assert_eq!(todo("buyer", false, "voucher_pay")["objectId"], id);
    assert!(todo("issuer", false, "voucher_pay").is_null());
    orders::act(&c, &b, &r, &id, 1, Paid, None, AT).unwrap();
    assert!(todo("buyer", false, "voucher_pay").is_null());
    assert!(todo("buyer", false, "voucher_deliver").is_null());
    assert_eq!(
        todo("issuer", false, "voucher_deliver")["deadlineMs"],
        ts + Duration::minutes(ESCALATION_MINUTES).num_milliseconds()
    );
    crate::market_reconcile::case_tx(&c, "wallet_projection_mismatch", "wallet", "buyer", AT)
        .unwrap();
    assert!(todo("issuer", false, "voucher_deliver").is_null());
    c.execute(
        "UPDATE market_finance_reconciliation_cases SET status='resolved'",
        [],
    )
    .unwrap();
    orders::act(&c, &b, &r, &id, 2, Dispute, Some("still waiting"), AT).unwrap();
    assert!(todo("issuer", false, "voucher_deliver").is_null());
    assert!(todo("owner", false, "owner_vouchers").is_null());
    assert_eq!(todo("owner", true, "owner_vouchers")["count"], 1);
    orders::act(&c, &s, &r, &id, 3, Deliver, None, AT).unwrap();
    assert!(todo("owner", true, "owner_vouchers").is_null());
}
