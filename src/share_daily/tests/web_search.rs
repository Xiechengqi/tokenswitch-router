use super::*;
use crate::share_capabilities::ShareOperation::WebSearch;
use crate::share_value_pricing::{PricingSnapshot, RESOURCE_TARIFF_POLICY};

fn support(c: &Connection, id: &str) {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/share-value-pricing-v1.json"
    ))
    .unwrap();
    let mut prices: PricingSnapshot = serde_json::from_value(fixture["snapshot"].clone()).unwrap();
    prices.schema_version = 2;
    prices.tariff_policy_id = RESOURCE_TARIFF_POLICY.into();
    let rates = &mut prices.models.get_mut("text-model").unwrap().resources;
    for surface in ["http", "ws"] {
        rates.insert(
            format!("tool.web_search/codex-v1/{surface}/web_search"),
            "30000000000".into(),
        );
        rates.insert(
            format!("tool.web_search/codex-bounded-v1/{surface}/web_search"),
            "0".into(),
        );
    }
    let rev = prices.revision().unwrap();
    c.execute(
        "INSERT INTO share_value_pricing_snapshots VALUES(?1,?2,1,'resource-prices',1)",
        params![rev, prices.canonical_json().unwrap()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_value_resource_pricing_config VALUES(1,?1,1)",
        params![rev],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_value_pricing_activations VALUES('client-a',?1,1,1)",
        params![rev],
    )
    .unwrap();
    c.execute(
        "INSERT INTO installation_value_capabilities(installation_id,resources,updated_at_ms) VALUES('client-a',1,1)",
        [],
    )
    .unwrap();
    let runtimes = json!({(id):{"app":"codex","providerId":"p","model":"text-model","codexBinding":"a".repeat(64)}});
    usage::supported_tx(c, "client-a", true, Some(&runtimes.to_string()), T).unwrap();
}

fn edit(c: &Connection, id: &str, enabled: bool) -> Result<()> {
    let o = offer(c, id)?;
    atomic(c, |c| {
        offers::update(
            c,
            "seller",
            id,
            &offers::Terms {
                allow_web_search: Some(enabled),
                ..TERMS
            },
            o.revision,
            T,
        )
    })
}

