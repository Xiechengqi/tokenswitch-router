use super::*;

const AT: i64 = 1_800_000_000_000;

fn snapshot(owners: &[&str]) -> Snapshot {
    Snapshot {
        last_seen_ms: AT - 10_000,
        recovery: None,
        online: owners
            .iter()
            .enumerate()
            .map(|(i, owner)| (i.to_string(), Some(owner.to_string())))
            .collect(),
    }
}

fn offline(client: usize, begin: i64, end: i64) -> Outage {
    Outage {
        share: format!("share-{client}"),
        client: client.to_string(),
        seller: client.to_string(),
        reason: outage::OFFLINE.into(),
        span: Span {
            from: AT + begin * 1000,
            to: Some(AT + end * 1000),
        },
    }
}

#[test]
fn december_starts_count_clients_not_shares() {
    // UTC start, Shares, Clients, range of start offsets and lengths (seconds).
    for (date, shares, clients, first, last, shortest, longest, expected) in [
        ("12-29 04:30:46", 13, 2, 63, 83, 60, 80, 13),
        ("12-29 05:32:08", 14, 2, 125, 125, 40, 100, 14),
        ("12-28 12:35:52", 12, 1, 80, 80, 835, 1019, 0),
        ("12-27 20:06:53", 1, 1, 223, 223, 27 * 3600, 27 * 3600, 0),
        ("12-28 09:52:42", 1, 1, 173, 173, 220, 220, 0),
    ] {
        let outages = (0..shares)
            .map(|i| {
                let (from, duration) = if i % 2 == 0 {
                    (first, shortest)
                } else {
                    (last, longest)
                };
                let mut o = offline(i % clients, from, from + duration);
                o.share = format!("share-{i}");
                o
            })
            .collect();
        assert_eq!(
            affected(&snapshot(&["0", "1"]), AT, outages).len(),
            expected,
            "{date}"
        );
    }
}

#[test]
fn only_recovered_offline_intervals_on_independent_online_clients_count() {
    let online = snapshot(&["0", "1", "2", "3"]);
    let pair = || vec![offline(0, -30, 300), offline(1, 180, 300)];
    assert_eq!(affected(&online, AT, pair()).len(), 2);
    assert!(affected(&snapshot(&["0", "1", "2", "3", "4"]), AT, pair()).is_empty());
    assert!(affected(&snapshot(&["0"]), AT, pair()).is_empty());
    let mut same_seller = pair();
    same_seller[1].seller = "0".into();
    assert!(affected(&snapshot(&["0", "0"]), AT, same_seller).is_empty());
    let mut open = offline(2, 60, 300);
    open.span.to = None;
    for excluded in [
        open,
        offline(2, -31, 60),
        offline(2, -10, -1),
        offline(2, 181, 300),
        offline(2, 60, 301),
        offline(4, 60, 90),
    ] {
        let mut outages = pair();
        outages.push(excluded);
        assert_eq!(affected(&online, AT, outages).len(), 2);
    }
    let mut outages = pair();
    for reason in [
        "authentication_failed",
        "quota_blocked",
        "model_unavailable",
        "requests_failing",
    ] {
        outages.push(Outage {
            reason: reason.into(),
            ..offline(2, 60, 90)
        });
    }
    assert_eq!(affected(&online, AT, outages).len(), 2);
}

#[test]
fn later_workers_finish_pending_starts_once_from_the_original_watch() {
    let c = crate::test_support::database().unwrap();
    let seen = AT - 180_000;
    for (share, age) in [("a", 0), ("b", 120_000), ("old", 120_001), ("down", 0)] {
        crate::market_provider_rank::tests::daily_listing(&c, &format!("seller-{share}"), share);
        c.execute(
            "INSERT INTO share_daily_watch VALUES(?1,?2)",
            params![share, seen - age],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO share_daily_outages VALUES('down',?1,NULL,'share_offline')",
        params![seen - 21_000],
    )
    .unwrap();
    let mut first = Tracker::new(AT);
    c.pragma_update(None, "query_only", "ON").unwrap();
    assert!(first.before_evaluation(&c, AT + 59_999).is_err());
    let mut hopeless = Tracker::new(AT);
    assert!(hopeless.before_evaluation(&c, AT + 60_000).is_ok());
    c.pragma_update(None, "query_only", "OFF").unwrap();
    first.before_evaluation(&c, AT).unwrap();
    for share in ["a", "b", "old", "down"] {
        outage::judge_for_test(&c, share, None, None, 0, AT);
        c.execute(
            "INSERT INTO share_daily_outages VALUES(?1,?2,?3,'share_offline')",
            params![share, AT + 180_000, AT + 300_000],
        )
        .unwrap();
    }
    first.after_evaluation(&c, AT).unwrap();
    let count = |kind| {
        c.query_row(
            "SELECT count(*) FROM share_daily_events WHERE subject='router' AND kind=?1",
            params![kind],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    Tracker::new(AT + 59_999)
        .before_evaluation(&c, AT + 59_999)
        .unwrap();
    assert_eq!(count("router_started"), 1);
    let mut later = Tracker::new(AT + 60_000);
    later.before_evaluation(&c, AT + 60_000).unwrap();
    later.before_evaluation(&c, AT + 60_000).unwrap();
    assert_eq!(count("router_started"), 2);
    later.after_evaluation(&c, AT + 299_999).unwrap();
    assert_eq!(count("router_start_checked"), 0);
    later.after_evaluation(&c, AT + 300_000).unwrap();
    assert_eq!(count("router_start_checked"), 1);
    let changed = rows(
        &c,
        "SELECT share_id FROM share_daily_outages WHERE reason=?1 ORDER BY share_id",
        params![outage::ROUTER_RESTART],
        |r| r.get::<_, String>(0),
    )
    .unwrap();
    assert_eq!(changed, ["a", "b"]);
    // The first marker keeps even a new process from replaying this decision.
    let mut last = Tracker::new(AT + 110_000);
    last.before_evaluation(&c, AT + 110_000).unwrap();
    last.after_evaluation(&c, AT + 360_000).unwrap();
    last.after_evaluation(&c, AT + 500_000).unwrap();
    assert_eq!(count("router_start_checked"), 2);
    event(
        &c,
        ROUTER,
        ROUTER,
        "router_started",
        json!({}),
        AT + 600_000,
    )
    .unwrap();
    Tracker::new(AT + 600_000)
        .after_evaluation(&c, AT + 900_000)
        .unwrap();
    assert_eq!(count("router_start_checked"), 3);
}

#[test]
fn an_outage_from_before_the_start_still_needs_a_region_wide_restart() {
    let mut before = snapshot(&["0", "1"]);
    before.recovery = Some(Recovery::fixture("share-0", "zero"));
    let shares = |outages| {
        affected(&before, AT, outages)
            .into_iter()
            .map(|o| o.share)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shares(vec![offline(0, 0, 40), offline(1, -5, 40)]),
        ["share-0", "share-1"]
    );
    assert!(shares(vec![offline(1, -5, 40)]).is_empty());
}
