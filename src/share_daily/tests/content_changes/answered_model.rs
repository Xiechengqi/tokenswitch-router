use super::*;
use crate::store::{tests::test_share_request_log_entry, upsert_share_request_log_tx};

const SENT: &str = "gpt-6.3-astra";
const REPORTED: &str = "gpt-5.4-mini";

fn setup() -> (Connection, String) {
    let (c, o) = market();
    fixed(&c, SENT);
    prices(&c);
    (c, o)
}

fn prices(c: &Connection) {
    for key in [SENT, REPORTED, "gpt-5"] {
        c.execute(
            "INSERT OR REPLACE INTO model_price_aliases VALUES(?1,'exact',?1,0,'admin',1)",
            params![key],
        )
        .unwrap();
    }
}

fn report_log(c: &Connection, share: &str, id: &str, ts: i64) {
    let mut log = test_share_request_log_entry(id, share, ts / 1000);
    log.started_at_ms = Some(ts);
    log.user_email = Some(buyer("ann").email);
    log.actual_model = SENT.into();
    log.reported_model = Some(REPORTED.into());
    log.is_health_check = id == "probe";
    upsert_share_request_log_tx(c, "client-a", log).unwrap();
}

fn five(c: &Connection, share: &str, ts: i64) {
    for n in 0..5 {
        report_log(c, share, &format!("different-{n}"), ts);
    }
}

fn count(c: &Connection) -> i64 {
    total(c, "SELECT count(*) FROM share_daily_answers")
}

#[test]
fn only_this_buyers_successes_count_and_only_this_buyer_sees_each_answer() {
    let (c, o) = setup();
    let id = subscribed(&c, &buyer("ann"), &o, 30, T);
    let bob = subscribed(&c, &buyer("bob"), &o, 30, T);
    for n in 0..4 {
        report_log(&c, SHARE, &format!("different-{n}"), T);
    }
    for _ in 0..2 {
        report_log(&c, SHARE, "different-0", T);
    }
    assert_eq!(count(&c), 4);
    check(&c, T);
    assert_eq!(note_count(&c, "seller", NOTICE), 0);
    let requests = |who: &str, id: &str| {
        breakdown::Day::read(&c, Some(who), id, day_of(T), T, 30)
            .unwrap()
            .view(&c, |_, _| None)
            .unwrap()["requests"]["latest"]
            .clone()
    };
    assert_eq!(requests("ann", &id)[0]["reportedModel"], REPORTED);
    assert_eq!(requests("bob", &bob), json!([]));
    for n in 0..97 {
        day_usage::log(&c, &format!("same-{n}"), T, SENT, 1);
    }
    report_log(&c, SHARE, "different-4", T);
    check(&c, T);
    assert_eq!(note_count(&c, "seller", NOTICE), 0, "5/102");
    c.execute_batch(
        "UPDATE share_request_logs SET status_code=500 WHERE request_id='same-0';
        UPDATE share_request_logs SET user_email='bob@example.org' WHERE request_id='same-1';",
    )
    .unwrap();
    check(&c, T);
    assert_eq!(note_count(&c, "seller", NOTICE), 1, "5/100");
    let seller = payload(&c, "seller", NOTICE);
    assert_eq!(
        seller["changes"][0],
        json!({"kind":"answered","before":SENT,"after":REPORTED,"count":5})
    );
    let shop = |ts| views::catalog(&c.page(), None, 30, None, ts).unwrap()["items"][0].clone();
    assert_eq!(shop(T)["answered"], true);
    assert!(!shop(T).to_string().contains("ann@example"));
    assert_eq!(
        content_notices::impact(&c, &offer(&c, &o).unwrap(), T).unwrap()["buyers"],
        1
    );
    check(&c, T + WAIT - 1);
    assert!(!exit(&c, &id, T + WAIT - 1).allowed());
    assert_eq!(note_count(&c, "ann", NOTICE), 0);
    check(&c, T + WAIT);
    assert_eq!(exit(&c, &id, T + WAIT).breach, Some("answered"));
    assert_eq!(note_count(&c, "ann", NOTICE), 1);
    assert_eq!(note_count(&c, "bob", NOTICE), 0);
    assert!(!exit(&c, &bob, T + WAIT).allowed());
    let notice = payload(&c, "ann", NOTICE);
    assert!(current_tx(&c, "ann", &notice, T + WAIT).unwrap());
    assert!(!current_tx(&c, "bob", &notice, T + WAIT).unwrap());
    check(&c, T + WEEK_MS);
    assert!(!exit(&c, &id, T + WEEK_MS).allowed());
    assert!(shop(T + WEEK_MS).get("answered").is_none());
    assert!(!current_tx(&c, "ann", &notice, T + WEEK_MS).unwrap());
    answered::expire(&c, T + 30 * DAY_MS + 1).unwrap();
    assert_eq!(count(&c), 0);
}

