use super::*;

const TS: i64 = 1_800_000_000_000;

#[test]
fn supplier_pricing_todo_only_counts_recent_unpriced_pairs_for_admins() {
    use crate::model_price_catalog::supplier::{Edit, edit};
    use crate::store::share_value_quotas::owner_prices::OwnerRates;
    let c = crate::test_support::database().unwrap();
    let catalog = Default::default();
    c.execute(
        "INSERT INTO supplier_model_usage VALUES
        ('a','model',?1,42),('a','model',?1-6,10),('b','model',?1-7,1)",
        params![TS / 86_400_000],
    )
    .unwrap();
    let kind = "owner_supplier_prices";
    assert!(
        !of(&c, "user", None, TS)
            .unwrap()
            .items
            .iter()
            .any(|t| t.kind == kind)
    );
    let page = of(&c, "admin", Some(("token@router.test", &catalog)), TS).unwrap();
    let task = page.items.iter().find(|t| t.kind == kind).unwrap();
    assert_eq!(task.count, Some(1));
    assert_eq!(
        task.object_id,
        "/settings/?section=model_prices&status=unpriced"
    );
    let priced = edit(
        &c,
        "a",
        "model",
        None,
        Edit::Manual(OwnerRates {
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write_5m: 0,
            cache_write_1h: None,
        }),
        "admin",
        TS,
    )
    .unwrap();
    assert!(
        !of(&c, "admin", Some(("token@router.test", &priced)), TS)
            .unwrap()
            .items
            .iter()
            .any(|t| t.kind == kind)
    );
}

#[test]
fn inbox_excludes_open_policy_and_hides_the_buyer_and_non_public_share_name() {
    let c = crate::test_support::database().unwrap();
    c.execute_batch("INSERT INTO market_access_requests
        (id,supplier_user_id,supplier_email,buyer_user_id,buyer_email,product_kind,pricing_kind,
         target_kind,target_id,target_label,status,requested_at)
        VALUES ('seat','seller','s@example.com','b','b@example.com','share','paid','share_seat','id','private@example.com','requested','now'),
               ('host','seller','s@example.com','b','b@example.com','client_host','paid','client_host','host','My host','requested','now');").unwrap();
    let page = of(&c, "seller", None, TS).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].kind, "access_request");
    assert_eq!(page.items[0].market, "share");
    assert!(!serde_json::to_string(&page).unwrap().contains('@'));
    assert_eq!(of(&c, "b", None, TS).unwrap().total, 0);
    c.execute_batch("UPDATE market_access_requests SET status='approved' WHERE id='seat';
        INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,created_at,updated_at)
        VALUES ('seller','s@example.com','client_host','paid','whitelist','now','now');").unwrap();
    let page = of(&c, "seller", None, TS).unwrap();
    assert_eq!(page.items[0].object_id, "host");
    c.execute(
        "UPDATE market_access_requests SET status='rejected' WHERE id='host'",
        [],
    )
    .unwrap();
    assert_eq!(of(&c, "seller", None, TS).unwrap().total, 0);
}

