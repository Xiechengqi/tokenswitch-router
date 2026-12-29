use super::*;
use crate::models::ShareProviderModelPolicy;

const T: i64 = 1_800_000_000_000;
const MARKET: &str = "token@router.test";
type Listing = (String, Share);

fn settings(rate: i64) -> Value {
    let models = ["astra","opus","nova"].map(|m|json!({
        "model":m,"priceKey":m,"enabled":true,"sources":{"router_verified":null,"codex_oauth":null}
    }));
    json!({"enabled":true,"suppliers":{"router_verified":rate,"codex_oauth":500000},"products":models,
        "apiRules":{"router_verified":["responses"],"codex_oauth":["responses"]},
        "verifications":[{"privateNote":"SECRET","explanation":"REVIEW"}]})
}

fn save(c: &Connection, v: Value, at: i64) {
    audit(c, "OPERATOR", "settings", "market", v, at).unwrap();
}

fn products(value: &Value) -> Vec<Product> {
    let mut saved: Saved = serde_json::from_value(value.clone()).unwrap();
    for p in &mut saved.products {
        p.configure(&saved.api_rules);
        p.rates = saved.suppliers.clone();
    }
    saved.products
}

fn listed(
    c: &Connection,
    seller: &str,
    name: &str,
    model: &str,
    follow: bool,
    applied: i64,
) -> Listing {
    let mut s = admission::tests::sample();
    s.share_id = name.into();
    s.share_name = name.into();
    let email = format!("{seller}@example.org");
    s.owner_email = Some(email.clone());
    s.market_source.as_mut().unwrap().listing = Some(name.into());
    s.app_providers.codex[0].model_policy = Some(ShareProviderModelPolicy::Passthrough {
        request_filter: None,
    });
    let at = time(applied).unwrap();
    c.execute("INSERT OR IGNORE INTO users(id,email_normalized,created_at,last_login_at,email_verified_at)
        VALUES(?1,?2,?3,?3,?3)",params![seller,email,at]).unwrap();
    let key = admission::identity("i", &s, MARKET).unwrap();
    c.execute("INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,models,
        explanation,private_note,actor,operation,created_ms,expires_ms)
        VALUES(?1,'i',?2,?3,?4,'a','[\"astra\",\"opus\",\"nova\"]','REVIEW','SECRET','OPERATOR',?1,1,?5)",
        params![name,MARKET,key,email,T+WEEK*2]).unwrap();
    let scope = json!([{"api":"responses","supplier":"router_verified","model":model,"follow":follow,"binding":"a".repeat(64)}]);
    c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,
        created_ms,applied_ms,grant_revision,consent) VALUES(?1,?1,'i',?2,?3,?4,'p',?5,1,?6,?7,?8)",
        params![name,email,seller,MARKET,scope.to_string(),applied,s.user_grants[MARKET].revision,"b".repeat(64)]).unwrap();
    ("i".into(), s)
}

fn scan(c: &Connection, items: &[Listing], ts: i64) {
    // Simulate a fresh process each time, with no in-memory cursor.
    atomic(c, |c| {
        scan_tx(c, MARKET, ts, ts, &Default::default(), None, || {
            Ok(items.to_vec())
        })
    })
    .unwrap();
}

fn database() -> Connection {
    let c = crate::test_support::database().unwrap();
    save(&c, settings(500000), T - WEEK - 1);
    scan(&c, &[], T - 1);
    c
}

fn notices(c: &Connection) -> Vec<(String, Value)> {
    c.prepare(
        "SELECT recipient_user_id,payload_json FROM market_notification_outbox
        WHERE event_kind='token_offer_changed' ORDER BY recipient_user_id",
    )
    .unwrap()
    .query_map([], |r| {
        Ok((
            r.get(0)?,
            serde_json::from_str(&r.get::<_, String>(1)?).unwrap(),
        ))
    })
    .unwrap()
    .collect::<crate::db::Result<_>>()
    .unwrap()
}

fn page(c: &Connection, item: &Listing, seller: &str, ts: i64) -> Value {
    let source = admission::Source::load(c, &item.0, &item.1, MARKET).unwrap();
    let mut summary = json!({});
    History::recent(c, ts)
        .unwrap()
        .annotate(c, MARKET, item, &source, seller, ts, &mut summary)
        .unwrap();
    summary["offerChanges"].clone()
}

