use super::*;

const END: i64 = TS + 7 * DAY;

fn fixture(c: &Connection, seller: &str, id: &str, listed: bool) -> Share {
    let mut s = sample();
    let email = format!("{seller}@example.org");
    s.share_id = id.into();
    s.share_name = id.into();
    s.subdomain = id.into();
    s.owner_email = Some(email.clone());
    s.market_source.as_mut().unwrap().listing = Some(id.into());
    // Shares read back from the database are checked against the v14 contract.
    s.user_grants.get_mut(MARKET).unwrap().effective_operations = Some(vec![]);
    let at = time(TS).unwrap();
    c.execute("INSERT OR IGNORE INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES(?1,?2,?3,?3,?3)",params![seller,email,at]).unwrap();
    c.execute("INSERT OR IGNORE INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64,client_activated_at)
        VALUES('i','i','linux','1',?1,?1,'fixture',?1)",params![at]).unwrap();
    c.execute("INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,app_type,token_limit,tokens_used,requests_count,share_status,
        created_at,expires_at,updated_at,subdomain,share_access_policy_version,enabled_codex,app_providers_json,bindings_json,user_grants_json,market_source_json)
        VALUES(?1,'p','i',?1,?2,'codex',-1,0,0,'active',?3,'2099-01-01T00:00:00Z',?3,?1,16,1,?4,?5,?6,?7)",
        params![id,email,at,encode(&s.app_providers).unwrap(),encode(&s.bindings).unwrap(),encode(&s.user_grants).unwrap(),encode(&s.market_source).unwrap()]).unwrap();
    let key = identity("i", &s, MARKET).unwrap();
    let private = json!({"note":"private-note","evidence":{"astra":"secret-evidence"}});
    c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,models,
        explanation,private_note,actor,operation,created_ms,expires_ms)
        VALUES(?1,'i',?2,?3,?4,'a','[\"astra\"]','public',?5,'private-admin',?1,?6,?7)",
        params![id,MARKET,key,email,private.to_string(),END-30*DAY,END]).unwrap();
    if listed {
        let scope = json!([{"api":"responses","supplier":VERIFIED,"model":"astra","binding":"a".repeat(64)}]);
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,
            created_ms,applied_ms,grant_revision,consent) VALUES(?1,?1,'i',?2,?3,?4,'p',?5,1,?6,?7,?8)",
            params![id,email,seller,MARKET,scope.to_string(),TS-DAY,s.user_grants[MARKET].revision,"b".repeat(64)]).unwrap();
    }
    s
}

fn request(c: &Connection, s: &Share, ts: i64) -> Result<Value> {
    ask(
        c,
        s,
        &user("seller", "seller@example.org"),
        "astra",
        "seller-note",
        ts,
    )
}

/// The seller hears that selling goes on, and until when.
fn result_until(c: &Connection, kind: &str) -> Value {
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1",
            params![kind],
            |r| r.get(0),
        )
        .unwrap();
    decode::<Value>(&raw).unwrap()["validUntilMs"].clone()
}

fn selling(c: &Connection, s: &Share, ts: i64, end: i64) {
    let v = Source::load(c, "i", s, MARKET).unwrap();
    assert!(v.listing.covers(s, Api::Responses, VERIFIED, "astra"));
    assert_eq!(v.route(s, Api::Responses, "astra", ts), Some(VERIFIED));
    assert_eq!(v.badge(ts).unwrap()["expiresMs"], end);
    assert_eq!(v.route(s, Api::Responses, "astra", end), None);
}

