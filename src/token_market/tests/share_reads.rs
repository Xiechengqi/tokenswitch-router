use super::*;
use crate::proxy::tests::{proxy_test_config, proxy_test_state};
use crate::store::tests::{insert_installation, insert_share};
use crate::token_market::tests::start;
const MODEL: &str = "gpt-6.3-astra";
const T: i64 = 1_800_000_000_000;

#[tokio::test]
async fn dispatch_and_retry_keep_three_suppliers_with_one_invalid_display_quota() {
    let mut state = proxy_test_state(&proxy_test_config("sample-supply"), Default::default());
    state.store.market_email = std::sync::Arc::new("market@example.com".into());
    let store = &state.store;
    let market = store.market_email.as_str();
    let seller = "seller@example.com";
    let ids = ["sample-a", "sample-b", "sample-c"];
    insert_installation(store, "sample").await;
    let mut network = Snapshot::default();
    for id in ids {
        insert_share(store, "sample", id, id, "active").await;
        network.routes.insert(id.to_string(), None);
        network
            .health
            .borrow_mut()
            .insert(id.to_string(), Health::Good);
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
        for id in ids {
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
        let quota = crate::account_credits::sample(T).quota;
        c.execute("UPDATE shares SET app_providers_json=json_set(app_providers_json,'$.codex[0].quota',json(?1)) WHERE share_id='sample-b'",params![encode(&quota).unwrap()]).unwrap();
        p
    };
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