#[test]
fn supplier_cut_aggregates_per_seller_and_preview_has_only_counts_and_rates() {
    let c = database();
    let items = [
        listed(&c, "s", "studio-pro", "astra", true, T - 1),
        listed(&c, "s", "night-pro", "opus", false, T - 1),
        listed(&c, "z", "other-share", "astra", false, T - 1),
    ];
    let mut next = settings(100000);
    next["products"][2]["sources"]["router_verified"] = json!(500000);
    let preview = preview(
        &c,
        MARKET,
        &items,
        &products(&settings(500000)),
        &products(&next),
        T,
    )
    .unwrap();
    assert_eq!(
        preview,
        json!({"lower":{"sellers":2,"shares":3,"fromPpm":500000,"toPpm":100000,"feeBps":1000},
        "stopped":{"sellers":0,"shares":0}})
    );
    assert!(!preview.to_string().contains('@'));
    save(&c, next, T);
    scan(&c, &items, T + DELAY - 1);
    assert!(notices(&c).is_empty());
    scan(&c, &items, T + DELAY);
    scan(&c, &items, T + 2 * DELAY);
    let out = notices(&c);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].0, "s");
    assert_eq!(out[0].1["items"].as_array().unwrap().len(), 1);
    let (zh, en) = text(&out[0].1);
    assert!(zh.contains("自定义来源的 2 个模型") && zh.contains("4.5 折变成 0.9 折"));
    assert!(zh.contains("以前到手 $1，现在约 $0.20") && zh.contains("night-pro、studio-pro"));
    assert!(en.contains("45% of list to 9% of list") && en.contains("$0.20"));
    for secret in ["other-share", "@", "SECRET", "REVIEW", "OPERATOR", "nova"] {
        assert!(!out[0].1.to_string().contains(secret));
    }
    assert!(!out[1].1.to_string().contains("studio-pro"));
    assert!(text(&out[1].1).0.contains("自定义来源 · astra"));
    assert_eq!(page(&c, &items[0], "s", T)[0]["fromPpm"], 500000);
    assert!(page(&c, &items[0], "z", T).is_null());
}

#[test]
fn model_override_uses_exact_scope_follow_declines_and_active_lifetime() {
    let c = database();
    let items = [
        listed(&c, "s", "following", "opus", true, T - 1),
        listed(&c, "d", "declined", "opus", true, T - 1),
        listed(&c, "l", "late", "astra", false, T + 1),
        listed(&c, "r", "removed", "astra", false, T - 1),
        listed(&c, "o", "other", "opus", false, T - 1),
        listed(&c, "x", "different-source", "astra", false, T - 1),
    ];
    c.execute(
        "UPDATE token_market_listings SET declined='[[\"responses\",\"astra\"]]' WHERE seller='d'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE token_market_listings SET retired_ms=?1 WHERE seller='r'",
        params![T + 1],
    )
    .unwrap();
    c.execute("UPDATE token_market_listings SET scope=replace(scope,'router_verified','codex_oauth') WHERE seller='x'",[]).unwrap();
    let mut next = settings(500000);
    next["products"][0]["sources"]["router_verified"] = json!(200000);
    save(&c, next, T);
    scan(&c, &items, T + DELAY);
    let out = notices(&c);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, "s");
    let zh = text(&out[0].1).0;
    assert!(
        zh.contains("astra")
            && zh.contains("4.5 折变成 1.8 折")
            && zh.contains("$0.40")
            && zh.contains("following")
    );
    for item in &items[1..] {
        let source = admission::Source::load(&c, &item.0, &item.1, MARKET).unwrap();
        assert!(page(&c, item, &source.listing.seller, T + DELAY).is_null());
    }
}

