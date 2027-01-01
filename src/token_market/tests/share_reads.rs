use super::*;
use crate::proxy::tests::{proxy_test_config, proxy_test_state};
use crate::store::tests::{insert_installation, insert_share};
use crate::token_market::tests::start;
const MODEL: &str = "gpt-6.3-astra";
const T: i64 = 1_800_000_000_000;
const SELLER: &str = "seller@example.com";

async fn listed_shares(ids: &[&str]) -> (crate::ServerState, Product) {
    let mut state = proxy_test_state(&proxy_test_config("sample-supply"), Default::default());
    state.store.market_email = std::sync::Arc::new("market@example.com".into());
    let store = &state.store;
    let market = store.market_email.as_str();
    let seller = SELLER;
    insert_installation(store, "sample").await;
    for &id in ids {
        insert_share(store, "sample", id, id, "active").await;
    }
    let product = {
        let c = store.conn.lock().await;
        c.execute_batch("UPDATE token_market_settings SET enabled=1; UPDATE market_finance_control SET new_orders_paused=0;").unwrap();
        let at = time(T).unwrap();
        c.execute("INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at) VALUES('s',?1,?2,?2,?2)",params![seller,at]).unwrap();
        crate::market_provider_identity::ensure_market_provider_identity_tx(
            &c,
            Some("s"),
            seller,
            &at,
        )
        .unwrap();
        crate::market_wallet::credit_verified_topup_tx(&c, "b", "sample", 500, "proof", &at)
            .unwrap();
        c.execute("INSERT INTO token_market_products(model,price_key,enabled,sources_json,revision) VALUES(?1,?1,1,?2,1)",params![MODEL,json!({"codex":100000}).to_string()]).unwrap();
        let p = products(&c)
            .unwrap()
            .into_iter()
            .find(|p| p.model == MODEL)
            .unwrap();
        let mut s = admission::tests::sample();
        s.app_providers.codex[0].model_policy = Some(ShareProviderModelPolicy::Single {
            upstream_model: MODEL.into(),
        });
        let source = s.market_source.as_mut().unwrap();
        source.profile = "codex.openai_api_key".into();
        let scope = json!([{"api":"responses","supplier":"codex","model":MODEL,"follow":false,"binding":source.binding}]);
        let grants = json!({(market):{"email":market,"role":"token_market","effectiveOperations":[],"revision":1}});
        for &id in ids {
            source.listing = Some(id.to_string());
            c.execute(
                "DELETE FROM share_bindings WHERE share_id=?1 AND app_type!='codex'",
                params![id],
            )
            .unwrap();
            c.execute(
                "UPDATE share_bindings SET provider_id=?2 WHERE share_id=?1",
                params![id, source.provider],
            )
            .unwrap();
            c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,
                created_ms,applied_ms,grant_revision,consent) VALUES(?1,?1,'sample',?2,'s',?3,?1,?4,1,2,1,?5)",
                params![id,seller,market,scope.to_string(),source.consent]).unwrap();
            c.execute("UPDATE shares SET owner_email=?2,app_type='codex',provider_id='provider',enabled_claude=0,enabled_gemini=0,share_access_policy_version=16,
                bindings_json=?3,app_providers_json=?4,user_grants_json=?5,market_source_json=?6,expires_at='2099-01-01T00:00:00Z',token_limit=-1 WHERE share_id=?1",
                params![id,seller,encode(&s.bindings).unwrap(),encode(&s.app_providers).unwrap(),grants.to_string(),encode(source).unwrap()]).unwrap();
        }
        p
    };
    (state, product)
}

