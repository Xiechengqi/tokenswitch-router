use super::*;

const START: i64 = 1_767_225_600; // 2026-01-01 UTC

fn fixture() -> Connection {
    let c = crate::test_support::database().unwrap();
    crate::test_support::online_listing(&c, "host", "seller", "seller@example.org");
    crate::test_support::online_lease(
        &c,
        "lease",
        "host",
        "seller",
        "buyer",
        "2026-01-01T00:00:00Z",
    );
    c.execute("UPDATE online_client_quotes SET idle_release=1", [])
        .unwrap();
    c
}

fn log(c: &Connection, share: &str, code: i64, health: bool, at: i64) {
    c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,
        provider_id,provider_name,app_type,model,request_model,user_email,status_code,is_health_check,
        created_at,latency_ms,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,is_streaming)
        VALUES(?1,'host',?2,'test','p','test','codex','m','m','third@example.org',?3,?4,?5,1,0,0,0,0,0)",
        params![Uuid::new_v4().to_string(), share,code,health,at]).unwrap();
}

#[test]
fn use_is_scoped_to_tenant_and_successful_bound_non_probe_calls() {
    let c = fixture();
    assert!(!touch_tx(&c, "lease", "seller", START + 15).unwrap());
    assert!(touch_tx(&c, "lease", "buyer", START + 10).unwrap());
    touch_tx(&c, "lease", "buyer", START + 1).unwrap();
    assert_eq!(activity_tx(&c, "lease").unwrap().last, Some(START + 10));
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES ('one','lease'),('two','lease')",
        [],
    )
    .unwrap();
    log(&c, "other", 200, false, START + 60);
    log(&c, "one", 200, true, START + 50);
    log(&c, "one", 403, false, START + 40);
    log(&c, "one", 201, false, START + 20);
    log(&c, "two", 204, false, START + 30);
    let a = activity_tx(&c, "lease").unwrap();
    assert!(a.shared);
    assert_eq!(a.last, Some(START + 30));
    c.execute("UPDATE online_client_quotes SET idle_release=0", [])
        .unwrap();
    assert!(!touch_tx(&c, "lease", "buyer", START + 80).unwrap());
}

