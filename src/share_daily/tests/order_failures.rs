use super::*;
use crate::models::{ShareEditView, ShareManagedGrantAction};
use crate::share_market::handle_control_edit_ack;
use crate::store::AppStore;
use control::QUOTA_NOT_READY;

const KIND: &str = "share_daily_order_failed";

pub(super) fn reopen(c: &Connection) -> Connection {
    let path: String = c
        .query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    Connection::open(path).unwrap()
}

pub(super) fn router(c: &Connection) -> AppStore {
    let mut store = AppStore::new_in_memory_for_tests().unwrap();
    store.conn = std::sync::Arc::new(crate::database_lock::DatabaseLock::new(reopen(c)));
    store
}

// Use the real per-Share dispatch query, revision allocator and retry patch.
async fn dispatch(store: &AppStore, ts: i64) -> Option<ShareEditView> {
    let at = DateTime::from_timestamp_millis(ts).unwrap();
    let events = store.share_market_reconcile_and_dispatch(at).await.unwrap();
    let event = events.first()?;
    assert_eq!(events.len(), 1);
    let edit = crate::store::get_active_share_edit(&*store.conn.lock().await, SHARE)
        .unwrap()
        .unwrap();
    assert_eq!(edit.revision, event.revision);
    Some(edit)
}

fn reply(c: &Connection, edit: &ShareEditView, error: Option<&str>, ts: i64) {
    let status = if error.is_some() {
        "rejected"
    } else {
        "applied"
    };
    let now = time(ts).unwrap();
    atomic(c, |c| {
        c.execute(
            "UPDATE share_edit_requests SET status=?2,error_message=?3,updated_at=?4
                   WHERE id=?1 AND status='pending'",
            params![edit.id, status, error, now],
        )?;
        handle_control_edit_ack(c, &edit.id, status, error, &now)
    })
    .unwrap();
}

pub(super) fn refunded(c: &Connection, id: &str, reason: &str) {
    let failure: String = c.query_row(
        "SELECT failure FROM share_daily_lots WHERE subscription_id=?1 AND status='failed' AND debit_journal_id IS NULL",
        params![id], |r| r.get(0)).unwrap();
    assert_eq!(failure, reason);
    assert_eq!(wallet_of(c, "ann"), (1000 * USD, 0));
    assert_eq!(note_count(c, "ann", "share_daily_failed"), 1);
    assert_eq!(note_count(c, "seller", KIND), 1);
    assert_eq!(sub(c, id).unwrap().end_reason.as_deref(), Some(reason));
    sound(c);
}

#[tokio::test]
async fn a_fresh_edit_after_restart_activates_and_charges_once() {
    let (c, offer) = market();
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    let first = dispatch(&router(&c), T).await.unwrap();
    let at = T + 2_000;
    reply(&c, &first, Some(QUOTA_NOT_READY), at);
    assert_eq!(status(&c, &id), "pending");
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, MONTH));
    assert_eq!(lots(&c, &id)[0].deadline, Some(T + 10 * MINUTE_MS));
    let store = router(&c);
    assert!(dispatch(&store, at + 14_999).await.is_none());
    let next = dispatch(&store, at + 15_000).await.unwrap();
    assert_ne!(next.id, first.id);
    assert!(next.revision > first.revision);
    assert_eq!(json!(next.patch), json!(first.patch));
    reply(&c, &first, Some(QUOTA_NOT_READY), at + 15_001);
    reply(&c, &next, None, at + 16_000);
    reply(&c, &next, None, at + 16_001);
    pass(&c, T + 11 * MINUTE_MS);
    assert_eq!(status(&c, &id), "active");
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
    assert_eq!(note_count(&c, "ann", "share_daily_started"), 1);
    assert_eq!(note_count(&c, "seller", "share_daily_sold"), 1);
    assert_eq!(note_count(&c, "ann", "share_daily_failed"), 0);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    sound(&c);
}

