use super::*;
use crate::market_wallet::{Posting, post_journal_tx};
use crate::store::tests::test_config;
use serde_json::{Value, json};

const NOW: i64 = 21_000 * DAY + DAY / 2;

fn report(c: &Connection, days: u32, retention: u32) -> Value {
    let window = window(days);
    let snapshot = read(c, &window, retention).unwrap();
    json!(snapshot.finish(&window, &test_config("site-users")))
}

fn window(days: u32) -> AccountUsagePeriodWindow {
    account_usage_day_window(
        &format!("{days}d"),
        days,
        DateTime::from_timestamp(NOW, 0).unwrap(),
    )
    .unwrap()
}

fn user(c: &Connection, id: &str, age: i64) {
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at)
        VALUES(?1,?1||'@example.test',datetime(?2,'unixepoch'),datetime(?2+1,'unixepoch'))",
        params![id, NOW - age],
    )
    .unwrap();
}

fn log(c: &Connection, id: &str, caller: &str, age: i64, status: i64) {
    c.execute("INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
        app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
        cache_creation_tokens,is_streaming,user_email,created_at,error_message)
        VALUES(?1,'install','share','name','p','p','app','private-model','m',?2,1,0,0,0,0,0,?3,?4,'private-error')",
        params![id,status,caller,NOW-age]).unwrap();
}

fn key(c: &Connection, id: &str, owner: &str, age: Option<i64>) {
    c.execute("INSERT INTO user_api_tokens(id,user_id,name,token_hash,token_prefix,scopes_json,created_at,last_used_at)
        VALUES(?1,?2,'private-name',?1,'private-prefix','[]','2026-01-01',datetime(?3,'unixepoch'))",
        params![id,owner,age.map(|a|NOW-a)]).unwrap();
}

fn order(c: &Connection, id: &str, buyer: &str, age: i64, status: &str) {
    c.execute("INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,amount_units,remaining_units,status,created_at,updated_at)
        VALUES(?1,?2,'USD','token_order',?1,'generation',86400,0,'captured','2026-01-01','2026-01-01')",params![id,buyer]).unwrap();
    c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,started_ms,deadline_ms,
        status,attempt_id,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,reason)
        VALUES(?1,?2,'key',?1,'req','private-model','{}',?1,?3,?3+10,?4,?1||'-final',0,1000,100,86400,
            CASE WHEN ?4 NOT IN ('active','awaiting_usage') THEN (SELECT count(*)+1 FROM token_market_orders) END,
            CASE WHEN ?4='failed' THEN 'quota_exceeded' END)",
        params![id,buyer,(NOW-age)*1000,status]).unwrap();
}

