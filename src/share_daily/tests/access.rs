use super::*;
use crate::market_access::*;

const OFFER_KIND: &str = "share_daily_offer";
const POOL_KIND: &str = "share_daily_pool";

fn actor(id: &str) -> MarketAccessActor {
    MarketAccessActor {
        user_id: id.into(),
        email: buyer(id).email,
    }
}

pub(super) fn approval(c: &Connection, required: bool) {
    update_policy_tx(
        c,
        &actor("seller"),
        PRODUCT_SHARE,
        PRICING_PAID,
        &UpdatePolicyRequest {
            mode: if required {
                MODE_WHITELIST
            } else {
                MODE_BLACKLIST
            }
            .into(),
            expected_revision: if required { 0 } else { 1 },
            risk_acknowledged: !required,
        },
        &time(T).unwrap(),
    )
    .unwrap();
    assert_eq!(
        views::selling(c, "seller", T).unwrap()["approvalRequired"],
        required
    );
}

fn request(c: &Connection, who: &str, kind: &str, id: &str, ts: i64) -> Result<AccessRequestView> {
    create_access_request_tx(
        c,
        &actor(who),
        &CreateAccessRequest {
            target_kind: kind.into(),
            target_id: id.into(),
        },
        DateTime::from_timestamp_millis(ts).unwrap(),
    )
}

fn notice(c: &Connection, request: &str, recipient: &str, event: &str) -> Value {
    let payload: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
         WHERE object_id=?1 AND recipient_user_id=?2 AND event_kind=?3",
            params![request, recipient, event],
            |r| r.get(0),
        )
        .unwrap();
    serde_json::from_str(&payload).unwrap()
}

fn check_access(c: &Connection, who: Option<&Buyer>, ts: i64, expected: Value) {
    for page in [
        views::catalog(c, who, 30, None, ts).unwrap(),
        pools::list(c, who, ts).unwrap(),
    ] {
        let items = page["items"].as_array().unwrap();
        assert!(!items.is_empty());
        for item in items {
            assert_eq!(item["access"], expected);
            if expected.is_null() {
                assert!(item["blockedReason"].is_null());
            } else {
                assert_eq!(item["blockedReason"], "not_for_you");
            }
        }
    }
}

#[test]
fn one_request_covers_a_sellers_offers_and_groups() {
    let (c, offer) = market();
    share(&c, "second");
    alive(&c, T);
    let other = offers::create(&c, &seller(), "second", &TERMS, T).unwrap();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    let ann = buyer("ann");
    let now = time(T).unwrap();
    for (kind, id) in [(OFFER_KIND, &offer), (POOL_KIND, &pool)] {
        assert!(matches!(
            request(&c, "ann", kind, id, T),
            Err(AppError::Conflict(_))
        ));
    }
    let quote = orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T).unwrap();
    approval(&c, true);
    check_access(&c, None, T, json!({"status":"apply"}));
    check_access(&c, Some(&ann), T, json!({"status":"apply"}));
    assert_eq!(
        views::catalog(&c, Some(&ann), 5, None, T).unwrap()["items"][0]["blockedReason"],
        "not_for_you"
    );
    assert_eq!(
        code(orders::purchase(&c, &ann, &quote.id, "blocked-order", T)),
        "DAILY_NOT_FOR_THIS_BUYER"
    );
    assert_eq!(
        code(orders::trial(&c, &ann, &offer, T)),
        "DAILY_NOT_FOR_THIS_BUYER"
    );
    assert_eq!(
        code(join(&c, "ann", &pool, 30, T)),
        "DAILY_NOT_FOR_THIS_BUYER"
    );
    assert!(matches!(
        request(&c, "seller", OFFER_KIND, &offer, T),
        Err(AppError::BadRequest(_))
    ));

    let first = request(&c, "ann", POOL_KIND, &pool, T).unwrap();
    assert_eq!(first.target_label, "ChatGPT Pro 20x");
    assert_eq!(
        pending_requests_tx(&c, "seller").unwrap()[0].2,
        first.target_label
    );
    assert_eq!(
        request(&c, "ann", OFFER_KIND, &offer, T).unwrap().id,
        first.id
    );
    check_access(
        &c,
        Some(&ann),
        T,
        json!({"status":"requested","id":first.id,"revision":1}),
    );
    cancel_access_request_for_actor_tx(&c, &actor("ann"), &first.id, first.revision, &now).unwrap();
    check_access(&c, Some(&ann), T, json!({"status":"apply"}));

    let r = request(&c, "ann", OFFER_KIND, &offer, T).unwrap();
    assert_eq!(r.target_label, SHARE);
    assert_eq!(r.pricing_model, "daily_quota");
    assert!(
        r.daily_rate_minor.is_none()
            && r.cycle_price_minor.is_none()
            && r.currency.is_none()
            && r.billing_interval.is_none()
    );
    assert_eq!(
        pending_requests_tx(&c, "seller").unwrap(),
        [(r.id.clone(), false, SHARE.into())]
    );
    assert_eq!(
        notice(&c, &r.id, "seller", "market_access_requested")["link"],
        format!(
            "/account/provider-settings/?tab=access#access-request-{}",
            r.id
        )
    );
    approve_access_request_for_actor_tx(&c, &actor("seller"), &r.id, r.revision, &now).unwrap();
    let payload = notice(&c, &r.id, "ann", "market_access_approved");
    assert_eq!(
        payload["link"],
        format!("/share-market/?offer={offer}&dailyUsd=30")
    );
    assert_eq!(payload["dailyUsd"], 30);
    assert_eq!(payload["whole"], false);
    check_access(&c, Some(&ann), T, Value::Null);
    for id in [offer, other] {
        orders::quote(&c, &ann, &id, 30, PERIOD_DAYS, false, T).unwrap();
    }
    pools::quote(&c, &ann, &pool, 30, T).unwrap();
}

