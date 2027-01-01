use super::*;
use control::reconcile::page;
use web_search::latest;

const AT: i64 = T + 2 * MINUTE_MS;

fn synced(c: &Connection, grants: Value, ts: i64) {
    let at = time(ts).unwrap();
    c.execute("UPDATE installations SET last_seen_at=?1", params![at])
        .unwrap();
    c.execute(
        "UPDATE shares SET user_grants_json=?1,updated_at=?2",
        params![grants.to_string(), at],
    )
    .unwrap();
}

fn granted(c: &Connection, id: &str) -> Value {
    let s = sub(c, id).unwrap();
    let mut terms = latest(c, id);
    terms.expires_at = s.trial_ends;
    if !s.trial && !s.whole {
        terms.token_period_anchor_at_ms = Some(T);
    }
    json!({(s.email.clone()): {
        "email":s.email, "active":true, "manager":"routerShareMarket", "entitlementId":s.entitlement,
        "effectiveOperations":[], "policy":terms
    }})
}

fn repairs(c: &Connection) -> Vec<(String, String, String)> {
    rows(
        c,
        "SELECT subject,detail_json->>'purpose',detail_json->>'reason'
        FROM share_daily_events WHERE kind='grant_reconciled' ORDER BY seq",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

fn money(c: &Connection) -> ((i64, i64), i64, i64, i64, i64) {
    let count = |table| {
        c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    (
        wallet_of(c, "ann"),
        count("market_wallet_holds"),
        count("market_journal_transactions"),
        count("market_journal_postings"),
        count("share_daily_settlements"),
    )
}

#[test]
fn each_defect_restores_the_current_contract_once_without_touching_money() {
    for (case, reason) in [
        ("missing", "missing"),
        ("inactive", "inactive"),
        ("other", "missing"),
        ("amount", "quota"),
        ("parallel", "quota"),
    ] {
        let (c, offer) = market();
        let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
        let expected = latest(&c, &id);
        let before = money(&c);
        let mut g = granted(&c, &id);
        let ann = &mut g["ann@example.org"];
        match case {
            "inactive" => ann["active"] = false.into(),
            "other" => ann["entitlementId"] = "another".into(),
            "amount" => ann["policy"]["valueQuota"]["limitUsdMicros"] = "15000000".into(),
            "parallel" => ann["policy"]["parallelLimit"] = 2.into(),
            _ => g = json!({}),
        }
        synced(&c, g, AT);
        page(&c, AT, "").unwrap();
        page(&c, AT + 1, "").unwrap();
        assert_eq!(
            repairs(&c),
            [(id.clone(), "restore".into(), reason.into())],
            "{case}"
        );
        assert_eq!(latest(&c, &id), expected);
        assert_eq!(client(&c, true, AT + 1), ["upsert 30000000"]);
        assert_eq!(money(&c), before);
        assert_eq!(status(&c, &id), "active");
    }
}

#[test]
fn normal_grants_including_client_defaults_need_one_read_and_no_edits() {
    let (mut c, offer) = market();
    let a = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let b = subscribed(&c, &buyer("bob"), &offer, 60, T);
    let mut grants = granted(&c, &a);
    grants["bob@example.org"] = granted(&c, &b)["bob@example.org"].clone();
    synced(&c, grants, AT);
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    c.query_log = Some(log.clone());
    assert!(page(&c, AT, "").unwrap().is_none());
    assert_eq!(log.lock().unwrap().len(), 1);
    assert!(repairs(&c).is_empty());
    assert!(client(&c, true, AT).is_empty());
}

#[test]
fn expired_access_is_revoked_before_the_buyers_new_paid_grant() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let old = orders::trial(&c, &ann, &offer, T).unwrap();
    client(&c, true, T);
    let snapshot = granted(&c, &old);
    let new = subscribed(&c, &ann, &offer, 30, T);
    assert_eq!(status(&c, &old), "ended");
    let before = money(&c);
    synced(&c, snapshot, AT);
    pass(&c, AT);
    assert_eq!(
        repairs(&c),
        [
            (old, "revoke".into(), "stale".into()),
            (new, "restore".into(), "missing".into())
        ]
    );
    assert_eq!(client(&c, true, AT), ["revoke", "upsert 30000000"]);
    assert_eq!(money(&c), before);
}

#[test]
fn revoke_only_the_recent_matching_market_entitlement() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let grants = granted(&c, &id);
    renewal::close(&c, &sub(&c, &id).unwrap(), "test", T).unwrap();
    client(&c, true, T);
    let mut other = grants.clone();
    other["ann@example.org"]["entitlementId"] = "someone-else".into();
    synced(&c, other, AT);
    page(&c, AT, "").unwrap();
    synced(&c, grants.clone(), AT + 60 * DAY_MS);
    page(&c, AT + 60 * DAY_MS, "").unwrap();
    assert!(repairs(&c).is_empty());
    synced(&c, grants, AT);
    page(&c, AT, "").unwrap();
    assert_eq!(client(&c, true, AT), ["revoke"]);
    assert_eq!(status(&c, &id), "ended");
}

#[test]
fn trial_has_its_original_deadline_and_never_receives_a_new_allowance() {
    let (c, offer) = market();
    let id = orders::trial(&c, &buyer("ann"), &offer, T).unwrap();
    client(&c, true, T);
    let end = sub(&c, &id).unwrap().trial_ends;
    let mut normal = granted(&c, &id);
    normal["ann@example.org"]["policy"]["expiresAt"] = (end.unwrap() - 250).into();
    synced(&c, normal, AT);
    page(&c, AT, "").unwrap();
    assert!(repairs(&c).is_empty());
    c.execute("UPDATE share_daily_policy SET trial_usd_micros=2000000", [])
        .unwrap();
    synced(&c, json!({}), AT);
    page(&c, AT, "").unwrap();
    assert_eq!(latest(&c, &id).expires_at, end);
    assert!(
        exists(
            &c,
            "SELECT EXISTS(SELECT 1 FROM share_daily_operations WHERE purpose='restore'
         AND duration_seconds IS NULL AND handled=0)",
            []
        )
        .unwrap()
    );
    assert_eq!(client(&c, true, AT), ["upsert 1000000"]);
    assert_eq!(sub(&c, &id).unwrap().trial_ends, end);
    synced(&c, json!({}), end.unwrap());
    page(&c, end.unwrap(), "").unwrap();
    assert_eq!(repairs(&c).len(), 1);
}