#[test]
fn funnel_counts_people_in_utc_days_and_requires_another_success_after_24_hours() {
    let c = crate::test_support::database().unwrap();
    for id in ["untouched", "key", "failed", "back", "early", "once", "off"] {
        user(&c, id, 4 * DAY);
    }
    user(&c, "old", 6 * DAY);
    user(&c, "prior", 10 * DAY);
    c.execute("UPDATE users SET status='disabled' WHERE id='off'", [])
        .unwrap();
    key(&c, "unused", "untouched", None);
    key(&c, "first", "key", Some(2 * DAY));
    key(&c, "second", "key", Some(60));
    log(&c, "probe", "untouched@example.test", 10 * DAY, 200);
    c.execute(
        "UPDATE share_request_logs SET is_health_check=1 WHERE request_id='probe'",
        [],
    )
    .unwrap();
    log(&c, "start", "prior@example.test", 5 * DAY, 200);
    log(&c, "a", "  BACK@Example.Test  ", 3 * DAY, 399);
    log(&c, "b", "back@example.test", 2 * DAY, 200);
    log(&c, "c", "back@example.test", 2 * DAY - 10, 200);
    log(&c, "d", "early@example.test", DAY - 1, 200);
    log(&c, "e", "once@example.test", 2 * DAY, 200);
    log(&c, "f", "once@example.test", DAY + 1, 200);
    log(&c, "bad", "failed@example.test", 200, 400);
    log(&c, "busy", "failed@example.test", 100, 503);
    c.execute("UPDATE share_request_logs SET service_terminal_json='{\"failureKind\":\"value_quota_busy\"}' WHERE request_id='busy'",[]).unwrap();
    log(&c, "anon", "missing@example.test", 30, 200);
    log(&c, "anon2", " MISSING@Example.test ", 20, 200);
    posting(&c, "untouched", "token_order", "capture", 1);
    let page = report(&c, 7, 30);
    assert_eq!(page["logsSince"], NOW - 30 * DAY);
    assert_eq!(page["totalUsers"], 9);
    assert_eq!(page["activeUsers"], 4);
    assert_eq!(page["unknownCallers"], 1);
    assert_eq!(
        page["steps"],
        json!({"registered":8,"tried":5,"succeeded":3,"cameBack":1,"tooEarly":1,"spent":1,"tooOld":0})
    );
    let daily = page["daily"].as_array().unwrap();
    assert_eq!(daily.len(), 7);
    assert_eq!(daily[0]["newUsers"], 1);
    assert_eq!(daily[2]["newUsers"], 7);
    assert_eq!(daily[4]["activeUsers"], 2);
    assert_eq!(daily[6]["activeUsers"], 0);
    assert_eq!(daily[6]["newUsers"], 0);
    let lists = &page["lists"];
    assert_eq!(lists["notTried"]["total"], 2);
    assert_eq!(
        lists["notTried"]["items"][0]["email"],
        "untouched@example.test"
    );
    assert_eq!(lists["notTried"]["items"][0]["spent"], true);
    assert_eq!(lists["notWorking"]["total"], 2);
    let rows = &lists["notWorking"]["items"];
    assert_eq!(rows[0]["lastTriedAt"], NOW - 60);
    assert_eq!(rows[0]["lastFailure"], "noRecord");
    assert_eq!(rows[0]["failedCount"], 0);
    assert_eq!(rows[1]["failedCount"], 2);
    assert_eq!(rows[1]["lastFailure"], "busy");
    assert_eq!(lists["gone"]["total"], 0);
    for hidden in [
        "private-",
        "missing@",
        "failureKind",
        "token_order",
        "install",
        "untouched@EXAMPLE",
        "off@",
    ] {
        assert!(!page.to_string().contains(hidden));
    }
}