#[test]
fn denial_revocation_and_the_rejection_cooldown_block_new_requests() {
    let (c, offer) = market();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    approval(&c, true);
    let now = time(T).unwrap();
    let ann = buyer("ann");
    let r = request(&c, "ann", POOL_KIND, &pool, T).unwrap();
    reject_access_request_for_actor_tx(&c, &actor("seller"), &r.id, r.revision, "No thanks", &now)
        .unwrap();
    assert_eq!(
        notice(&c, &r.id, "ann", "market_access_rejected")["link"],
        format!("/share-market/?view=pools&pool={pool}")
    );
    check_access(&c, Some(&ann), T + DAY_MS - 1, json!({"status":"denied"}));
    assert!(matches!(
        request(&c, "ann", OFFER_KIND, &offer, T + DAY_MS - 1),
        Err(AppError::RateLimited { .. })
    ));
    check_access(&c, Some(&ann), T + DAY_MS, json!({"status":"apply"}));
    let bob = buyer("bob");
    set_product_access_decision_tx(
        &c,
        "seller",
        &seller().email,
        &bob.id,
        &bob.email,
        "share",
        "paid",
        "deny",
        "seller",
        &now,
    )
    .unwrap();
    for revoked in [false, true] {
        if revoked {
            c.execute_batch(
                "UPDATE market_counterparties SET status='revoked';
                             UPDATE market_counterparty_access_rules SET decision='allow';",
            )
            .unwrap();
        }
        check_access(&c, Some(&bob), T, json!({"status":"denied"}));
        for (kind, id) in [(OFFER_KIND, &offer), (POOL_KIND, &pool)] {
            assert!(matches!(
                request(&c, "bob", kind, id, T),
                Err(AppError::Conflict(_))
            ));
        }
    }
}

#[test]
fn opening_access_cancels_both_kinds_and_notifies_the_buyers() {
    let (c, offer) = market();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    approval(&c, true);
    let a = request(&c, "ann", OFFER_KIND, &offer, T).unwrap();
    let b = request(&c, "bob", POOL_KIND, &pool, T).unwrap();
    approval(&c, false);
    for r in [a, b] {
        let status: String = c
            .query_row(
                "SELECT status FROM market_access_requests WHERE id=?1",
                params![r.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "cancelled");
        assert_eq!(
            notice(&c, &r.id, &r.buyer_user_id, "market_access_approved")["opened"],
            true
        );
    }
    assert!(pending_requests_tx(&c, "seller").unwrap().is_empty());
}

#[test]
fn closed_offers_and_expired_groups_cannot_receive_requests() {
    let (c, offer) = market();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    approval(&c, true);
    c.execute("UPDATE share_daily_offers SET status='paused'", [])
        .unwrap();
    assert!(matches!(
        request(&c, "ann", OFFER_KIND, &offer, T),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        request(&c, "ann", POOL_KIND, &pool, T + 3 * DAY_MS),
        Err(AppError::NotFound(_))
    ));
    c.execute(
        "UPDATE share_daily_pools SET status='reached',reached_ms=?1,bind_by_ms=?2",
        params![T, T + DAY_MS],
    )
    .unwrap();
    request(&c, "ann", POOL_KIND, &pool, T).unwrap();
    assert!(matches!(
        request(&c, "bob", POOL_KIND, &pool, T + DAY_MS),
        Err(AppError::NotFound(_))
    ));
}

#[test]
fn approval_is_not_required_to_expand_and_renew_an_existing_subscription() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    approval(&c, true);
    let q = orders::expansion_quote(&c, &ann, &id, 60, T).unwrap();
    orders::expand(&c, &ann, &id, &q.id, "key-grow-001", None, T).unwrap();
    client(&c, true, T + 1000);
    assert_eq!(sub(&c, &id).unwrap().current, 60);
    pass(&c, T + 27 * DAY_MS);
    pass(&c, (day_of(T) + 30) * DAY_MS + 20_000);
    let renewed = sub(&c, &id).unwrap();
    assert_eq!((renewed.status.as_str(), renewed.seq), ("active", 2));
}

#[test]
fn approved_targets_follow_order_admission_without_creating_an_order() {
    let (c, offer) = market();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    let available = |kind, id: &str, now| {
        approved_rental_tx(&c, "ann", &json!({"targetKind":kind,"targetId":id}), now)
    };
    assert_eq!(available(OFFER_KIND, &offer, T), Some(true));
    assert_eq!(available(POOL_KIND, &pool, T), Some(true));
    assert_eq!(available(POOL_KIND, &pool, T + 3 * DAY_MS), Some(false));
    assert_eq!(available(TARGET_SHARE_SEAT, "legacy", T), None);
    assert_eq!(available("unknown", &offer, T), None);
    assert_eq!(available(OFFER_KIND, "missing", T), None);
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    for (kind, id) in [
        (POOL_KIND, pool.as_str()),
        (OFFER_KIND, offer.as_str()),
        (TARGET_CLIENT_HOST, "client-a"),
    ] {
        assert_eq!(available(kind, id, T), Some(false));
    }
    c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
        .unwrap();
    subscribed(&c, &buyer("bob"), &offer, 300, T);
    assert_eq!(available(OFFER_KIND, &offer, T), Some(false));
}