fn public_ok(c: &Connection, at: i64) {
    c.execute("INSERT INTO installation_health_checks(installation_id,checked_at,is_healthy,status,reason)
        VALUES('host',?1,1,'healthy','probe_succeeded')",params![at]).unwrap();
}
fn healthy(c: &Connection, from: i64, to: i64) {
    public_ok(c, to);
    c.execute("WITH RECURSIVE slots(at) AS (SELECT ?1 UNION ALL SELECT at+300 FROM slots WHERE at+300<=?2)
        INSERT OR REPLACE INTO online_client_probes SELECT 'host','lease',at/300,at,1,'seller' FROM slots",
        params![from,to]).unwrap();
    c.execute(
        "UPDATE online_client_listings SET healthy=1,observed_at=?1",
        params![to],
    )
    .unwrap();
    c.execute("INSERT OR IGNORE INTO public_hosts(label,route_id,subject_id,installation_id,target_lane_id,kind,lifecycle,revision,created_at,updated_at)
        VALUES('lease','lease:lease','lease','host','client:host','client','active',1,'now','now')",[]).unwrap();
}
fn scan(c: &Connection, at: i64) {
    scan_tx(c, at, &["host".into()]).unwrap();
}
fn pending(c: &Connection) -> Option<i64> {
    c.query_row("SELECT CASE WHEN reclaim_cancelled_at IS NULL THEN reclaim_effective_at END FROM online_client_leases",[],|r|r.get(0)).unwrap()
}
fn execute(c: &Connection, now: i64) -> bool {
    let tx = c.transaction().unwrap();
    let result = reconcile::lease_cycle_with_routes_tx(&tx, now, &["host".into()]).unwrap();
    tx.commit().unwrap();
    result
}

#[test]
fn two_days_warn_once_then_keep_or_open_restarts_the_clock() {
    let c = fixture();
    let at = START + 2 * DAY;
    healthy(&c, START, at);
    scan(&c, at);
    scan(&c, at);
    assert_eq!(pending(&c), Some(at + DAY));
    assert!(keep_tx(&c, "lease", "seller", at).is_err());
    keep_tx(&c, "lease", "buyer", at).unwrap();
    assert_eq!(pending(&c), None);
    healthy(&c, at, at + 2 * DAY);
    scan(&c, at + 2 * DAY);
    assert_eq!(pending(&c), Some(at + 3 * DAY));
    touch_tx(&c, "lease", "buyer", at + 2 * DAY + 1).unwrap();
    assert_eq!(pending(&c), None);
    assert_eq!(c.query_row("SELECT count(*) FROM market_notification_outbox WHERE event_kind='client_lease_expiring'",[],|r|r.get::<_,i64>(0)).unwrap(),2);
}

#[test]
fn only_available_time_counts_before_and_after_notice() {
    let c = fixture();
    healthy(&c, START, START + DAY);
    c.execute(
        "UPDATE online_client_probes SET healthy=0 WHERE checked_at=?1",
        params![START + DAY],
    )
    .unwrap();
    let at = START + 4 * DAY;
    healthy(&c, START + 3 * DAY, at);
    c.execute("INSERT INTO online_client_events(lease_id,event_key,kind,recorded_at) VALUES ('lease','entry_down:'||(?1/300),'entry_down',?1)",params![START]).unwrap();
    scan(&c, at);
    assert_eq!(pending(&c), None);
    let at = at + 300;
    healthy(&c, at, at);
    scan(&c, at);
    assert_eq!(pending(&c), Some(at + DAY));
    let mut buyer = json!({});
    attach_tx(&c, "lease", at, &mut buyer);
    assert_eq!(buyer["idle"]["elapsedDays"], 2);
    sent(&c);
    let due = at + DAY;
    healthy(&c, at, due);
    c.execute(
        "UPDATE online_client_probes SET healthy=0 WHERE checked_at=?1",
        params![due - 600],
    )
    .unwrap();
    assert!(!execute(&c, due));
    assert_eq!(pending(&c), Some(due + 300));
    public_ok(&c, due + 300);
    assert!(!execute(&c, due + 300)); // No fresh receipt at the new deadline.
    healthy(&c, due + 300, due + 300);
    assert!(execute(&c, due + 300));
    assert!(c.query_row("SELECT state='ending' AND reclaim_deny_buyer=0 AND reclaim_unlist_after=0 FROM online_client_leases",[],|r|r.get::<_,bool>(0)).unwrap());
    assert_eq!(
        c.query_row("SELECT reason FROM client_market_terminations", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "idle"
    );
}

#[test]
fn third_party_use_committed_at_the_deadline_beats_the_fence() {
    let c = fixture();
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES ('one','lease')",
        [],
    )
    .unwrap();
    let at = START + 6 * DAY;
    healthy(&c, START, START + 2 * DAY);
    scan(&c, START + 2 * DAY);
    assert_eq!(pending(&c), None);
    healthy(&c, START + 2 * DAY, at);
    scan(&c, at);
    assert_eq!(pending(&c), Some(at + DAY));
    healthy(&c, at, at + DAY);
    sent(&c);
    // No intervening prune. The writer must see the request on its last read.
    log(&c, "one", 200, false, at + DAY);
    assert!(!execute(&c, at + DAY));
    assert_eq!(pending(&c), None);
    assert_eq!(activity_tx(&c, "lease").unwrap().last, Some(at + DAY));
}

#[test]
fn missing_evidence_disconnected_and_unreadable_usage_never_execute() {
    let c = fixture();
    let at = START + 2 * DAY;
    healthy(&c, START, at);
    scan(&c, at);
    healthy(&c, at, at + DAY);
    sent(&c);
    let due = at + DAY;
    assert!(!reconcile::lease_cycle_with_routes_tx(&c, due, &[]).unwrap());
    let after_disconnect = pending(&c).unwrap();
    assert!(after_disconnect > due);
    healthy(&c, due, after_disconnect);
    c.execute("UPDATE online_client_listings SET healthy=0", [])
        .unwrap();
    assert!(!execute(&c, after_disconnect));
    let retry = pending(&c).unwrap();
    assert!(retry > after_disconnect);
    healthy(&c, after_disconnect, retry);
    c.execute_batch("CREATE TEMP VIEW share_request_logs AS SELECT * FROM missing_usage;")
        .unwrap();
    assert!(!execute(&c, retry));
    assert!(
        c.query_row(
            "SELECT state='active' AND cutoff_at IS NULL FROM online_client_leases",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}

#[test]
fn missing_or_unconfirmed_public_entry_never_schedules_or_cleans() {
    let c = fixture();
    let at = START + 2 * DAY;
    healthy(&c, START, at);
    c.execute("DELETE FROM installation_health_checks", [])
        .unwrap();
    scan(&c, at);
    assert_eq!(pending(&c), None);
    public_ok(&c, at);
    scan(&c, at);
    assert_eq!(pending(&c), Some(at + DAY));
    sent(&c);
    healthy(&c, at, at + DAY);
    c.execute(
        "UPDATE installation_health_checks SET status='unknown',reason='probe_busy'",
        [],
    )
    .unwrap();
    assert!(!execute(&c, at + DAY));
    assert!(pending(&c).unwrap() > at + DAY);
}

#[test]
fn manual_notice_self_paid_and_legacy_are_untouched() {
    for change in [
        "UPDATE online_client_quotes SET idle_release=0",
        "UPDATE online_client_quotes SET idle_release=0,cycle_price_minor=100",
        "UPDATE online_client_leases SET seller_id=buyer_id",
        "UPDATE online_client_leases SET reclaim_mode='notice',reclaim_reason='need_machine',reclaim_requested_at=1,reclaim_effective_at=2",
    ] {
        let c = fixture();
        c.execute(change, []).unwrap();
        healthy(&c, START, START + 2 * DAY);
        scan(&c, START + 2 * DAY);
        assert!(pending(&c).is_none_or(|t| t == 2));
    }
}

fn unused(c: &Connection, now: i64) -> Reply {
    let v = serde_json::from_value(json!({"reason":"idle","mode":"immediate"})).unwrap();
    seller::schedule_tx(c, "lease", "seller", &v, now)
}

#[test]
fn unused_button_is_rechecked_after_the_seller_opens_the_dialog() {
    for event in [
        "INSERT INTO client_rental_onboarding VALUES ('lease','provider',1)",
        "INSERT INTO online_client_share_bindings VALUES ('one','lease')",
        "INSERT INTO client_rental_onboarding VALUES ('lease','called',1)",
        "UPDATE online_client_quotes SET idle_release=0",
    ] {
        let c = fixture();
        assert!(unused(&c, START + DAY - 1).is_err());
        c.execute(event, []).unwrap();
        assert!(unused(&c, START + DAY).is_err());
        assert_eq!(pending(&c), None);
    }
    let c = fixture();
    let _ = unused(&c, START + DAY).unwrap();
    assert!(c.query_row("SELECT reclaim_deny_buyer=0 AND reclaim_unlist_after=0 AND state='ending' FROM online_client_leases",[],|r|r.get::<_,bool>(0)).unwrap());
}

#[test]
fn manual_notice_replaces_idle_and_is_not_cancelled_by_use() {
    let c = fixture();
    let at = START + 2 * DAY;
    healthy(&c, START, at);
    scan(&c, at);
    let v = serde_json::from_value(json!({"reason":"need_machine","mode":"notice"})).unwrap();
    let _ = seller::schedule_tx(&c, "lease", "seller", &v, at + 10).unwrap();
    touch_tx(&c, "lease", "buyer", at + 20).unwrap();
    assert_eq!(pending(&c), Some(at + 10 + DAY));
    assert!(keep_tx(&c, "lease", "buyer", at + 20).is_err());
    assert!(execute(&c, at + 10 + DAY));
}

fn email(c: &Connection, status: &str) {
    let inserted = c.execute("INSERT INTO market_notification_deliveries
        (id,event_id,recipient_user_id,channel,purpose,semantic_key,status,envelope_json,idempotency_key,next_attempt_at,created_at,sent_at)
        SELECT id,id,recipient_user_id,'email',event_kind,dedupe_key,?1,'{}',id,created_at,created_at,
               CASE WHEN ?1='sent' THEN created_at END
        FROM market_notification_outbox WHERE event_kind='client_lease_expiring'",params![status]).unwrap();
    assert_eq!(inserted, 1);
}

fn sent(c: &Connection) {
    email(c, "sent");
}

fn warned() -> (Connection, i64) {
    let c = fixture();
    let at = START + 2 * DAY;
    healthy(&c, START, at);
    scan(&c, at);
    assert_eq!(pending(&c), Some(at + DAY));
    (c, at)
}

#[test]
fn only_current_notices_are_sent_and_unconfirmed_mail_cannot_delete_data() {
    let (c, at) = warned();
    assert_eq!(expiry::queue_tx(&c, at, None).unwrap(), 0);
    let payload = json!({"notificationObjectId":"lease","leaseId":"lease","term":"idle","scheduledAt":at,"endsAt":at+DAY});
    assert!(expiry::current_tx(&c, at, "buyer", &payload).unwrap());
    email(&c, "queued");
    healthy(&c, at, at + DAY);
    assert!(!execute(&c, at + DAY));
    keep_tx(&c, "lease", "buyer", at + DAY).unwrap();
    assert!(!expiry::current_tx(&c, at + 1, "buyer", &payload).unwrap());
}

#[test]
fn late_delivery_gets_a_full_day_even_if_it_ends_after_the_email_retry_window() {
    let (c, at) = warned();
    email(&c, "queued");
    healthy(&c, at, at + DAY);
    assert!(!execute(&c, at + DAY));
    let sent_at = at + 2 * DAY + 3600;
    c.execute(
        "UPDATE market_notification_deliveries SET status='sent',sent_at=datetime(?1,'unixepoch')",
        params![sent_at],
    )
    .unwrap();
    healthy(&c, at + DAY, at + 3 * DAY);
    assert!(!execute(&c, at + 3 * DAY));
    assert_eq!(pending(&c), Some(sent_at + DAY));
    healthy(&c, at + 3 * DAY, sent_at + DAY);
    assert!(execute(&c, sent_at + DAY));
}

#[test]
fn failed_email_falls_back_to_the_in_app_notice_at_72_hours() {
    let (c, at) = warned();
    email(&c, "failed");
    healthy(&c, at, at + DAY);
    assert!(!execute(&c, at + DAY));
    let due = at + 3 * DAY;
    healthy(&c, at + DAY, due - 1);
    assert!(!execute(&c, due - 1));
    healthy(&c, due, due);
    assert!(execute(&c, due));
}

#[test]
fn without_email_delivery_the_day_starts_when_the_in_app_notice_is_written() {
    let (c, at) = warned();
    let posted = at + 3600;
    c.execute(
        "UPDATE market_notification_outbox SET created_at=datetime(?1,'unixepoch')
         WHERE event_kind='client_lease_expiring'",
        params![posted],
    )
    .unwrap();
    healthy(&c, at, at + DAY);
    assert!(!execute(&c, at + DAY));
    assert_eq!(pending(&c), Some(posted + DAY));
    healthy(&c, at + DAY, posted + DAY);
    assert!(execute(&c, posted + DAY));
}

#[test]
fn missing_in_app_notice_blocks_release_even_after_72_hours() {
    let (c, at) = warned();
    assert_eq!(
        c.execute(
            "DELETE FROM market_notification_outbox WHERE event_kind='client_lease_expiring'",
            [],
        )
        .unwrap(),
        1
    );
    let now = at + 3 * DAY;
    healthy(&c, at, now);
    assert!(!execute(&c, now));
    assert!(pending(&c).unwrap() > now);
}

#[test]
fn tenant_and_seller_receive_whole_days_without_activity_details() {
    let c = fixture();
    let now = stamp();
    let start = (now / 300) * 300 - 2 * DAY;
    c.execute(
        "UPDATE online_client_leases SET created_at=?1,activated_at=?1,grant_until=?2",
        params![start, now + DAY * 30],
    )
    .unwrap();
    healthy(&c, start, now);
    let config = crate::store::tests::test_config("idle-view");
    let leases = buyer_leases(
        &c,
        &config,
        "buyer",
        &LeaseListQuery {
            current: true,
            focus: None,
            lease_id: None,
        },
    )
    .unwrap();
    assert_eq!(leases[0]["idle"]["days"], 3);
    let items = seller_items(
        &c,
        &SellerInventoryScope {
            seller_id: "seller",
            ..Default::default()
        },
        -1,
        0,
    )
    .unwrap();
    let seller = json!(items[0]);
    assert_eq!(seller["idle"]["canReclaimUnused"], true);
    assert_eq!(seller["idle"]["elapsedDays"], 2);
    assert!(seller["idle"].get("days").is_none());
    assert!(seller["idle"].get("lastUsedAt").is_none());
    assert!(seller["idle"].get("shared").is_none());
    assert!(seller["idle"].get("account").is_none());
}

#[tokio::test]
async fn running_share_request_holds_the_fence_before_its_log_exists() {
    let c = fixture();
    let at = START + 6 * DAY;
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES ('one','lease')",
        [],
    )
    .unwrap();
    healthy(&c, START, at);
    scan(&c, at);
    sent(&c);
    let due = at + DAY;
    healthy(&c, at, due);
    let proxy = crate::proxy::ProxyRegistry::default();
    proxy.set_share_inflight_for_test("one", 1).await;
    let busy = proxy.inflight_by_share().await;
    let tx = c
        .transaction_with_behavior(crate::db::TransactionBehavior::Immediate)
        .unwrap();
    defer_busy_tx(&tx, due, &busy).unwrap();
    assert!(!reconcile::lease_cycle_with_routes_tx(&tx, due, &["host".into()]).unwrap());
    tx.commit().unwrap();
    log(&c, "one", 200, false, due);
    scan(&c, due);
    assert_eq!(pending(&c), None);
}

#[test]
fn observed_accounts_count_once_and_moving_workspaces_are_protected() {
    let c = fixture();
    observe_account_tx(&c, "lease", "buyer", START + 1).unwrap();
    observe_account_tx(&c, "lease", "buyer", START + 100).unwrap();
    assert_eq!(activity_tx(&c, "lease").unwrap().last, Some(START + 1));
    assert!(unused(&c, START + DAY).is_err());
    c.execute("INSERT INTO online_client_moves(id,buyer_id,new_lease_id,from_backup,state,created_at,next_attempt)
        VALUES('m','buyer','lease',1,'importing',1,1)",[]).unwrap();
    healthy(&c, START, START + 3 * DAY);
    scan(&c, START + 3 * DAY);
    assert_eq!(pending(&c), None);
    let finished = START + 3 * DAY;
    c.execute(
        "UPDATE online_client_moves SET state='completed',finished_at=?1",
        params![finished],
    )
    .unwrap();
    scan(&c, finished);
    assert_eq!(pending(&c), None);
    assert_eq!(activity_tx(&c, "lease").unwrap().last, Some(finished));
}

#[test]
fn successful_daily_calls_never_enter_notice() {
    let c = fixture();
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES ('one','lease')",
        [],
    )
    .unwrap();
    for day in 1..=10 {
        let at = START + day * DAY;
        healthy(&c, at - DAY, at);
        log(&c, "one", 200, false, at - 10);
        scan(&c, at);
        assert_eq!(pending(&c), None);
    }
}

#[test]
fn late_email_and_downtime_still_leave_a_full_usable_day_to_keep_the_client() {
    let c = fixture();
    let at = START + 2 * DAY;
    healthy(&c, START, at);
    scan(&c, at);
    sent(&c);
    c.execute(
        "UPDATE market_notification_deliveries SET sent_at=datetime(?1,'unixepoch')",
        params![at + 3600],
    )
    .unwrap();
    let due = at + DAY + 3600;
    healthy(&c, at, due);
    c.execute(
        "UPDATE online_client_probes SET healthy=0 WHERE checked_at=?1",
        params![due - 300],
    )
    .unwrap();
    assert!(!execute(&c, due));
    assert_eq!(pending(&c), Some(due + 300));
}

#[test]
fn a_late_arriving_log_restarts_the_clock_instead_of_extending_an_old_warning() {
    let c = fixture();
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES ('one','lease')",
        [],
    )
    .unwrap();
    let at = START + 6 * DAY;
    healthy(&c, START, at);
    scan(&c, at);
    assert_eq!(pending(&c), Some(at + DAY));
    log(&c, "one", 200, false, at - 1);
    let payload =
        json!({"notificationObjectId":"lease","leaseId":"lease","term":"idle","scheduledAt":at});
    assert!(!expiry::current_tx(&c, at + 1, "buyer", &payload).unwrap());
    scan(&c, at + 1);
    assert_eq!(pending(&c), None);
}