fn scan(c: &Connection, ts: i64) -> Vec<Value> {
    atomic(c, |c| expiry::scan_tx(c, MARKET, ts)).unwrap();
    c.prepare("SELECT json_set(payload_json,'$.notificationObjectId',object_id)
        FROM market_notification_outbox WHERE event_kind='token_source_expiring' AND recipient_user_id='seller' ORDER BY rowid")
        .unwrap().query_map([],|r|r.get::<_,String>(0)).unwrap()
        .map(|s|decode(&s.unwrap()).unwrap()).collect()
}

#[test]
fn window_is_inclusive_and_never_extends_the_verification() {
    for (duration, left) in [
        (30 * DAY, 7 * DAY),
        (7 * DAY, 7 * DAY / 2),
        (40 * 60_000, 20 * 60_000),
    ] {
        let r = Review {
            id: 1,
            created: END - duration,
            until: END,
            ..Default::default()
        };
        assert!(!r.expiring(END - left - 1));
        assert!(r.expiring(END - left));
        assert!(r.expiring(END - left + 1));
        assert!(!r.expiring(END));
    }
}

#[test]
fn renewal_request_withdrawal_and_decline_leave_the_original_deadline_intact() {
    let c = crate::test_support::database().unwrap();
    let s = fixture(&c, "seller", "studio-pro", true);
    assert!(request(&c, &s, TS - 1).is_err());
    let first = request(&c, &s, TS).unwrap();
    assert_eq!(
        request(&c, &s, TS + 1).unwrap()["request"],
        first["request"]
    );
    selling(&c, &s, TS, END);
    assert!(source_requests::withdraw_tx(&c, "other", &s.share_id, TS + 2).is_err());
    source_requests::withdraw_tx(&c, "seller", &s.share_id, TS + 2).unwrap();
    selling(&c, &s, TS + 3, END);
    let next = request(&c, &s, TS + 4).unwrap();
    source_requests::decline_tx(
        &c,
        &user("private-admin", "admin@example.org"),
        next["request"]["id"].as_str().unwrap(),
        source_requests::Decline {
            reason: "check again".into(),
        },
        TS + 5,
    )
    .unwrap();
    assert!(request(&c, &s, TS + 6).is_err());
    assert_eq!(result_until(&c, "token_source_declined"), END);
    selling(&c, &s, END - 1, END);
    let status = source_requests::view(&c, "seller", "i", &s, MARKET)
        .unwrap()
        .unwrap();
    assert_eq!(status["reason"], "check again");
    assert!(
        source_requests::view(&c, "other", "i", &s, MARKET)
            .unwrap()
            .is_none()
    );
    let badge = Source::load(&c, "i", &s, MARKET)
        .unwrap()
        .badge(TS)
        .unwrap();
    assert_eq!(badge["expiring"], true);
    assert_private(&json!([status, badge]));
}

#[tokio::test]
async fn saving_a_renewal_preserves_consent_and_replaces_the_expiration_atomically() {
    let mut store = AppStore::new_in_memory_for_tests().unwrap();
    store.market_email = std::sync::Arc::new(MARKET.into());
    store.reload_pricing_catalog().await.unwrap();
    let c = store.conn.lock().await;
    let s = fixture(&c, "seller", "studio-pro", true);
    let old = scan(&c, TS).pop().unwrap();
    request(&c, &s, TS + 1).unwrap();
    let mut p: Product = serde_json::from_value(json!({"model":"astra","priceKey":"gpt-6.3-astra",
        "sources":{"router_verified":500000},"enabled":true}))
    .unwrap();
    p.effective.insert(VERIFIED.into(), [Api::Responses].into());
    // Losing the price stops sales, but must not block the existing verification.
    p.price_key = "missing-list-price".into();
    assert!(supply::terms(&c, &store, &p, TS).is_err());
    let end = TS + 30 * DAY;
    let d = Decision {
        share_id: s.share_id.clone(),
        identity: identity("i", &s, MARKET).unwrap(),
        expected_version: Review::load(&c, &s.share_id).unwrap().id,
        apis: [Api::Responses].into(),
        models: ["astra".into()].into(),
        explanation: "public".into(),
        private_note: "private-note".into(),
        manual_evidence: Default::default(),
        expires_ms: end,
    };
    let batch = Batch {
        store: &store,
        products: &[p],
        decisions: &[d],
        ts: TS + 2,
    };
    batch.apply(&c, &Snapshot::default(), None).unwrap();
    selling(&c, &s, TS + 2, END);
    atomic(&c, |c| {
        batch.apply(c, &Snapshot::default(), Some(("private-admin", "renew")))
    })
    .unwrap();
    selling(&c, &s, TS + 2, end);
    selling(&c, &s, END + 1, end);
    assert_eq!(result_until(&c, "token_source_verified"), end);
    assert_eq!(
        c.query_row(
            "SELECT reason FROM token_market_verifications WHERE operation='studio-pro'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "superseded"
    );
    assert_eq!(
        c.query_row("SELECT outcome FROM token_source_requests", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "approved"
    );
    assert!(
        expiry::current_tx(&c, "seller", &old, TS + 3)
            .unwrap()
            .is_none()
    );
    assert_eq!(expiry::owner_count(&c, MARKET, TS + 3).unwrap(), 0);
    assert_eq!(scan(&c, END - DAY).len(), 1);
    assert_eq!(scan(&c, end - 7 * DAY).len(), 2);
}

#[test]
fn changing_the_binding_closes_the_renewal_even_if_the_source_returns() {
    let c = crate::test_support::database().unwrap();
    let mut s = fixture(&c, "seller", "studio-pro", true);
    request(&c, &s, TS).unwrap();
    let old = identity("i", &s, MARKET).unwrap();
    s.market_source.as_mut().unwrap().binding = "c".repeat(64);
    publish(&c, "i", &s).unwrap();
    source_requests::approve_tx(&c, &s, &old, Some(END), TS + 1).unwrap();
    assert_eq!(
        c.query_row("SELECT outcome FROM token_source_requests", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "stale"
    );
    assert!(scan(&c, TS + 2).is_empty());
}

fn assert_private(v: &Value) {
    let raw = v.to_string();
    for secret in [
        "private-note",
        "secret-evidence",
        "private-admin",
        "seller-note",
        "other-share",
        "@",
        "evidence",
        "privateNote",
        "actor",
    ] {
        assert!(!raw.contains(secret), "{secret}");
    }
}

#[test]
fn reminders_survive_restarts_and_are_scoped_to_the_current_seller_and_stage() {
    let c = crate::test_support::database().unwrap();
    fixture(&c, "seller", "studio-pro", true);
    fixture(&c, "other", "other-share", true);
    assert!(scan(&c, TS - 1).is_empty());
    let first = scan(&c, TS).pop().unwrap();
    assert_eq!(first["share"], "studio-pro");
    assert_eq!(first["lastDay"], false);
    let mine = crate::store::matching_shares(&c, Some("seller@example.org"), None).unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].1.share_id, "studio-pro");
    assert_eq!(scan(&c, END - DAY - 1).len(), 1);
    assert!(
        expiry::current_tx(&c, "seller", &first, TS)
            .unwrap()
            .is_some()
    );
    assert!(
        expiry::current_tx(&c, "other", &first, TS)
            .unwrap()
            .is_none()
    );
    assert!(
        expiry::current_tx(&c, "seller", &first, END - DAY)
            .unwrap()
            .is_none()
    );
    let last = scan(&c, END - DAY);
    assert_eq!(last.len(), 2);
    assert_eq!(last[1]["lastDay"], true);
    assert_eq!(last[1]["pending"], false);
    assert_eq!(scan(&c, END - 1), last);
    assert_private(&json!(last));
    assert!(
        expiry::current_tx(&c, "seller", &last[1], END)
            .unwrap()
            .is_none()
    );
}

#[test]
fn pending_skips_the_early_notice_and_refreshes_the_final_copy() {
    let c = crate::test_support::database().unwrap();
    let s = fixture(&c, "seller", "studio-pro", true);
    request(&c, &s, TS).unwrap();
    assert!(scan(&c, TS).is_empty());
    let last = scan(&c, END - DAY);
    assert_eq!(last.len(), 1);
    assert_eq!(last[0]["pending"], true);
    assert_eq!(last[0]["today"], false);
    let late = expiry::current_tx(&c, "seller", &last[0], END - 1)
        .unwrap()
        .unwrap();
    assert_eq!(late["today"], true);
    assert_private(&json!(last));
    source_requests::withdraw_tx(&c, "seller", &s.share_id, END - DAY + 1).unwrap();
    assert_eq!(
        expiry::current_tx(&c, "seller", &last[0], END - 1)
            .unwrap()
            .unwrap()["pending"],
        false
    );
    assert_eq!(scan(&c, END - 1).len(), 1);
}

#[test]
fn short_reviews_get_one_notice_and_stale_retries_are_suppressed() {
    for change in [
        "UPDATE token_market_listings SET retired_ms=1",
        "UPDATE token_market_verifications SET retired_ms=1,reason='revoked'",
        "UPDATE token_market_listings SET scope=json_set(scope,'$[0].supplier','codex')",
    ] {
        let c = crate::test_support::database().unwrap();
        fixture(&c, "seller", "studio-pro", true);
        c.execute(
            "UPDATE token_market_verifications SET created_ms=?1",
            params![END - 40 * 60_000],
        )
        .unwrap();
        assert!(scan(&c, END - 20 * 60_000 - 1).is_empty());
        let first = scan(&c, END - 20 * 60_000);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0]["lastDay"], false);
        assert_eq!(scan(&c, END - 1), first);
        c.execute(change, []).unwrap();
        assert!(
            expiry::current_tx(&c, "seller", &first[0], END - 1)
                .unwrap()
                .is_none()
        );
        assert_eq!(expiry::owner_count(&c, MARKET, END - 1).unwrap(), 0);
    }
}

#[test]
fn owner_queue_counts_each_share_once_and_only_listed_expirations() {
    let c = crate::test_support::database().unwrap();
    let unlisted = fixture(&c, "seller", "unlisted", false);
    let todo = |owner| crate::market_todos::find(&c, "seller", owner, TS, "owner_sources");
    assert!(todo(true).is_null());
    assert!(scan(&c, TS).is_empty());
    let s = fixture(&c, "seller", "studio-pro", true);
    assert_eq!(todo(true)["count"], 1);
    request(&c, &s, TS).unwrap();
    assert_eq!(todo(true)["count"], 1);
    request(&c, &unlisted, TS).unwrap();
    assert_eq!(todo(true)["count"], 2);
    assert!(todo(false).is_null());
    assert_eq!(source_requests::queue(&c, MARKET, TS).unwrap().len(), 2);
    assert!(
        reviewed(&c, MARKET, TS)
            .unwrap()
            .iter()
            .all(|v| v["expiring"] == true)
    );
}