#[test]
fn only_a_partial_stop_gets_an_offer_notice() {
    let c = database();
    let items = [
        listed(&c, "s", "studio-pro", "opus", true, T - 1),
        listed(&c, "z", "all-gone", "astra", false, T - 1),
    ];
    let mut next = settings(500000);
    next["products"][0]["enabled"] = json!(false);
    let counts = preview(
        &c,
        MARKET,
        &items,
        &products(&settings(500000)),
        &products(&next),
        T,
    )
    .unwrap();
    assert_eq!(counts["stopped"], json!({"sellers":2,"shares":2}));
    save(&c, next, T);
    scan(&c, &items, T + DELAY);
    let out = notices(&c);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, "s");
    assert!(
        text(&out[0].1)
            .0
            .contains("站长停售了 astra，studio-pro 不再接这个模型的订单，其他模型照常。")
    );
    assert_eq!(page(&c, &items[1], "z", T)[0]["model"], "astra");
    assert!(page(&c, &items[0], "s", T + WEEK).is_null());
}

#[test]
fn long_notice_has_five_items_and_a_count_in_both_languages() {
    let changes = (1..=7)
        .map(|n| Change {
            model: format!("m{n}"),
            supplier: "router_verified".into(),
            from_ppm: 500000,
            to_ppm: Some(n * 10000),
            at_ms: T,
            fee_bps: 1000,
        })
        .collect();
    let notice = payload(&[Impact {
        seller: "s".into(),
        label: "studio-pro".into(),
        share: "a".into(),
        changes,
        official: Default::default(),
        still_selling: true,
    }]);
    assert_eq!(notice["items"].as_array().unwrap().len(), 5);
    let (zh, en) = text(&notice);
    assert!(zh.contains("另有 2 项。") && en.contains("2 more."));
}

#[test]
fn restart_before_and_after_delivery_preserves_net_price_and_historical_fee() {
    let c = database();
    let items = [listed(&c, "s", "studio-pro", "astra", false, T - 1)];
    save(&c, settings(300000), T);
    scan(&c, &items, T + 1);
    save(&c, settings(100000), T + 1000);
    c.execute(
        "INSERT INTO market_commission_policies VALUES(2,2000,?1,'OPERATOR',?1)",
        params![time(T + 2000).unwrap()],
    )
    .unwrap();
    scan(&c, &items, T + DELAY);
    assert!(notices(&c).is_empty());
    scan(&c, &items, T + 1000 + DELAY);
    scan(&c, &items, T + 2 * DELAY);
    let out = notices(&c);
    assert_eq!(out.len(), 1);
    let change = &out[0].1["items"][0];
    assert_eq!(change["fromPpm"], 500000);
    assert_eq!(change["toPpm"], 100000);
    assert_eq!(change["atMs"], T + 1000);
    assert_eq!(change["feeBps"], 1000);
}

#[test]
fn no_backfill_reversal_raise_or_unpriced_change_and_no_invented_baseline() {
    let c = crate::test_support::database().unwrap();
    let items = [listed(&c, "s", "studio-pro", "astra", false, T - 100)];
    save(&c, settings(600000), T - 20);
    assert!(page(&c, &items[0], "s", T - 20).is_null());
    save(&c, settings(500000), T - 10);
    scan(&c, &items, T);
    scan(&c, &items, T + DELAY);
    assert!(notices(&c).is_empty());
    let start = T + 2 * DELAY;
    save(&c, settings(100000), start);
    save(&c, settings(500000), start + 100);
    scan(&c, &items, start + 2 * DELAY);
    assert!(notices(&c).is_empty());
    save(&c, settings(600000), start + 3 * DELAY);
    scan(&c, &items, start + 4 * DELAY);
    let row = page(&c, &items[0], "s", start + 4 * DELAY);
    assert_eq!(row[0]["fromPpm"], 500000);
    assert_eq!(row[0]["toPpm"], 600000);
    let mut other = settings(600000);
    other["enabled"] = json!(false);
    other["products"][0]["priceKey"] = json!("another");
    other["apiRules"]["router_verified"] = json!(["chat"]);
    save(&c, other, start + 5 * DELAY);
    scan(&c, &items, start + 6 * DELAY);
    assert!(notices(&c).is_empty());
}