#[test]
fn zero_and_informational_statuses_only_count_as_attempts() {
    let c = crate::test_support::database().unwrap();
    user(&c, "new", 2 * DAY);
    log(&c, "try", "new@example.test", 60, 0);
    for (status, terminal, reason) in [
        (
            0,
            Some(r#"{"outcome":"interrupted","failureKind":"server_restarted"}"#),
            "interrupted",
        ),
        (0, None, "pending"),
        (100, Some(r#"{"outcome":"pending"}"#), "pending"),
        (
            101,
            Some(r#"{"failureKind":"server_restarted"}"#),
            "pending",
        ),
        (102, Some("invalid"), "pending"),
        (199, Some(r#"{"outcome":"failed"}"#), "interrupted"),
    ] {
        c.execute(
            "UPDATE share_request_logs SET status_code=?1,service_terminal_json=?2 WHERE request_id='try'",
            params![status, terminal],
        ).unwrap();
        let page = report(&c, 7, 30);
        assert_eq!(page["steps"]["tried"], 1);
        assert_eq!(page["steps"]["succeeded"], 0);
        assert_eq!(page["steps"]["tooEarly"], 0);
        assert_eq!(page["activeUsers"], 0);
        assert_eq!(page["daily"][6]["activeUsers"], 0);
        assert_eq!(page["lists"]["notWorking"]["total"], 1);
        let row = &page["lists"]["notWorking"]["items"][0];
        assert_eq!(row["lastTriedAt"], NOW - 60);
        assert_eq!(row["successCount"], 0);
        assert!(row["lastSuccessAt"].is_null());
        assert_eq!(row["failedCount"], 0);
        assert_eq!(row["lastFailure"], reason, "status {status}");
    }
}

#[test]
fn interruptions_preserve_200_and_399_successes_and_do_not_hide_a_400_failure() {
    let c = crate::test_support::database().unwrap();
    for id in ["ok", "redirect", "bad"] {
        user(&c, id, 15 * DAY);
    }
    log(&c, "ok", "ok@example.test", 12 * DAY, 200);
    log(&c, "retry", "ok@example.test", DAY, 0);
    log(&c, "before", "redirect@example.test", 5 * DAY, 0);
    log(&c, "redirect", "redirect@example.test", 4 * DAY, 399);
    log(&c, "bad", "bad@example.test", 3 * DAY, 400);
    log(&c, "after", "bad@example.test", 2 * DAY, 0);
    c.execute(
        r#"UPDATE share_request_logs SET service_terminal_json='{"outcome":"interrupted"}' WHERE status_code=0"#,
        [],
    ).unwrap();

    let page = report(&c, 30, 30);
    assert_eq!(page["steps"]["succeeded"], 2);
    assert_eq!(page["steps"]["cameBack"], 0);
    assert_eq!(page["activeUsers"], 2);
    assert_eq!(page["daily"][17]["activeUsers"], 1);
    assert_eq!(page["daily"][25]["activeUsers"], 1);
    assert_eq!(page["daily"][28]["activeUsers"], 0);
    assert_eq!(page["lists"]["notWorking"]["total"], 2);
    let rows = &page["lists"]["notWorking"]["items"];
    assert_eq!(rows[0]["email"], "ok@example.test");
    assert_eq!(rows[0]["lastSuccessAt"], NOW - 12 * DAY);
    assert_eq!(rows[0]["lastTriedAt"], NOW - DAY);
    assert_eq!(rows[0]["successCount"], 1);
    assert_eq!(rows[0]["failedCount"], 0);
    assert_eq!(rows[0]["lastFailure"], "interrupted");
    assert_eq!(rows[1]["email"], "bad@example.test");
    assert_eq!(rows[1]["successCount"], 0);
    assert_eq!(rows[1]["failedCount"], 1);
    assert_eq!(rows[1]["lastFailure"], "request");
}

#[test]
fn registrations_before_the_first_request_are_covered_back_to_the_retention_boundary() {
    let c = crate::test_support::database().unwrap();
    user(&c, "outside", 5 * DAY + 1);
    user(&c, "waiting", 5 * DAY);
    user(&c, "first", 4 * DAY);
    log(&c, "first", "first@example.test", DAY, 200);

    let page = report(&c, 7, 5);
    assert_eq!(page["logsSince"], NOW - 5 * DAY);
    assert_eq!(page["steps"]["registered"], 2);
    assert_eq!(page["steps"]["tooOld"], 1);
    assert_eq!(page["steps"]["tried"], 1);
    assert_eq!(page["steps"]["succeeded"], 1);
    let list = &page["lists"]["notTried"];
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["email"], "waiting@example.test");
}

#[test]
fn orders_count_once_without_a_receipt_or_with_retries_and_keep_the_buyer() {
    let c = crate::test_support::database().unwrap();
    user(&c, "retry", 50 * DAY);
    for id in ["only", "failed", "waiting", "cancelled", "relay", "cut"] {
        user(&c, id, 6 * DAY);
    }
    order(&c, "old", "retry", 45 * DAY, "success");
    order(&c, "new", "retry", 9 * DAY, "success");
    order(&c, "only", "only", 3 * DAY, "success");
    order(&c, "bad", "failed", 90, "failed");
    order(&c, "wait", "waiting", 80, "awaiting_usage");
    order(&c, "stop", "cancelled", 70, "buyer_cancelled");
    order(&c, "cut", "cut", 100, "interrupted");
    order(&c, "lost", "unknown", 40, "success");
    c.execute("INSERT INTO token_market_attempts(id,order_id,position,seller,share_id,model,pool,binding,generation,account_generation,started_ms,finished_ms,http_status)
        VALUES('new-final','new',1,'s','share','m','p','{}',1,1,1,2,200)",[]).unwrap();
    log(&c, "new-final", "relay@example.test", 9 * DAY, 200);
    log(&c, "new", "retry@example.test", 9 * DAY, 200);
    log(&c, "bad", "failed@example.test", 60, 200);
    let page = report(&c, 7, 30);
    assert_eq!(page["logsSince"], NOW - 30 * DAY);
    assert_eq!(page["activeUsers"], 1);
    assert_eq!(page["unknownCallers"], 1);
    assert_eq!(page["daily"][3]["activeUsers"], 1);
    assert_eq!(page["steps"]["tried"], 5);
    assert_eq!(page["steps"]["succeeded"], 1);
    let lists = &page["lists"];
    assert_eq!(lists["notTried"]["items"][0]["email"], "relay@example.test");
    let failures = &lists["notWorking"]["items"];
    assert_eq!(failures[0]["lastFailure"], "cancelled");
    assert_eq!(failures[0]["failedCount"], 0);
    assert_eq!(failures[1]["lastFailure"], "pending");
    assert_eq!(failures[2]["lastFailure"], "quota");
    assert_eq!(failures[2]["failedCount"], 1);
    assert_eq!(failures[3]["lastFailure"], "other");
    let gone = &lists["gone"]["items"][0];
    assert_eq!(gone["successCount"], 2);
    assert_eq!(gone["lastSuccessAt"], NOW - 9 * DAY);
    assert_eq!(gone["email"], "retry@example.test");
    assert_eq!(report(&c, 30, 30)["activeUsers"], 2);
}

#[test]
fn repeated_seconds_across_pages_do_not_drop_or_duplicate_requests() {
    let c = crate::test_support::database().unwrap();
    user(&c, "shared", 20 * DAY);
    order(&c, "purchase", "shared", 8 * DAY, "success");
    c.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<4100)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
            cache_creation_tokens,is_streaming,user_email,created_at)
        SELECT 'r'||i,'inst','s','name','p','p','app','m','m',200,1,0,0,0,0,0,'SHARED@example.test',?1 FROM t",
        params![NOW-8*DAY]).unwrap();
    let page = report(&c, 30, 30);
    assert_eq!(page["lists"]["gone"]["items"][0]["successCount"], 4101);
    assert_eq!(page["daily"][21]["activeUsers"], 1);
    assert_eq!(page["activeUsers"], 1);
}

#[test]
fn site_wide_lists_are_disjoint_ignore_disabled_and_observe_rolling_boundaries() {
    let c = crate::test_support::database().unwrap();
    for (id, age) in [
        ("today", DAY - 1),
        ("ready", DAY),
        ("old", 31 * DAY),
        ("gone", 24 * DAY),
        ("edge", 9 * DAY),
        ("tooLate", 45 * DAY),
        ("disabled", 18 * DAY),
        ("recent", 22 * DAY),
    ] {
        user(&c, id, age);
    }
    key(&c, "k1", "tooLate", Some(30 * DAY + 1));
    key(&c, "k2", "old", Some(30 * DAY));
    log(&c, "a", "gone@example.test", 12 * DAY, 200);
    log(&c, "b", "gone@example.test", 1, 500);
    log(&c, "c", "edge@example.test", 7 * DAY, 200);
    log(&c, "d", "disabled@example.test", 11 * DAY, 200);
    log(&c, "e", "recent@example.test", 7 * DAY + 1, 200);
    c.execute("UPDATE users SET status='blocked' WHERE id='disabled'", [])
        .unwrap();
    let page = report(&c, 7, 30);
    assert_eq!(page["steps"]["registered"], 2);
    let lists = &page["lists"];
    assert_eq!(lists["notTried"]["total"], 1);
    assert_eq!(lists["notTried"]["items"][0]["email"], "ready@example.test");
    assert_eq!(lists["notWorking"]["total"], 2);
    let rows = &lists["notWorking"]["items"];
    assert_eq!(rows[0]["email"], "gone@example.test");
    assert_eq!(rows[0]["lastTriedAt"], NOW - 1);
    assert_eq!(rows[0]["lastLoginAt"], NOW - 24 * DAY + 1);
    assert_eq!(rows[0]["registeredAt"], NOW - 24 * DAY);
    assert_eq!(rows[0]["lastSuccessAt"], NOW - 12 * DAY);
    assert_eq!(rows[1]["email"], "old@example.test");
    assert_eq!(lists["gone"]["total"], 1);
    assert_eq!(lists["gone"]["items"][0]["email"], "recent@example.test");
}

#[test]
fn admins_count_toward_totals_steps_and_days_but_stay_out_of_all_three_lists() {
    let c = crate::test_support::database().unwrap();
    let mut config = test_config("site-users");
    for id in ["owner", "failed", "away"] {
        user(&c, id, 12 * DAY);
        config.admin_emails.insert(format!("{id}@example.test"));
    }
    user(&c, "member", 12 * DAY);
    log(&c, "failed", "failed@example.test", DAY, 503);
    log(&c, "success", "away@example.test", 8 * DAY, 200);

    let window = window(30);
    let page = read(&c, &window, 30).unwrap().finish(&window, &config);
    assert_eq!(page.total_users, 4);
    assert_eq!(page.active_users, 1);
    assert_eq!(page.steps.registered, 4);
    assert_eq!(page.steps.tried, 2);
    assert_eq!(page.steps.succeeded, 1);
    assert_eq!(page.daily[17].new_users, 4);
    assert_eq!(page.daily[21].active_users, 1);
    assert_eq!(page.lists.not_tried.total, 1);
    assert_eq!(page.lists.not_tried.items[0].email, "member@example.test");
    assert_eq!(page.lists.not_working.total, 0);
    assert_eq!(page.lists.gone.total, 0);
}

#[test]
fn a_key_timestamp_close_to_success_does_not_create_a_retry_across_the_seven_day_boundary() {
    let c = crate::test_support::database().unwrap();
    let week = 7 * DAY;
    for id in ["near", "later", "real"] {
        user(&c, id, 15 * DAY);
        log(&c, id, &format!("{id}@example.test"), week + 120, 200);
        key(&c, id, id, Some(week - 180));
    }
    order(&c, "failed", "later", 10 * DAY, "failed");
    order(&c, "cancelled", "later", 9 * DAY, "buyer_cancelled");
    order(&c, "pending", "later", 8 * DAY, "active");
    key(&c, "another", "later", Some(week - 181));
    log(&c, "retry", "real@example.test", week, 429);

    let page = report(&c, 30, 30);
    assert_eq!(page["steps"]["tried"], 3);
    assert_eq!(page["steps"]["succeeded"], 3);
    let lists = &page["lists"];
    assert_eq!(lists["gone"]["total"], 1);
    assert_eq!(lists["gone"]["items"][0]["email"], "near@example.test");
    assert_eq!(lists["gone"]["items"][0]["lastTriedAt"], NOW - week - 120);
    assert_eq!(lists["notWorking"]["total"], 2);
    let rows = &lists["notWorking"]["items"];
    assert_eq!(rows[0]["email"], "later@example.test");
    assert_eq!(rows[0]["lastTriedAt"], NOW - week + 181);
    assert_eq!(rows[0]["failedCount"], 0);
    assert_eq!(rows[0]["lastFailure"], "noRecord");
    assert_eq!(rows[1]["email"], "real@example.test");
    assert_eq!(rows[1]["lastFailure"], "limited");
}

#[test]
fn only_failures_after_the_last_success_across_both_histories_count() {
    let c = crate::test_support::database().unwrap();
    user(&c, "retry", 25 * DAY);
    log(&c, "first", "retry@example.test", 19 * DAY, 200);
    order(&c, "old-order", "retry", 16 * DAY, "failed");
    log(&c, "old-log", "retry@example.test", 14 * DAY, 403);
    order(&c, "last", "retry", 12 * DAY, "success");
    log(&c, "same", "retry@example.test", 12 * DAY, 400);
    order(&c, "new-order", "retry", 10 * DAY, "failed");
    log(&c, "new-log", "retry@example.test", DAY, 504);

    let page = report(&c, 30, 30);
    assert_eq!(page["steps"]["cameBack"], 1);
    assert_eq!(page["lists"]["gone"]["total"], 0);
    let row = &page["lists"]["notWorking"]["items"][0];
    assert_eq!(row["lastSuccessAt"], NOW - 12 * DAY);
    assert_eq!(row["successCount"], 2);
    assert_eq!(row["failedCount"], 2);
    assert_eq!(row["lastFailure"], "timeout");
}

#[test]
fn only_the_retry_list_excludes_failures_before_success() {
    let c = crate::test_support::database().unwrap();
    for id in ["idle", "cancelled", "waiting"] {
        user(&c, id, 20 * DAY);
        log(&c, id, &format!("{id}@example.test"), 15 * DAY, 403);
        order(&c, &format!("{id}-ok"), id, 12 * DAY, "success");
    }
    order(&c, "cancel", "cancelled", DAY, "buyer_cancelled");
    order(&c, "wait", "waiting", 2 * DAY, "active");

    let page = report(&c, 7, 30);
    let rows = &page["lists"]["notWorking"]["items"];
    assert_eq!(rows[0]["failedCount"], 0);
    assert_eq!(rows[0]["lastFailure"], "cancelled");
    assert_eq!(rows[1]["failedCount"], 0);
    assert_eq!(rows[1]["lastFailure"], "pending");
    let idle = &page["lists"]["gone"]["items"][0];
    assert_eq!(idle["failedCount"], 1);
    assert_eq!(idle["lastFailure"], "denied");
}

#[test]
fn newer_cancellations_and_pending_orders_do_not_mask_an_earlier_failure() {
    let c = crate::test_support::database().unwrap();
    user(&c, "never", 20 * DAY);
    order(&c, "bad", "never", 3 * DAY, "failed");
    log(&c, "cancel", "never@example.test", 2 * DAY, 499);
    order(&c, "wait", "never", DAY, "awaiting_usage");

    user(&c, "again", 20 * DAY);
    order(&c, "ok", "again", 12 * DAY, "success");
    log(&c, "denied", "again@example.test", 9 * DAY, 403);
    order(&c, "active", "again", 5 * DAY, "active");
    order(&c, "stop", "again", 2 * DAY, "buyer_cancelled");

    let page = report(&c, 7, 30);
    let rows = &page["lists"]["notWorking"]["items"];
    assert_eq!(rows[0]["email"], "never@example.test");
    assert_eq!(rows[0]["failedCount"], 1);
    assert_eq!(rows[0]["lastFailure"], "quota");
    assert_eq!(rows[1]["email"], "again@example.test");
    assert_eq!(rows[1]["failedCount"], 1);
    assert_eq!(rows[1]["lastFailure"], "denied");
}

#[test]
fn no_requests_uses_retention_and_caps_only_after_counting_and_sorting() {
    let c = crate::test_support::database().unwrap();
    for n in 0..105 {
        user(&c, &format!("u{n}"), DAY + n);
    }
    user(&c, "expired", 4 * DAY);
    let page = report(&c, 7, 3);
    assert_eq!(page["logsSince"], NOW - 3 * DAY);
    assert_eq!(page["steps"]["tooOld"], 1);
    let list = &page["lists"]["notTried"];
    assert_eq!(list["total"], 105);
    assert_eq!(list["items"].as_array().unwrap().len(), 100);
    assert_eq!(list["items"][0]["email"], "u0@example.test");
    assert_eq!(list["items"][99]["email"], "u99@example.test");
}

fn posting(c: &Connection, user: &str, source: &str, action: &str, sign: i64) {
    let kind = if action == "capture" {
        "wallet_held"
    } else {
        "wallet_available"
    };
    post_journal_tx(
        c,
        source,
        user,
        action,
        "test",
        &[
            Posting {
                kind,
                subject_id: user,
                signed_units: sign,
            },
            Posting {
                kind: "unfulfilled",
                subject_id: user,
                signed_units: -sign,
            },
        ],
        "2026-01-01",
    )
    .unwrap();
}

#[test]
fn spent_needs_a_purchase_and_a_debit_to_the_buyers_wallet() {
    let c = crate::test_support::database().unwrap();
    let purchases = [
        ("token_order", "capture"),
        ("token_order", "supplement"),
        ("token_market", "debit"),
        ("share_daily", "capture"),
        ("share_daily", "debit"),
        ("share_addon", "capture"),
        ("platform_period", "capture"),
        ("platform_period", "renew"),
        ("platform_period", "debit"),
        ("metered_batch", "capture"),
        ("metered_accrual", "debit_and_earn"),
    ];
    let excluded = [
        ("topup", "credit"),
        ("topup", "credit_manual"),
        ("topup", "reverse:receipt"),
        ("voucher", "issue"),
        ("voucher", "redeem"),
        ("wallet_transfer", "transfer"),
        ("wallet_transfer_pending", "reserve:transfer"),
        ("wallet_transfer_return", "return"),
        ("earning_conversion", "convert"),
        ("c2c_order", "reserve:c2c"),
        ("c2c_order", "release"),
        ("buyer_refund", "reserve:requested"),
        ("buyer_refund", "capture"),
        ("hold", "release"),
        ("token_order", "reserve:generation"),
        ("token_order", "refund"),
        ("token_order", "credit"),
        ("token_order", "commission"),
        ("token_market", "refund"),
        ("token_market", "credit"),
        ("share_daily", "reserve:service"),
        ("share_daily_day", "refund"),
        ("share_daily_day", "claim"),
        ("share_daily_day", "credit"),
        ("share_daily_day", "commission"),
        ("share_daily_day", "platform_cover"),
        ("share_addon", "reserve:activation"),
        ("share_addon", "refund"),
        ("share_addon", "earn"),
        ("share_termination", "return_unused:1"),
        ("share_termination", "return_compensation:1"),
        ("share_termination", "share_termination"),
        ("share_compensation", "automatic_credit"),
        ("client_termination", "return_unused:1"),
        ("client_termination", "return_compensation:2"),
        ("client_termination", "return_disputed:3"),
        ("client_termination", "award"),
        ("client_compensation", "automatic_credit"),
        ("service_dispute", "refund_pending:id"),
        ("service_dispute", "refund_available:id"),
        ("service_dispute", "refund_commission_pending:id"),
        ("service_dispute", "refund_commission_revenue:id"),
        ("platform_contract", "reserve:activation"),
        ("platform_metered_budget", "reserve:metered_budget"),
        ("platform_termination", "refund_current_month"),
        ("monthly_segment", "refund"),
        ("monthly_segment", "platform_cover"),
        ("monthly_delivery", "earn"),
        ("share_quota", "earn"),
        ("earning_lot", "unlock"),
        ("earning_lot", "commission"),
        ("new_source", "capture"),
        ("share_daily", "unknown"),
    ];
    for (i, (source, action)) in purchases.iter().enumerate() {
        for sign in [1, -1] {
            let id = format!("{}-{i}", if sign > 0 { "paid" } else { "credit" });
            user(&c, &id, 2 * DAY);
            posting(&c, &id, source, action, sign);
        }
    }
    for sign in [1, -1] {
        let id = format!("other{sign}");
        user(&c, &id, 2 * DAY);
        for (source, action) in excluded {
            posting(&c, &id, source, action, sign);
        }
    }
    let page = report(&c, 7, 30);
    assert_eq!(page["steps"]["spent"], purchases.len());
    assert_eq!(page["steps"]["tried"], 0);
    for person in page["lists"]["notTried"]["items"].as_array().unwrap() {
        let email = person["email"].as_str().unwrap();
        assert_eq!(person["spent"], email.starts_with("paid-"));
    }
}

#[tokio::test]
async fn cache_is_private_to_the_view_and_separates_period_and_retention() {
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let mut config = test_config("site-users");
    let original = store.site_users("7d", config.clone()).await.unwrap();
    user(&*store.conn.lock().await, "new", DAY);
    assert_eq!(
        store
            .site_users("7d", config.clone())
            .await
            .unwrap()
            .total_users,
        original.total_users
    );
    assert_eq!(
        store
            .site_users("30d", config.clone())
            .await
            .unwrap()
            .total_users,
        original.total_users + 1
    );
    config.request_log_retention_days = 1;
    assert_eq!(
        store.site_users("7d", config).await.unwrap().total_users,
        original.total_users + 1
    );
}

#[tokio::test]
#[ignore = "manual 100k-row timing on a release build"]
async fn time_site_users() {
    use std::time::{Duration, Instant};
    let store = AppStore::new_in_memory_for_tests().unwrap();
    let now = Utc::now().timestamp();
    let c = store.conn.lock().await;
    c.execute("WITH RECURSIVE t(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM t WHERE i<1999)
        INSERT INTO users(id,email_normalized,created_at,last_login_at)
        SELECT 'u'||i,'u'||i||'@example.test',datetime(?1,'unixepoch'),datetime(?1,'unixepoch') FROM t",
        params![now-2*DAY]).unwrap();
    c.execute("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<100000)
        INSERT INTO share_request_logs(request_id,installation_id,share_id,share_name,provider_id,provider_name,
            app_type,model,request_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,
            cache_creation_tokens,is_streaming,user_email,created_at)
        SELECT 'r'||i,'inst','s','name','p','p','app','m','m',iif(i%50=0,504,200),1,2,3,0,0,0,
            'u'||(i%2000)||'@example.test',?1-i*4 FROM t",params![now]).unwrap();
    drop(c);
    let config = test_config("site-users");
    for _ in 0..3 {
        store.account_usage.site_users.0.lock().await.clear();
        let start = Instant::now();
        let page = store.site_users("30d", config.clone()).await.unwrap();
        let elapsed = start.elapsed();
        eprintln!("site users: {elapsed:?}");
        assert_eq!(page.active_users, 1960);
        assert_eq!(page.lists.not_working.total, 40);
        assert!(elapsed <= Duration::from_millis(300));
    }
}