#[tokio::test]
async fn repeated_refusals_release_the_share_three_minutes_after_the_first_reply() {
    let (c, offer) = market();
    let store = router(&c);
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    let at = T + MINUTE_MS;
    let first = dispatch(&store, T).await.unwrap();
    reply(&c, &first, Some(QUOTA_NOT_READY), at);
    buy(&c, &buyer("bob"), &offer, 30, at).unwrap();
    for seconds in [15, 45, 105] {
        let ts = at + seconds * 1000;
        let edit = dispatch(&store, ts).await.unwrap();
        assert_eq!(json!(edit.patch), json!(first.patch));
        reply(&c, &edit, Some(QUOTA_NOT_READY), ts);
    }
    let end = at + 3 * MINUTE_MS;
    assert!(dispatch(&store, end - 1).await.is_none());
    assert_eq!(wallet_of(&c, "ann").1, MONTH);
    let next = dispatch(&router(&c), end).await.unwrap();
    assert_eq!(
        next.patch.managed_grant.as_ref().unwrap().email,
        "bob@example.org"
    );
    refunded(&c, &id, "client_refused");
    reply(&c, &next, None, end + 1);
    assert_eq!(wallet_of(&c, "bob"), (1000 * USD - MONTH, 0));
}

#[tokio::test]
async fn an_unanswered_retry_is_a_refusal_at_either_deadline() {
    for wait in [0, 9 * MINUTE_MS] {
        let (c, offer) = market();
        let store = router(&c);
        let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
        let at = T + wait;
        let first = dispatch(&store, at).await.unwrap();
        reply(&c, &first, Some(QUOTA_NOT_READY), at);
        let retry = dispatch(&store, at + 15_000).await.unwrap();
        let end = (at + 3 * MINUTE_MS).min(T + 10 * MINUTE_MS);
        pass(&c, end - 1);
        assert_eq!(status(&c, &id), "pending");
        pass(&c, end);
        assert_eq!(
            crate::store::get_share_edit_by_id(&c, &retry.id)
                .unwrap()
                .unwrap()
                .status,
            "cancelled"
        );
        reply(&c, &retry, None, end + 1);
        refunded(&c, &id, "client_refused");
    }
}

#[tokio::test]
async fn late_success_before_the_sweep_cannot_capture_a_timed_out_order() {
    let (c, offer) = market();
    let store = router(&c);
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    let first = dispatch(&store, T).await.unwrap();
    reply(&c, &first, Some(QUOTA_NOT_READY), T);
    let retry = dispatch(&store, T + 15_000).await.unwrap();
    reply(&c, &retry, None, T + 3 * MINUTE_MS);
    refunded(&c, &id, "client_refused");
    assert_eq!(client(&c, true, T + 4 * MINUTE_MS), ["revoke"]);
}

#[tokio::test]
async fn a_different_message_and_a_daily_revoke_still_fail_immediately() {
    let (c, offer) = market();
    let store = router(&c);
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    let edit = dispatch(&store, T).await.unwrap();
    reply(&c, &edit, Some(&format!("{QUOTA_NOT_READY} extra")), T);
    refunded(&c, &id, "client_refused");
    let revoke = dispatch(&store, T + 1).await.unwrap();
    assert_eq!(
        revoke.patch.managed_grant.as_ref().unwrap().action,
        ShareManagedGrantAction::Revoke
    );
    reply(&c, &revoke, Some(QUOTA_NOT_READY), T + 2);
    assert_eq!(
        total(
            &c,
            "SELECT COUNT(*) FROM share_control_operations WHERE status='rejected'"
        ),
        2
    );
    assert_eq!(
        total(
            &c,
            "SELECT COUNT(*) FROM share_daily_events WHERE kind='grant_retry'"
        ),
        0
    );
}

#[tokio::test]
async fn removing_the_share_during_a_retry_releases_the_hold_and_fences_late_success() {
    let (c, offer) = market();
    let store = router(&c);
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    let edit = dispatch(&store, T).await.unwrap();
    reply(&c, &edit, Some(QUOTA_NOT_READY), T);
    let retry = dispatch(&store, T + 15_000).await.unwrap();
    atomic(&c, |c| {
        retire_share_tx(c, SHARE, "share_deleted", T + 16_000)
    })
    .unwrap();
    reply(&c, &retry, None, T + 17_000);
    assert!(dispatch(&store, T + 4 * MINUTE_MS).await.is_none());
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(note_count(&c, "seller", KIND), 0);
    assert_eq!(note_count(&c, "ann", "share_daily_started"), 0);
    sound(&c);
}