#[test]
fn stopping_and_relisting_at_a_lower_price_is_still_a_price_cut() {
    let c = database();
    let items = [listed(&c, "s", "studio-pro", "astra", false, T - 1)];
    let mut stopped = settings(500000);
    stopped["products"][0]["enabled"] = json!(false);
    save(&c, stopped.clone(), T);
    save(&c, settings(500000), T + 1000);
    scan(&c, &items, T + DELAY + 1000);
    assert!(notices(&c).is_empty());
    assert!(page(&c, &items[0], "s", T + DELAY).is_null());
    let start = T + 2 * DELAY;
    save(&c, stopped, start);
    save(&c, settings(100000), start + 1000);
    scan(&c, &items, start + DELAY + 1000);
    let out = notices(&c);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].1["items"][0]["fromPpm"], 500000);
    assert_eq!(out[0].1["items"][0]["toPpm"], 100000);
}

#[test]
fn list_price_drop_reaches_only_current_listings_and_merges_with_a_discount_cut() {
    use crate::token_market::tests::set_price;
    for cut in [false, true] {
        let c = database();
        let mut items = [
            listed(&c, "private-seller", "studio-pro", "astra", false, T - 5000),
            listed(&c, "other-id", "other-share", "astra", false, T - 5000),
        ];
        items[0].1.share_name = "private@example.org".into();
        items[0].1.subdomain = "studio-pro".into();
        c.execute(
            "UPDATE token_market_listings SET retired_ms=?1 WHERE seller='other-id'",
            params![T],
        )
        .unwrap();
        c.execute_batch("UPDATE token_market_settings SET enabled=1;
            INSERT INTO token_market_suppliers VALUES('router_verified',500000);
            INSERT INTO token_market_products VALUES('astra','gpt-5.6-sol',1,json_object('router_verified',null),1)").unwrap();
        let run = |ts| {
            let catalog = crate::model_price_catalog::load(&c, ts / 1000).unwrap();
            atomic(&c, |c| {
                scan_tx(c, MARKET, ts, ts, &catalog, None, || Ok(items.to_vec()))
            })
            .unwrap();
        };
        let records = || {
            c.query_row("SELECT count(*) FROM token_market_audit WHERE actor='router' AND action='official_price'",[],|r|r.get::<_,i64>(0)).unwrap()
        };
        let price = |a, b, ts| set_price(&c, "gpt-5.6-sol", a, b, ts);
        price(5, 30, T - 3000);
        run(T - 3000);
        price(5, 30, T - 2000);
        run(T - 2000);
        assert_eq!(records(), 1);
        assert!(notices(&c).is_empty());
        if cut {
            save(&c, settings(200000), T);
        }
        price(4, 20, T);
        run(T);
        run(T + DELAY - 1);
        assert!(notices(&c).is_empty());
        run(T + DELAY);
        run(T + DELAY + 1);
        let out = notices(&c);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "private-seller");
        let (zh, en) = text(&out[0].1);
        assert!(
            zh.contains("astra 官方价从 $5 / $30 降到 $4 / $20") && zh.contains("涉及 studio-pro")
        );
        assert!(en.contains("$5 / $30 to $4 / $20"));
        assert_eq!(zh.contains("到手从"), cut);
        assert_eq!(zh.contains("折扣不变"), !cut);
        assert!(!zh.contains("以前到手 $1"));
        for secret in [
            "@",
            "other-id",
            "private-seller",
            "other-share",
            "OPERATOR",
            "SECRET",
        ] {
            assert!(!format!("{}{}{}", out[0].1, zh, en).contains(secret));
        }
        price(5, 30, T + 2 * DELAY);
        run(T + 2 * DELAY);
        let ts = T + 2 * DELAY;
        let source = admission::Source::load(&c, "i", &items[0].1, MARKET).unwrap();
        let mut summary = json!({});
        History::recent(&c, ts)
            .unwrap()
            .annotate(
                &c,
                MARKET,
                &items[0],
                &source,
                "private-seller",
                ts,
                &mut summary,
            )
            .unwrap();
        assert_eq!(
            summary["officialChanges"]["astra"]["to"]["base"],
            "$5 / $30"
        );
        run(T + 3 * DELAY);
        assert_eq!(notices(&c).len(), 1);
        price(4, 20, T + 4 * DELAY);
        run(T + 4 * DELAY);
        price(5, 30, T + 4 * DELAY + 1000);
        run(T + 4 * DELAY + 1000);
        run(T + 6 * DELAY);
        assert_eq!(notices(&c).len(), 1);
    }
}