#[test]
fn same_refund_and_ledger_as_a_downtime_exit() {
    let at = (day_of(T) + 5) * DAY_MS;
    let leave = |outage| {
        let (c, o) = setup();
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &o, 30, T);
        if outage {
            down(&c, at - EXIT_MS, None);
        } else {
            five(&c, SHARE, at - WAIT);
            check(&c, at - WAIT);
            check(&c, at);
        }
        atomic(&c, |c| settle::exit(c, &ann, &id, at)).unwrap();
        sound(&c);
        let shown = views::catalog(&c.page(), None, 30, None, at).unwrap()["items"][0].clone();
        assert_eq!(shown["answered"] == true, !outage);
        wallet_of(&c, "ann")
    };
    assert_eq!(leave(false), leave(true));
}

#[test]
fn whole_rentals_also_wait_thirty_minutes() {
    let (c, _, id) = whole_share::rented();
    prices(&c);
    five(&c, "pro", T);
    for ts in [T, T + WAIT - 1, T + WAIT] {
        alive(&c, ts);
        scan(&c, "pro", ts).unwrap();
        assert_eq!(exit(&c, &id, ts).allowed(), ts == T + WAIT);
    }
}

#[test]
fn trials_do_not_count() {
    let (c, o) = setup();
    orders::trial(&c, &buyer("ann"), &o, T).unwrap();
    client(&c, true, T);
    five(&c, SHARE, T);
    assert_eq!(count(&c), 0);
}

#[test]
fn free_use_before_purchase_does_not_count() {
    let (c, o) = setup();
    subscribed(&c, &buyer("ann"), &o, 30, T);
    five(&c, SHARE, T - 1);
    assert_eq!(count(&c), 0);
}

#[test]
fn probes_do_not_count() {
    let (c, o) = setup();
    subscribed(&c, &buyer("ann"), &o, 30, T);
    report_log(&c, SHARE, "probe", T);
    assert_eq!(count(&c), 0);
}

#[test]
fn neither_token_orders_nor_their_attempts_count() {
    let (c, o) = setup();
    subscribed(&c, &buyer("ann"), &o, 30, T);
    day_usage::token_order(&c);
    for id in ["order", "attempt"] {
        day_usage::log(&c, id, T, SENT, 1);
        let mut log = test_share_request_log_entry(id, SHARE, T / 1000);
        log.actual_model = SENT.into();
        answered::record(&c, &log, REPORTED).unwrap();
    }
    assert_eq!(count(&c), 0);
}

#[test]
fn answered_renewal_requires_consent_but_more_of_the_same_pair_keeps_it() {
    for accept in [false, true] {
        let (c, o) = setup();
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &o, 30, T);
        let end = (day_of(T) + 30) * DAY_MS;
        let lock = end - renewal::LOCK_MS;
        five(&c, SHARE, lock - WAIT);
        check(&c, lock - WAIT);
        check(&c, lock);
        renewal::lock_price(&c, &id, lock).unwrap();
        let p = payload(&c, "ann", "share_daily_renewal");
        assert_eq!(p["confirm"], true);
        if accept {
            let changes: Vec<content::Change> =
                serde_json::from_value(p["changes"].clone()).unwrap();
            orders::confirm_renewal(&c, &ann, &id, 50, &changes, None, lock).unwrap();
            report_log(&c, SHARE, "more", lock + 1);
        }
        alive(&c, end);
        renewal::turn(&c, &id, end).unwrap();
        let s = sub(&c, &id).unwrap();
        if accept {
            assert_eq!(s.seq, 2);
        } else {
            assert_eq!(s.end_reason.as_deref(), Some("content_not_confirmed"));
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH);
        }
    }
}

#[test]
fn answered_queries_are_indexed_and_check_the_accepted_revision() {
    let (mut c, o) = setup();
    subscribed(&c, &buyer("ann"), &o, 30, T);
    five(&c, SHARE, T);
    let lot: String = c
        .query_row(
            "SELECT id FROM share_daily_lots WHERE kind='base'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    c.record_request_sql();
    let mut log = test_share_request_log_entry("different-0", SHARE, T / 1000);
    log.actual_model.clear();
    log.request_model = SENT.into();
    answered::record(&c, &log, REPORTED).unwrap();
    let count = |c: &Connection| {
        let changes = answered::changes(c, SHARE, T).unwrap();
        assert_eq!(changes.len(), 1);
        changes[0].1.count
    };
    assert_eq!(count(&c), Some(5));
    // A resume sells a new period while the paused one is still on the books.
    c.execute(
        "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,period_seq,kind,daily_usd,
           rate_milli,first_day,days,amount_units,commission_bps,commission_version,request_key,debit_journal_id,status,applied_ms,created_ms,updated_ms)
         SELECT 'resumed',subscription_id,buyer_user_id,provider_user_id,period_seq+1,kind,daily_usd,
           rate_milli,first_day,days,amount_units,commission_bps,commission_version,'resumed',debit_journal_id,status,applied_ms,created_ms,updated_ms
         FROM share_daily_lots WHERE id=?1",
        params![lot],
    )
    .unwrap();
    assert_eq!(count(&c), Some(5));
    answered::expire(&c, T).unwrap();
    c.assert_request_plans(&[
        "INSERT INTO share_daily_answers",
        "client_first_call",
        "DELETE FROM share_daily_answers",
    ]);
    c.execute(
        "UPDATE share_request_logs SET usage_revision=1 WHERE request_id='different-0'",
        [],
    )
    .unwrap();
    assert!(answered::changes(&c, SHARE, T).unwrap().is_empty());
}