#[test]
fn counts_every_task_but_only_returns_fifty_in_deadline_order() {
    let catalog = Default::default();
    let admin = Some(("token@router.test", &catalog));
    let c = crate::test_support::database().unwrap();
    for n in (1..=53).rev() {
        c.execute("INSERT INTO share_daily_pools (id,provider_user_id,provider_email,plan,
          total_daily_usd,min_daily_usd,rate_milli,trial_enabled,target_daily_usd,status,
          closes_ms,reached_ms,bind_by_ms,created_ms) VALUES(?1,'s','s@example.org','chatgpt_pro_20x',
          100,5,50,0,50,'reached',?2,?2,?3,?2)",params![n.to_string(),TS,TS+n]).unwrap();
    }
    c.execute_batch("INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms,response) VALUES
        ('token','one','s',0,'manual'),('token','two','s',0,'declined'),('share','three','s',0,'manual');").unwrap();
    let page = of(&c, "s", admin, TS).unwrap();
    assert_eq!((page.total, page.items.len()), (55, 50));
    assert_eq!(page.items[0].deadline_ms, Some(TS + 1));
    assert_eq!(page.items[49].deadline_ms, Some(TS + 50));
    assert_eq!(of(&c, "other", None, TS).unwrap().total, 0);
    let last = of(&c, "s", admin, TS + 52).unwrap();
    assert_eq!(last.items[0].kind, "pool_bind");
    assert_eq!(last.items[1].market, "share");
    assert_eq!(last.items[2].count, Some(2));
    assert_eq!(of(&c, "s", None, TS + 53).unwrap().total, 0);
    c.execute(
        "UPDATE share_daily_pools SET status='failed',end_reason='gave_up',ended_ms=?1",
        params![TS],
    )
    .unwrap();
    assert_eq!(of(&c, "s", None, TS).unwrap().total, 0);
}

#[test]
fn client_reply_then_owner_decision_and_no_other_viewers() {
    let catalog = Default::default();
    let admin = Some(("token@router.test", &catalog));
    let c = crate::test_support::database().unwrap();
    let at = DateTime::from_timestamp_millis(TS).unwrap().to_rfc3339();
    c.execute("INSERT INTO client_market_terminations(id,installation_id,host_id,buyer_user_id,provider_user_id,
        policy_version,rate_bps,period_amount_units,remaining_units,compensation_cap_units,reason,responsibility,
        status,cutoff_at,dispute_opened_at,dispute_used,updated_at)
        VALUES('case','i','host','b','s',1,500,100,80,5,'problem','undetermined','cleanup_pending',?1,?1,1,?1)",params![at]).unwrap();
    let item = &of(&c, "s", None, TS).unwrap().items[0];
    assert_eq!(item.kind, "client_respond");
    assert_eq!(
        item.deadline_ms,
        Some(TS + Duration::days(3).num_milliseconds())
    );
    assert_eq!(
        of(&c, "s", None, item.deadline_ms.unwrap()).unwrap().total,
        0
    );
    assert_eq!(of(&c, "owner", admin, TS).unwrap().total, 0);
    c.execute(
        "UPDATE client_market_terminations SET provider_responded_at=?1",
        params![at],
    )
    .unwrap();
    assert_eq!(of(&c, "s", None, TS).unwrap().total, 0);
    assert_eq!(of(&c, "b", None, TS).unwrap().total, 0);
    assert_eq!(of(&c, "owner", None, TS).unwrap().total, 0);
    assert_eq!(
        of(&c, "owner", admin, TS).unwrap().items[0].kind,
        "owner_terminations"
    );
    c.execute(
        "UPDATE client_market_terminations SET responsibility='none'",
        [],
    )
    .unwrap();
    assert_eq!(of(&c, "owner", admin, TS).unwrap().total, 0);
}

#[test]
fn missing_list_prices_are_one_live_admin_task_and_only_for_published_models() {
    let c = crate::test_support::database().unwrap();
    c.execute_batch(
        "INSERT INTO token_market_products VALUES
        ('sol','absent',1,'{}',1),('opus','also-absent',0,'{}',1)",
    )
    .unwrap();
    let prices = crate::model_price_catalog::load(&c, TS / 1000).unwrap();
    let page = |owner: bool| {
        of(
            &c,
            "admin",
            owner.then_some(("token@router.test", prices.as_ref())),
            TS,
        )
        .unwrap()
    };
    assert_eq!(page(false).total, 0);
    let tasks = page(true);
    assert_eq!(tasks.items[0].kind, "owner_prices");
    assert_eq!(tasks.items[0].count, Some(1));
    c.execute("UPDATE token_market_products SET enabled=0", [])
        .unwrap();
    assert_eq!(page(true).total, 0);
    c.execute(
        "UPDATE token_market_products SET enabled=1,price_key='gpt-6.3-astra'",
        [],
    )
    .unwrap();
    assert_eq!(page(true).total, 0);
}