#[test]
fn whole_share_is_deliberately_unmetered() {
    let (c, _, id) = whole_share::rented();
    synced(&c, granted(&c, &id), AT);
    page(&c, AT, "").unwrap();
    assert!(repairs(&c).is_empty());
    synced(&c, json!({}), AT);
    page(&c, AT, "").unwrap();
    assert_eq!(client(&c, true, AT), ["upsert unlimited"]);
}

#[test]
fn wait_for_sync_capability_and_online_client_and_skip_ambiguous_old_grants() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    synced(&c, json!({}), AT - 1);
    page(&c, AT, "").unwrap();
    synced(&c, json!({}), AT);
    page(&c, AT + 10 * MINUTE_MS, "").unwrap();
    let mut old = granted(&c, &id);
    old["ann@example.org"]["policy"] = json!({"tokenPeriod":"day"});
    synced(&c, old, AT);
    page(&c, AT, "").unwrap();
    usage::unsupported_tx(&c, "client-a").unwrap();
    synced(&c, json!({}), AT);
    page(&c, AT, "").unwrap();
    assert!(repairs(&c).is_empty());
    usage::supported_tx(&c, "client-a", true, None, AT).unwrap();
    page(&c, AT, "").unwrap();
    assert_eq!(repairs(&c).len(), 1);
}

#[test]
fn pending_operations_and_expansion_lots_cannot_be_undone() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let q = orders::expansion_quote(&c, &ann, &id, 45, T).unwrap();
    orders::expand(&c, &ann, &id, &q.id, "key-grow-restore", None, T).unwrap();
    synced(&c, json!({}), AT);
    page(&c, AT, "").unwrap();
    assert!(repairs(&c).is_empty());
    control::withdraw(&c, &sub(&c, &id).unwrap(), "test", AT).unwrap();
    page(&c, AT, "").unwrap();
    assert!(repairs(&c).is_empty());
}

#[test]
fn repeated_drift_waits_ten_minutes_even_after_an_acknowledgment() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    for offset in [0, 2, 9, 10] {
        let at = AT + offset * MINUTE_MS;
        synced(&c, json!({}), at);
        page(&c, at, "").unwrap();
        assert_eq!(
            client(&c, true, at).len(),
            usize::from(offset == 0 || offset == 10)
        );
    }
    assert_eq!(repairs(&c).len(), 2);
    assert_eq!(status(&c, &id), "active");
}

#[test]
fn a_renewal_or_resize_in_flight_keeps_control_of_the_grant() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    synced(&c, json!({}), AT);
    c.execute(
        "UPDATE share_daily_subscriptions SET status='renewing' WHERE id=?1",
        params![id],
    )
    .unwrap();
    page(&c, AT, "").unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET status='active' WHERE id=?1",
        params![id],
    )
    .unwrap();
    control::queue(
        &c,
        &sub(&c, &id).unwrap(),
        control::Purpose::Resize,
        15,
        None,
        T,
    )
    .unwrap();
    page(&c, AT, "").unwrap();
    assert!(repairs(&c).is_empty());
    assert_eq!(client(&c, true, AT), ["upsert 15000000"]);
}

#[test]
fn refused_repair_waits_for_online_reconciliation_instead_of_unconditional_healing() {
    let (c, offer) = market();
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    synced(&c, json!({}), AT);
    page(&c, AT, "").unwrap();
    assert_eq!(client(&c, false, AT), ["upsert 30000000"]);
    let later = AT + 10 * MINUTE_MS;
    assert!(control::unhealed(&c, later).unwrap().is_empty());
    page(&c, later, "").unwrap();
    assert_eq!(repairs(&c).len(), 1);
    synced(&c, json!({}), later);
    page(&c, later, "").unwrap();
    assert_eq!(client(&c, true, later), ["upsert 30000000"]);
}