pub(super) fn latest(c: &Connection, id: &str) -> ShareUserPolicy {
    let raw:String=c.query_row("SELECT policy_json FROM share_control_operations WHERE subscription_id=?1 ORDER BY share_sequence DESC LIMIT 1",params![id],|r|r.get(0)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn old_listing_stays_off_new_supported_listing_defaults_on_and_requires_a_price() {
    let (c, old) = market();
    assert_eq!(code(edit(&c, &old, true)), "DAILY_SEARCH_UNAVAILABLE");
    share(&c, "new");
    support(&c, "new");
    assert!(!offer(&c, &old).unwrap().allow_web_search);
    assert_eq!(code(edit(&c, &old, true)), "DAILY_SEARCH_UNAVAILABLE");
    let new = offers::create(&c, &seller(), "new", &TERMS, T).unwrap();
    assert!(offer(&c, &new).unwrap().allow_web_search);
    alive(&c, T);
    let q = orders::quote(&c, &buyer("ann"), &new, 30, 30, false, T).unwrap();
    assert_eq!(q.web_search_price_picos.as_deref(), Some("30000000000"));
    c.execute("UPDATE share_daily_clients SET web_search_json=replace(web_search_json,'text-model','unknown')",[]).unwrap();
    let purchase = orders::purchase(&c, &buyer("ann"), &q.id, "search-key", T);
    assert_eq!(code(purchase), "DAILY_QUOTE_STALE");
    edit(&c, &new, false).unwrap();
    assert_eq!(code(edit(&c, &new, true)), "DAILY_SEARCH_UNAVAILABLE");
}

#[test]
fn grant_once_preserve_usage_and_remove_only_on_equal_size_renewal() {
    let (c, o) = market();
    support(&c, SHARE);
    let id = subscribed(&c, &buyer("ann"), &o, 30, T);
    let before = sub(&c, &id).unwrap();
    let mut policy = latest(&c, &id);
    assert_eq!(policy.allowed_operations, Some(vec![]));
    used(&c, &id, day_of(T), 3, false);
    edit(&c, &o, true).unwrap();
    edit(&c, &o, true).unwrap();
    assert_eq!(client(&c, true, T), ["upsert 30000000"]);
    policy.allowed_operations = Some(vec![WebSearch]);
    assert_eq!(latest(&c, &id), policy);
    assert_eq!(
        usage::on(&c, &id, day_of(T)).unwrap().unwrap().0,
        quota_picos(3)
    );
    edit(&c, &o, false).unwrap();
    let current = sub(&c, &id).unwrap();
    assert_eq!(current.entitlement, before.entitlement);
    assert_eq!(current.period_end(), before.period_end());
    assert!(current.allow_web_search);
    assert!(client(&c, true, T).is_empty());
    let info = views::detail(&c, &current, false, T).unwrap();
    assert_eq!(info["allowWebSearch"], true);
    assert_eq!(info["renewal"]["allowWebSearch"], false);
    let end = renewal::end_ms(&current);
    alive(&c, end);
    renewal::turn(&c, &id, end).unwrap();
    assert!(!sub(&c, &id).unwrap().allow_web_search);
    assert_eq!(client(&c, true, end), ["upsert 30000000"]);
    assert_eq!(latest(&c, &id).allowed_operations, Some(vec![]));
}

#[test]
fn renewal_keeps_search_while_the_seller_offers_it() {
    let (c, o) = market();
    support(&c, SHARE);
    edit(&c, &o, true).unwrap();
    let id = subscribed(&c, &buyer("ann"), &o, 30, T);
    assert!(sub(&c, &id).unwrap().allow_web_search);
    assert!(search::usable(&c, &id).unwrap());
    // The account cannot search at the moment the period turns.
    c.execute(
        "UPDATE share_daily_clients SET web_search_json=replace(web_search_json,'text-model','unknown')",
        [],
    )
    .unwrap();
    assert!(!search::usable(&c, &id).unwrap());
    let info = views::detail(&c, &sub(&c, &id).unwrap(), false, T).unwrap();
    assert_eq!(info["webSearchPricePicos"], Value::Null);
    assert_eq!(info["renewal"]["allowWebSearch"], true);
    let end = renewal::end_ms(&sub(&c, &id).unwrap());
    alive(&c, end);
    renewal::turn(&c, &id, end).unwrap();
    assert!(sub(&c, &id).unwrap().allow_web_search);
    assert_eq!(latest(&c, &id).allowed_operations, Some(vec![WebSearch]));
}

#[test]
fn trial_refresh_keeps_expiry_and_downgrade_never_grants_search() {
    let (c, o) = market();
    support(&c, SHARE);
    let id = orders::trial(&c, &buyer("ann"), &o, T).unwrap();
    // Enabling while the first grant is in flight must not start a second trial.
    edit(&c, &o, true).unwrap();
    client(&c, true, T);
    let end = sub(&c, &id).unwrap().trial_ends.unwrap();
    assert_eq!(client(&c, true, T + HOUR_MS), ["upsert 1000000"]);
    let trial = latest(&c, &id);
    assert_eq!(trial.expires_at, Some(end));
    assert_eq!(trial.allowed_operations, Some(vec![WebSearch]));
    usage::supported_tx(&c, "client-a", true, None, T + HOUR_MS).unwrap();
    assert_eq!(latest(&c, &id).allowed_operations, Some(vec![]));
    assert!(sub(&c, &id).unwrap().allow_web_search);
    let other = orders::trial(&c, &buyer("bob"), &o, T).unwrap();
    assert_eq!(latest(&c, &other).allowed_operations, Some(vec![]));
}

#[test]
fn group_members_and_whole_rentals_follow_the_bound_listing() {
    let (c, _) = market();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &pool, 30, T).unwrap();
    join(&c, "bob", &pool, 60, T).unwrap();
    delivered(&c, "group", "ChatGPT Pro 20x", T);
    support(&c, "group");
    pools::bind(&c, &seller(), &pool, "group", None, T).unwrap();
    pass(&c, (day_of(T) + 1) * DAY_MS);
    let ids = rows(
        &c,
        "SELECT subscription_id FROM share_daily_pool_members WHERE pool_id=?1",
        params![pool],
        |r| r.get::<_, String>(0),
    )
    .unwrap();
    assert_eq!(ids.len(), 2);
    for id in ids {
        assert_eq!(latest(&c, &id).allowed_operations, Some(vec![WebSearch]));
    }

    let (c, _) = market();
    delivered(&c, "whole", "ChatGPT Pro 20x", T);
    support(&c, "whole");
    let offer = offers::create(&c, &seller(), "whole", &whole_share::PRICE, T).unwrap();
    let id = subscribed(&c, &buyer("ann"), &offer, whole::NOMINAL_USD, T);
    let grant = latest(&c, &id);
    assert!(grant.value_quota.is_none());
    assert_eq!(grant.allowed_operations, Some(vec![WebSearch]));
}

#[tokio::test]
async fn malformed_bindings_only_remove_search_and_the_example_from_one_daily_share() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use crate::token_market::control::installation_sales;
    let state = proxy_test_state(
        &proxy_test_config("sample-daily-bindings"),
        Default::default(),
    );
    let owner = seller().email;
    let c = state.store.conn.lock().await;
    let good = stock(&c);
    let bad = another(&c, T);
    c.execute(
        "UPDATE installations SET client_activated_at=created_at WHERE id='client-a'",
        [],
    )
    .unwrap();
    support(&c, SHARE);
    let web =
        json!({"app":"codex","providerId":"p","model":"text-model","codexBinding":"a".repeat(64)});
    c.execute(
        "UPDATE share_daily_clients SET web_search_json=?1 WHERE installation_id='client-a'",
        params![json!({(SHARE):web,"share-b":web}).to_string()],
    )
    .unwrap();
    let buyer = buyer("ann");
    for offer in [&good, &bad] {
        edit(&c, offer, true).unwrap();
        subscribed(&c, &buyer, offer, 30, T);
    }
    let runtime = json!({"codex":{"app":"codex","kind":"openai",
        "modelPolicy":{"mode":"single","upstreamModel":"text-model"},
        "modelProbe":{"apiType":"responses","requestedModel":"text-model","wireModel":"text-model",
            "method":"POST","path":"/v1/responses","body":{},"stream":false,"responseMode":"text","payloadRevision":1}}});
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE installation_id='client-a'",
        params![runtime.to_string()],
    )
    .unwrap();
    let read = |c: &Connection| {
        let catalog = views::catalog(c, Some(&buyer), 30, None, T).unwrap();
        let offers = views::selling(c, "seller", T).unwrap();
        let subscriptions = views::mine(c, &buyer, T).unwrap();
        let candidates = views::candidates(c, &owner, Some("client-a"), T).unwrap();
        assert_eq!(candidates.len(), 2);
        let item = |view: &Value, field: &str, id: &str| {
            let rows = view["items"].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            rows.iter().find(|v| v[field] == id).unwrap().clone()
        };
        [(&good, SHARE), (&bad, "share-b")].map(|(id, share)| {
            let candidate = candidates.iter().find(|v| v.share == share).unwrap();
            let sale = views::client_sale(c, candidate, &policy(c).unwrap()).unwrap();
            assert_eq!(sale["daily"]["soldDailyUsd"], 30);
            [
                item(&catalog, "id", id),
                item(&offers, "id", id),
                item(&subscriptions, "shareId", share),
                sale,
            ]
        })
    };
    let before = read(&c);
    for [catalog, offer, sub, _] in &before {
        assert_eq!(catalog["webSearchPricePicos"], "30000000000");
        assert_eq!(offer["webSearch"]["pricePicos"], "30000000000");
        assert_eq!(sub["webSearchPricePicos"], "30000000000");
        assert_eq!(sub["sampleModel"], "text-model");
    }
    drop(c);
    let sales = installation_sales(&state, "client-a", &owner)
        .await
        .unwrap();
    assert_eq!(sales.len(), 2);
    {
        let c = state.store.conn.lock().await;
        c.execute(
            "UPDATE shares SET bindings_json='{' WHERE share_id='share-b'",
            [],
        )
        .unwrap();
        let after = read(&c);
        assert_eq!(after[0], before[0]);
        let [catalog, offer, sub, _] = &after[1];
        assert!(catalog["webSearchPricePicos"].is_null());
        assert_eq!(offer["webSearch"]["reason"], "unsupported");
        assert!(sub["webSearchPricePicos"].is_null() && sub["sampleModel"].is_null());
    }
    let after = installation_sales(&state, "client-a", &owner)
        .await
        .unwrap();
    assert_eq!(after[SHARE], sales[SHARE]);
    assert!(!after.contains_key("share-b"));
}

#[test]
fn a_non_integer_contract_is_not_evidence_of_search_support() {
    let (c, _) = market();
    support(&c, SHARE);
    c.execute(
        "UPDATE shares SET share_access_policy_version=16.5 WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    let share = crate::share_market::daily::share_tx(&c, SHARE)
        .unwrap()
        .unwrap();
    assert!(!share.adopted);
    assert_eq!(
        search::support(&c, SHARE, Some(&share)).unwrap().reason,
        Some("unsupported")
    );
}