#[tokio::test]
async fn cancelling_a_paused_renewal_during_retry_does_not_reopen_or_charge_it() {
    let (c, offer) = market();
    user(&c, "cat", T);
    fund(&c, "cat", 11);
    let id = periods::weekly(&c, "cat", &offer, 30);
    let end = (day_of(T) + 7) * DAY_MS;
    pass(&c, end);
    client(&c, true, end);
    fund(&c, "cat", 60);
    let at = end + HOUR_MS;
    pass(&c, at);
    let store = router(&c);
    let first = dispatch(&store, at).await.unwrap();
    reply(&c, &first, Some(QUOTA_NOT_READY), at);
    assert!(wallet_of(&c, "cat").1 > 0);
    let s = sub(&c, &id).unwrap();
    orders::set_next(&c, &buyer("cat"), &id, 0, None, s.revision, at + 1).unwrap();
    pass(&c, at + 4 * MINUTE_MS);
    assert!(
        client(&c, true, at + 5 * MINUTE_MS)
            .iter()
            .all(|action| action == "revoke")
    );
    assert_eq!(wallet_of(&c, "cat"), (71 * USD - MONTH / 30 * 7, 0));
    assert_eq!(sub(&c, &id).unwrap().seq, 1);
    assert_eq!(note_count(&c, "cat", "share_daily_started"), 1);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    sound(&c);
}

fn card(c: &Connection, id: &str, ts: i64) -> Value {
    views::selling_detail(c, &offer(c, id).unwrap(), ts).unwrap()["orderFailure"].clone()
}

#[test]
fn silent_orders_notify_only_the_seller_once_per_share_and_utc_day_across_reopens() {
    let (c, offer) = market();
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    let at = T + 10 * MINUTE_MS;
    pass(&c, at);
    refunded(&c, &id, "client_silent");
    assert_eq!(note_count(&c, "ann", KIND), 0);
    let payload: String = c.query_row(
        "SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1 AND audience='provider'
         AND object_kind='share_daily' AND object_id=?2 AND mandatory=0", params![KIND, SHARE], |r| r.get(0)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&payload).unwrap(),
        json!({
            "role":"provider","shareId":SHARE,"share":SHARE,"amountUnits":units(MONTH),"reason":"client_silent"
        })
    );
    assert_eq!(
        card(&c, &offer, at),
        json!({"atMs":at,"reason":"client_silent","amountUnits":units(MONTH)})
    );
    let restarted = reopen(&c);
    buy(&restarted, &buyer("bob"), &offer, 30, at).unwrap();
    client(&restarted, false, at + 1);
    assert_eq!(note_count(&restarted, "seller", KIND), 1);
    assert_eq!(card(&restarted, &offer, at + 1)["reason"], "client_refused");
    let other = another(&restarted, at + 2);
    buy(&restarted, &buyer("ann"), &other, 30, at + 2).unwrap();
    client(&restarted, false, at + 3);
    assert_eq!(note_count(&restarted, "seller", KIND), 2);
    let midnight = (day_of(T) + 1) * DAY_MS;
    buy(&restarted, &buyer("ann"), &offer, 30, midnight).unwrap();
    client(&restarted, false, midnight);
    assert_eq!(note_count(&restarted, "seller", KIND), 3);
}

#[tokio::test]
async fn trial_retries_expire_without_a_sale_or_a_seller_failure() {
    let (c, offer) = market();
    let id = orders::trial(&c, &buyer("ann"), &offer, T).unwrap();
    let first = dispatch(&router(&c), T).await.unwrap();
    reply(&c, &first, Some(QUOTA_NOT_READY), T);
    assert_eq!(status(&c, &id), "pending");
    pass(&c, T + 3 * MINUTE_MS);
    assert_eq!(
        sub(&c, &id).unwrap().end_reason.as_deref(),
        Some("trial_failed")
    );
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_events WHERE kind='trial_failed' AND detail_json->>'reason'='client_refused'"
        ),
        1
    );
    assert_eq!(note_count(&c, "seller", KIND), 0);
    assert!(card(&c, &offer, T + 3 * MINUTE_MS).is_null());
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
}