#[tokio::test]
async fn token_supply_follows_the_live_workspace_even_with_the_same_route_snapshot() {
    use crate::market_finance_auth::test_session;
    let ids = ["tenant-share", "owner-share"];
    let (state, product) = listed_shares(&ids).await;
    let store = &state.store;
    let c = store.conn.lock().await;
    let mut tenant = test_session(&c, "s");
    tenant.email = SELLER.into();
    let owner = test_session(&c, "owner");
    crate::market_provider_identity::ensure_market_provider_identity_tx(
        &c,
        Some("owner"),
        &owner.email,
        &time(T).unwrap(),
    )
    .unwrap();
    c.execute_batch("UPDATE shares SET owner_email='owner@example.test' WHERE share_id='owner-share';
        UPDATE token_market_listings SET owner='owner@example.test',seller='owner' WHERE share_id='owner-share';
        INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,cycle_price_minor,updated_at)
        VALUES('sample','owner','owner@example.test','listed',1,1,0,unixepoch())").unwrap();
    let rent = |lease, buyer| {
        crate::test_support::online_lease(
            &c,
            lease,
            "sample",
            "owner",
            buyer,
            &Utc::now().to_rfc3339(),
        )
    };
    rent("first", "s");
    c.execute(
        "UPDATE online_client_leases SET tenant_email=?1",
        params![SELLER],
    )
    .unwrap();
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES('tenant-share','first')",
        [],
    )
    .unwrap();
    let snapshot = || {
        let mut network = Snapshot::default();
        for id in ids {
            network.routes.insert(id.into(), None);
            network.health.borrow_mut().insert(id.into(), Health::Good);
        }
        network
    };
    let network = snapshot();
    let items = store::matching_shares(&c, None, Some(&store.market_email)).unwrap();
    let read = |view| evaluate(&c, store, &network, &items, &product, T, view).unwrap();
    let offered = || {
        read(View::Dispatch)
            .offers
            .into_iter()
            .map(|o| o.share)
            .collect::<Vec<_>>()
    };
    assert_eq!(offered(), ["tenant-share"]);
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    assert_eq!(offered(), ["tenant-share"]);
    let rows = read(View::Manage).rows;
    let row = |id: &str| rows.iter().find(|r| r["shareId"] == id).unwrap();
    assert_eq!(row("owner-share")["reason"], "rental");
    assert_eq!(row("tenant-share")["eligible"], true);
    assert!(schedule::owned(&c, &owner, "owner-share", T).is_err());
    assert!(schedule::owned(&c, &owner, "tenant-share", T).is_err());
    assert!(schedule::owned(&c, &tenant, "owner-share", T).is_err());
    let market = store.market_email.as_str();
    assert!(authority::stop(&c, "tenant-share", &owner.email, market, 1, "host-stop").is_err());
    assert!(authority::stop(&c, "owner-share", SELLER, market, 1, "tenant-stop").is_err());
    assert!(
        workspace_shares(&c, Some(&owner.email), Some("sample"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        workspace_shares(&c, Some(SELLER), Some("sample")).unwrap()[0]
            .1
            .share_id,
        "tenant-share"
    );
    let selection = listing::Selection {
        api: Api::Responses,
        model: MODEL.into(),
        supplier: "codex".into(),
        quote: row("tenant-share")["quote"].as_str().unwrap().into(),
        follow: false,
    };
    let list = listing::Intent::new(
        &tenant,
        snapshot(),
        vec![selection],
        false,
        None,
        None,
        1,
        None,
    )
    .unwrap();
    listing::stage(&c, store, "tenant-share", "list", &list).unwrap();
    // Even an edit preserving the entire scope must recheck workspace access.
    let intent = listing::Intent::new(
        &tenant,
        Snapshot::default(),
        vec![],
        true,
        None,
        None,
        1,
        None,
    )
    .unwrap();
    listing::stage(&c, store, "tenant-share", "renew", &intent).unwrap();
    assert_eq!(
        crate::online_client_market::rented_shares(&c, "s").unwrap()["tenant-share"]["endingAt"],
        Value::Null
    );
    assert!(
        crate::online_client_market::rented_shares(&c, "owner")
            .unwrap()
            .is_empty()
    );
    c.execute("UPDATE online_client_quotes SET free_days=1", [])
        .unwrap();
    assert!(
        crate::online_client_market::rented_shares(&c, "s").unwrap()["tenant-share"]["endingAt"]
            .is_i64()
    );

    let terms = best_quote(quotes(&c, store, &product, T).unwrap(), None).unwrap();
    let attempt = start(&c, &terms, &read(View::Dispatch).offers, T).unwrap();
    assert_eq!(attempt.offer.seller, "s");
    c.execute(
        "UPDATE online_client_leases SET grant_until=unixepoch()",
        [],
    )
    .unwrap();
    assert!(offered().is_empty());
    c.execute("UPDATE online_client_leases SET grant_until=unixepoch()+3600,state='ending',cutoff_at=unixepoch()", []).unwrap();
    assert!(offered().is_empty());
    assert!(listing::stage(&c, store, "tenant-share", "late", &intent).is_err());
    // A request sent before cutoff can still settle. Replaying its receipt
    // cannot debit the buyer twice.
    let balance = || {
        crate::market_wallet::wallet_snapshot_tx(&c, "b")
            .unwrap()
            .posted_units
    };
    let before = balance();
    let usage = crate::share_value_pricing::ValueTokens {
        output: 1000,
        ..Default::default()
    };
    let charge = terms.units(&usage, 0).unwrap().0;
    assert!(charge > 0);
    for _ in 0..2 {
        atomic(&c, |c| {
            billing::settle_tx(c, &attempt.order, billing::Outcome::Complete(usage), T + 1)
        })
        .unwrap();
        assert_eq!(balance(), before - charge);
    }
    c.execute(
        "UPDATE online_client_leases SET state='released',released_at=unixepoch()",
        [],
    )
    .unwrap();
    assert_eq!(offered(), ["owner-share"]);
    schedule::owned(&c, &owner, "owner-share", T).unwrap();
    // Even a stale Share descriptor and binding cannot supply the next lease.
    rent("second", "next");
    assert!(offered().is_empty());
    assert!(schedule::owned(&c, &tenant, "tenant-share", T).is_err());
}

#[tokio::test]
async fn slow_model_health_checks_keep_the_listing_available_until_a_failure_or_expiry() {
    use crate::store::tests::{
        model_health_slot_result, model_probe_epoch_input, test_provider_model_probe,
    };
    use Health::{Bad, Good, Limited};

    const ID: &str = "sample-a";
    const START: i64 = T / 1000;
    let (state, product) = listed_shares(&[ID]).await;
    let store = &state.store;
    let probe = test_provider_model_probe("openai", MODEL);
    let mut input = model_probe_epoch_input(ID, &probe.health_fingerprint);
    input.provider_id = "provider".into();
    input.requested_model = MODEL.into();
    input.wire_model = MODEL.into();
    let epoch = store
        .sync_share_model_probe_epoch(ID, START, Some(&input))
        .await
        .unwrap()
        .unwrap();
    let mut items = {
        let c = store.conn.lock().await;
        c.execute("UPDATE token_market_listings SET applied_ms=?1", params![T])
            .unwrap();
        store::matching_share(&c, ID, &store.market_email).unwrap()
    };
    let share = &mut items[0].1;
    share.app_runtimes.codex = Some(crate::models::ShareUpstreamProvider {
        model_policy: share.app_providers.codex[0].model_policy.clone(),
        model_probe: Some(probe),
        ..Default::default()
    });
    let periodic = async |offset: i64, status: &str, code| {
        let slot = START + offset * 1800;
        let source = format!("tokenswitch-router-cycle:utc-{slot}");
        let claim = store
            .claim_share_model_health_slot(
                ID, slot, &epoch, "codex", "openai", MODEL, &source, slot,
            )
            .await
            .unwrap()
            .unwrap();
        let mut result = model_health_slot_result(status, slot + 19, "sample", ID);
        result.source = source;
        result.provider_id = Some(input.provider_id.clone());
        result.health_fingerprint = Some(input.health_fingerprint.clone());
        result.requested_model = MODEL.into();
        result.actual_model = MODEL.into();
        result.status_code = Some(code);
        if status == "degraded" {
            result.latency_ms = 19_000;
            result.reason_code = Some("probe_degraded".into());
        } else if code == 429 {
            result.reason_code = Some("upstream_rate_limited".into());
        }
        assert!(
            store
                .finish_share_model_health_slot(ID, slot, &claim, result)
                .await
                .unwrap()
        );
    };
    let manual = async |offset: i64, status: &str, code| {
        store.conn.lock().await.execute(
            "INSERT INTO share_model_live_observations
             (share_id,source,observation_id,probe_epoch_id,installation_id,app_type,provider_id,
              health_fingerprint,requested_model,actual_model,status,status_code,latency_ms,checked_at)
             SELECT share_id,'server_manual',?1,epoch_id,'sample',app_type,provider_id,
              health_fingerprint,requested_model,wire_model,?2,?3,19000,?1
             FROM share_model_probe_epochs WHERE epoch_id=?4",
            params![START + offset, status, code, epoch],
        ).unwrap();
    };
    let check = async |offset: i64, expected: Health| {
        let ts = T + offset * 1000;
        let mut network = Snapshot::default();
        network.routes.insert(ID.into(), None);
        let c = store.conn.lock().await;
        let read = |view| evaluate(&c, store, &network, &items, &product, ts, view).unwrap();
        let row = &read(View::Manage).rows[0];
        let good = expected == Good;
        assert_eq!(row["available"], good, "{offset}s: {row}");
        assert_eq!(row["reason"], if good { "ready" } else { "health" });
        assert_eq!(
            row["capacityReason"] == "limit_recheck",
            expected == Limited
        );
        assert_eq!(read(View::Dispatch).offers.len(), usize::from(good));
        let sample = read(View::Sample);
        assert_eq!(sample.pools, usize::from(good));
        let reason = match expected {
            Good => "ready",
            Limited => "cooldown",
            Bad => "health",
        };
        assert_eq!(sample.samples, [(ID.to_owned(), reason)]);
        drop(c);
        let mut notices = listing_notices::Samples::default();
        notices.merge(sample.samples);
        notices
            .observe(&state, network, &items, std::slice::from_ref(&product), ts)
            .await
            .unwrap();
    };

    check(0, Bad).await;
    periodic(0, "degraded", 200).await;
    check(19, Good).await;
    check(1819, Good).await; // Past the 30-minute stop notification threshold.
    let c = store.conn.lock().await;
    assert!(!c.query_row("SELECT EXISTS(SELECT 1 FROM market_notification_outbox WHERE object_kind='token_listing')", [], |r| r.get::<_, bool>(0)).unwrap());
    drop(c);
    periodic(2, "failed", 500).await;
    check(3619, Bad).await;
    periodic(3, "degraded", 200).await;
    check(5419, Good).await;
    manual(5420, "failed", 500).await;
    check(5420, Bad).await;
    periodic(4, "success", 200).await;
    check(7219, Good).await;
    manual(7220, "failed", 500).await;
    check(7220, Bad).await;
    manual(7240, "degraded", 200).await;
    check(7240, Good).await;
    periodic(5, "failed", 429).await;
    check(9019, Limited).await;
    periodic(6, "degraded", 200).await;
    check(10819, Good).await;
    check(10819 + 65 * 60, Bad).await;
}

#[tokio::test]
async fn dispatch_and_retry_keep_three_suppliers_with_one_invalid_display_quota() {
    let ids = ["sample-a", "sample-b", "sample-c"];
    let (state, product) = listed_shares(&ids).await;
    let store = &state.store;
    let market = store.market_email.as_str();
    let seller = SELLER;
    let mut network = Snapshot::default();
    for id in ids {
        network.routes.insert(id.to_string(), None);
        network
            .health
            .borrow_mut()
            .insert(id.to_string(), Health::Good);
    }
    let quota = crate::account_credits::sample(T).quota;
    store.conn.lock().await.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].quota',json(?1)) WHERE share_id='sample-b'",params![encode(&quota).unwrap()]).unwrap();
    let sales = control::installation_sales(&state, "sample", seller)
        .await
        .unwrap();
    assert_eq!(sales.len(), 3);
    control::cached_catalog(&state).await.unwrap();
    let c = store.conn.lock().await;
    let read = |view, ts| {
        let items = store::matching_shares(&c, None, Some(market)).unwrap();
        evaluate(&c, store, &network, &items, &product, ts, view).unwrap()
    };
    assert_eq!(read(View::Manage, T).rows.len(), 3);
    assert_eq!(read(View::Catalog, T).authorized, 3);
    let offers = read(View::Dispatch, T).offers;
    assert_eq!(
        offers.iter().map(|o| o.share.as_str()).collect::<Vec<_>>(),
        ids
    );
    // A compatibility projection alone never supplies a new market offer.
    for update in [
        "bindings_json=NULL",
        "bindings_json='{}'",
        "bindings_json='{'",
        r#"bindings_json='{"codex":" provider "}'"#,
        "share_access_policy_version=17",
        "share_access_policy_version=16.5",
        r#"user_grants_json=json_set(user_grants_json,'$."market@example.com".policy',json(?1)) "#,
    ] {
        c.execute_batch("SAVEPOINT compatibility").unwrap();
        let sql = format!("UPDATE shares SET {update} WHERE share_id='sample-b'");
        if update.starts_with("user_grants_json") {
            let quota = json!({"valueQuota":{"limitUsdMicros":"1","tariffPolicyId":crate::share_value_pricing::TARIFF_POLICY}});
            c.execute(&sql, params![quota.to_string()]).unwrap();
        } else {
            c.execute(&sql, []).unwrap();
        }
        assert_eq!(
            read(View::Dispatch, T)
                .offers
                .into_iter()
                .map(|o| o.share)
                .collect::<Vec<_>>(),
            ["sample-a", "sample-c"],
            "{update}"
        );
        let all = store::matching_shares(&c, Some(seller), None).unwrap();
        assert_eq!(
            evaluate(&c, store, &network, &all, &product, T, View::Dispatch)
                .unwrap()
                .offers
                .len(),
            2,
            "{update}"
        );
        if matches!(update, "bindings_json=NULL" | "bindings_json='{}'") {
            for items in [
                store::observed_shares(&c, None, Some("sample-b")),
                store::sampled_shares(&c, market, Some("sample-b"), &mut Default::default()),
            ] {
                assert!(
                    matches!(items.as_deref(), Ok([(_, s)]) if s.bindings.is_empty()),
                    "{update}"
                );
            }
        } else if !update.starts_with("user_grants_json") {
            assert!(matches!(
                store::observed_shares(&c, None, Some("sample-b")),
                Err(e) if e.code() == Some("share_unavailable")
            ));
        }
        c.execute_batch("ROLLBACK TO compatibility; RELEASE compatibility;")
            .unwrap();
    }
    let terms = best_quote(quotes(&c, store, &product, T).unwrap(), None).unwrap();
    let mut attempt = start(&c, &terms, &offers, T).unwrap();
    let mut selected = BTreeSet::from([attempt.offer.share.clone()]);
    for ts in [T + 1, T + 2] {
        atomic(&c, |c| {
            scheduler::finish_tx(
                c,
                &attempt.id,
                scheduler::Effect::Neutral,
                "capacity",
                Some(429),
                0,
                ts,
            )
        })
        .unwrap();
        let offers = read(View::Dispatch, ts).offers;
        attempt = atomic(&c, |c| {
            scheduler::allocate_tx(c, &attempt.order, &offers, None, ts, &|_| Ok(true))
        })
        .unwrap();
        assert!(selected.insert(attempt.offer.share.clone()));
    }
    assert_eq!(selected, BTreeSet::from(ids.map(str::to_owned)));
    c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].future',1) WHERE share_id='sample-b'",[]).unwrap();
    assert_eq!(read(View::Dispatch, T + 2).offers.len(), 2);
    c.execute(
        "UPDATE shares SET user_grants_json='{' WHERE share_id='sample-a'",
        [],
    )
    .unwrap();
    assert_eq!(read(View::Dispatch, T + 2).offers[0].share, "sample-c");
}