#[tokio::test]
async fn expansion_failure_restores_access_and_only_seller_offers_show_the_warning_until_success() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let quote = orders::expansion_quote(&c, &ann, &id, 60, T).unwrap();
    orders::expand(&c, &ann, &id, &quote.id, "expand-order", None, T).unwrap();
    let store = router(&c);
    let edit = dispatch(&store, T).await.unwrap();
    reply(&c, &edit, Some(QUOTA_NOT_READY), T);
    let at = T + 3 * MINUTE_MS;
    let restore = dispatch(&store, at).await.unwrap();
    assert_eq!(note_count(&c, "seller", KIND), 1);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
    assert_eq!(sub(&c, &id).unwrap().current, 30);
    reply(&c, &restore, Some(QUOTA_NOT_READY), at);
    let retry = dispatch(&store, at + 15_000).await.unwrap();
    reply(&c, &retry, None, at + 16_000);
    let now = at + 17_000;
    alive(&c, now);
    let warning = json!({"atMs":at,"reason":"client_refused","amountUnits":units(MONTH)});
    assert_eq!(
        views::selling(&c, "seller", now).unwrap()["items"][0]["orderFailure"],
        warning
    );
    assert_eq!(card(&c, &offer, at + WEEK_MS), warning);
    assert!(card(&c, &offer, at + WEEK_MS + 1).is_null());
    for view in [
        views::catalog(&c, None, 30, None, now).unwrap(),
        views::mine(&c, &ann, now).unwrap(),
        views::buyer_detail(&c, "ann", &id, now).unwrap(),
    ] {
        let text = view.to_string();
        assert!(!text.contains("orderFailure") && !text.contains(QUOTA_NOT_READY));
    }
    subscribed(&c, &buyer("bob"), &offer, 30, now);
    assert!(card(&c, &offer, now).is_null());
    assert_eq!(note_count(&c, "seller", KIND), 1);
    sound(&c);
}

#[test]
fn seller_opt_out_skips_the_outbox_but_keeps_the_listing_warning() {
    let (c, offer) = market();
    c.execute(
        "INSERT INTO market_notification_preferences VALUES('seller',?1,0,?2)",
        params![KIND, time(T).unwrap()],
    )
    .unwrap();
    buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    client(&c, false, T);
    assert_eq!(note_count(&c, "seller", KIND), 0);
    assert_eq!(note_count(&c, "ann", "share_daily_failed"), 1);
    assert_eq!(card(&c, &offer, T)["reason"], "client_refused");
}

#[test]
fn a_healthy_reset_starts_immediately_and_an_outage_after_dispatch_does_not_extend_confirmation() {
    let (c, offer) = market();
    let who = buyer("ann");
    let q = orders::quote(&c, &who, &offer, 30, 30, true, T).unwrap();
    let id = atomic(&c, |c| orders::purchase(c, &who, &q.id, "healthy-reset", T)).unwrap();
    let start = (day_of(T) + 1) * DAY_MS;
    let timeout = start + orders::CONFIRM_MS;
    pass(&c, start);
    assert_eq!(
        code(atomic(&c, |c| starts::cancel(c, &who, &id, start))),
        "DAILY_NOT_WAITING"
    );
    assert_eq!(open_lot(&c, &id).unwrap().unwrap().deadline, Some(timeout));
    for ts in [start + 1, timeout] {
        outage::judge_for_test(&c, SHARE, Some(outage::OFFLINE), None, 0, ts);
        worker::sweep_for_test(&c, ts);
    }
    assert_eq!(note_count(&c, "ann", "share_daily_paused"), 0);
    assert_eq!(note_count(&c, "seller", "share_daily_order_waiting"), 0);
    refunded(&c, &id, "client_silent");
}
