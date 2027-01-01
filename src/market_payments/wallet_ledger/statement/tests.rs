use super::super::tests::{assert_settlement_lookup, daily_share, debit, share_refunds, topup};
use super::*;
use crate::market_wallet::{
    capture_hold_tx, credit_wallet_from_liability_tx, debit_available_tx, reserve_wallet_tx,
    wallet_snapshot_tx,
};

const OCT: &str = "2026-10-31T23:59:59.999+00:00";
const NOV: &str = "2026-11-01T00:00:00Z";
const DEC: &str = "2026-12-01T00:00:00+00:00";

fn credit(
    c: &Connection,
    user: &str,
    liability: &str,
    source: &str,
    id: &str,
    action: &str,
    amount: i64,
    at: &str,
) {
    credit_wallet_from_liability_tx(
        c,
        user,
        amount,
        "unfulfilled",
        liability,
        source,
        id,
        action,
        at,
    )
    .unwrap();
}

fn units(v: &Value, field: &str) -> i64 {
    v[field].as_str().unwrap().parse().unwrap()
}

fn view(c: &Connection, user: &str, month: &str) -> Value {
    let range = Month::parse(month).unwrap();
    let v = read(c, user, &range).unwrap();
    // Independent of the statement's joins, grouping and wallet projection.
    let (opening, closing): (i64, i64) = c
        .query_row(
            "SELECT -coalesce(sum(CASE WHEN created_at<?2 THEN signed_units ELSE 0 END),0),
                -coalesce(sum(signed_units),0)
         FROM market_journal_postings WHERE subject_id=?1 AND created_at<?3
           AND account_kind IN ('wallet_available','wallet_held')",
            params![user, range.start, range.end],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(units(&v, "openingUnits"), opening);
    assert_eq!(units(&v, "closingUnits"), closing);
    let spend = units(&v["spend"], "netUnits");
    assert_eq!(
        spend,
        units(&v["spend"], "grossUnits") - units(&v["spend"], "refundUnits")
    );
    assert_eq!(
        spend,
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| units(i, "netUnits"))
            .sum::<i64>()
    );
    assert_eq!(
        opening
            + units(&v, "topupUnits")
            + units(&v, "incomeUnits")
            + units(&v, "transferInUnits")
            + units(&v, "voucherUnits")
            + units(&v, "otherUnits")
            - spend
            - units(&v, "transferOutUnits")
            - units(&v, "topupReversalUnits")
            - units(&v, "externalRefundUnits"),
        closing
    );
    v
}

#[test]
fn a_client_cover_adds_income_only_to_the_seller_statement() {
    let c = crate::test_support::database().unwrap();
    let net = crate::market_platform_contracts::client_cover::tests::covered_hour(&c);
    let seller = view(&c, "provider", "2026-01");
    assert_eq!(units(&seller, "incomeUnits"), net);
    assert_eq!(units(&seller["spend"], "refundUnits"), 0);
    let buyer = view(&c, "buyer", "2026-01");
    assert_eq!(units(&buyer, "incomeUnits"), 0);
    assert!(units(&buyer["spend"], "refundUnits") > net);
}

#[tokio::test]
async fn buyer_and_seller_reconcile_every_category_and_export_exact_movements() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "opening-balance", OCT);
    topup(&c, "buyer", "december-funds", DEC);
    topup(&c, "seller", "seller-funds", DEC);
    topup(&c, "chen", "chen-funds", NOV);
    topup(&c, "ben", "ben-funds", DEC);
    debit_available_tx(
        &c,
        "chen",
        191,
        "unfulfilled",
        "prior-service",
        "platform_period",
        "prior-service",
        "renew",
        NOV,
    )
    .unwrap();
    credit(
        &c,
        "chen",
        "prior-service",
        "monthly_segment",
        "later-refund",
        "refund",
        72,
        DEC,
    );
    debit_available_tx(
        &c,
        "ben",
        3,
        "unfulfilled",
        "legacy-usage",
        "token_market",
        "legacy-usage",
        "debit",
        DEC,
    )
    .unwrap();
    let chen = view(&c, "chen", "2026-12");
    assert_eq!(chen["previousNetUnits"], "191");
    assert_eq!(chen["spend"]["netUnits"], "-72");
    let ben = view(&c, "ben", "2026-12");
    assert_eq!(ben["spend"]["netUnits"], "3");
    let hold = reserve_wallet_tx(
        &c,
        "buyer",
        "token_order",
        "open-hold",
        "generation",
        100,
        None,
        NOV,
    )
    .unwrap();
    capture_hold_tx(
        &c,
        &hold,
        70,
        "unfulfilled",
        "token-sold",
        "token_order",
        "token-sold",
        DEC,
    )
    .unwrap();
    credit(
        &c,
        "seller",
        "token-sold",
        "token_order",
        "token-sold",
        "credit",
        60,
        DEC,
    );
    debit_available_tx(
        &c,
        "seller",
        300,
        "unfulfilled",
        "sale",
        "token_order",
        "sale",
        "capture",
        DEC,
    )
    .unwrap();
    credit(
        &c,
        "buyer",
        "sale",
        "token_order",
        "sale",
        "credit",
        101,
        DEC,
    );
    credit(
        &c,
        "buyer",
        "sale",
        "earning_conversion",
        "sale",
        "convert",
        10,
        DEC,
    );
    credit(
        &c,
        "buyer",
        "sale",
        "share_compensation",
        "seat",
        "automatic_credit",
        5,
        DEC,
    );
    credit(
        &c,
        "buyer",
        "sale",
        "client_compensation",
        "rent",
        "automatic_credit",
        7,
        DEC,
    );
    for (source, action, amount) in [
        ("wallet_transfer", "transfer", 300),
        ("wallet_transfer_return", "return", 8),
        ("voucher", "issue", 121),
        ("topup", "reverse:receipt", 19),
        ("buyer_refund", "capture", 23),
        ("adjustment", "debit", 16),
    ] {
        debit(&c, source, source, action, amount, DEC);
    }
    for (source, action, amount) in [
        ("wallet_transfer", "transfer", 8),
        ("wallet_transfer_return", "return", 250),
        ("voucher", "redeem", 121),
        ("adjustment", "credit", 12),
    ] {
        credit(
            &c,
            "buyer",
            if source == "voucher" {
                "voucher"
            } else {
                "wallet_transfer"
            },
            source,
            "incoming",
            action,
            amount,
            DEC,
        );
    }
    let buyer = view(&c, "buyer", "2026-12");
    assert_eq!(buyer["previousNetUnits"], Value::Null); // November only froze funds.
    assert_eq!(buyer["months"], json!(["2026-12", "2026-10"]));
    assert_eq!(buyer["topupUnits"], "8640000");
    assert_eq!(buyer["topupReversalUnits"], "19");
    assert_eq!(buyer["externalRefundUnits"], "23");
    assert_eq!(buyer["incomeUnits"], "123");
    assert_eq!(buyer["spend"]["netUnits"], "70");
    assert_eq!(buyer["transferInUnits"], "258");
    assert_eq!(buyer["transferOutUnits"], "308");
    assert_eq!(buyer["voucherIssueUnits"], "121");
    assert_eq!(buyer["voucherRedeemUnits"], "121");
    assert_eq!(buyer["otherInUnits"], "12");
    assert_eq!(buyer["otherOutUnits"], "16");
    assert_eq!(buyer["otherUnits"], "-4");
    assert_eq!(wallet_snapshot_tx(&c, "buyer").unwrap().held_units, 30);
    let seller = view(&c, "seller", "2026-12");
    assert_eq!(seller["incomeUnits"], "60");
    assert_eq!(seller["spend"]["netUnits"], "300");
    for (user, v) in [
        ("buyer", buyer),
        ("seller", seller),
        ("chen", chen),
        ("ben", ben),
        ("poorbuyer", view(&c, "poorbuyer", "2026-12")),
    ] {
        let body = csv::Export::new(
            c.clone(),
            user.into(),
            Month::parse("2026-12").unwrap(),
            true,
        )
        .unwrap()
        .body();
        let data =
            String::from_utf8(axum::body::to_bytes(body, 50000).await.unwrap().to_vec()).unwrap();
        assert!(data.starts_with("\u{feff}时间(UTC),市场,类型,名称,Key,模型,金额 USD,流水号\r\n"));
        assert!(!data.contains('@'));
        let rows: Vec<_> = data.lines().skip(1).collect();
        let independent:i64=c.query_row(
            "SELECT count(*) FROM (SELECT journal_id FROM market_journal_postings WHERE subject_id=?1
             AND substr(created_at,1,7)='2026-12' AND account_kind IN ('wallet_available','wallet_held')
             GROUP BY journal_id HAVING sum(signed_units)<>0)",params![user],|r|r.get(0)).unwrap();
        assert_eq!(rows.len() as i64, independent);
        assert_eq!(v["count"], independent);
        let scaled: i128 = rows
            .iter()
            .map(|r| {
                let amount = r.rsplit(',').nth(1).unwrap();
                assert!(amount.starts_with(['+', '-']));
                amount.replace('.', "").parse::<i128>().unwrap()
            })
            .sum();
        let delta = units(&v, "closingUnits") - units(&v, "openingUnits");
        assert!(
            (scaled * 8_640_000 - i128::from(delta) * 1_000_000_000_000_000).abs()
                < 500_000_000_000_000
        );
    }
}

#[test]
fn subscription_lots_merge_whole_and_pool_stay_separate_and_claim_arrives_next_month() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "initial-balance", OCT);
    for share in ["whole", "pool", "daily"] {
        daily_share(&c, share, &format!("domain-{share}"));
    }
    c.execute_batch("UPDATE share_daily_subscriptions SET whole=1 WHERE id='sub-whole';
        INSERT INTO share_daily_pools(id,provider_user_id,provider_email,plan,total_daily_usd,min_daily_usd,
          rate_milli,trial_enabled,target_daily_usd,status,closes_ms,reached_ms,bind_by_ms,offer_id,ended_ms,created_ms)
          VALUES('pool','seller','seller@example.org','basic',100,5,1,0,5,'bound',3,2,4,'pool',4,1);
        INSERT INTO share_daily_pool_members(id,pool_id,buyer_user_id,buyer_email,daily_usd,amount_units,
          commission_bps,commission_version,hold_id,request_key,status,subscription_id,created_ms,updated_ms)
          VALUES('pool-buy','pool','buyer','buyer@example.org',5,43200,0,1,'pool-hold','pool-request','bound','sub-pool',1,1);").unwrap();
    for (id, share, seq, part, quota) in [
        ("whole-buy", "whole", 1, "base", 10),
        ("pool-buy", "pool", 1, "base", 5),
        ("daily-buy", "daily", 1, "base", 20),
        ("daily-renew", "daily", 2, "base", 15),
        ("daily-expand", "daily", 2, "expand", 5),
    ] {
        let j = debit(
            &c,
            "share_daily",
            id,
            if id == "daily-renew" {
                "debit"
            } else {
                "capture"
            },
            quota * 8640,
            NOV,
        );
        c.execute(
            "INSERT INTO share_daily_lots(id,subscription_id,buyer_user_id,provider_user_id,
            period_seq,kind,daily_usd,rate_milli,first_day,days,amount_units,commission_bps,
            commission_version,request_key,debit_journal_id,status,applied_ms,created_ms,updated_ms)
            VALUES(?1,'sub-'||?2,'buyer','seller',?3,?4,?5,1,1,1,?5*8640,0,1,?1,?6,'active',1,1,1)",
            params![id, share, seq, part, quota, j],
        )
        .unwrap();
    }
    credit(
        &c,
        "buyer",
        "daily-buy",
        "share_daily_day",
        "daily-buy:1",
        "refund",
        80,
        NOV,
    );
    credit(
        &c,
        "buyer",
        "daily-buy",
        "share_daily_day",
        "daily-buy:1",
        "claim",
        76,
        DEC,
    );
    credit(
        &c,
        "buyer",
        "pool-buy",
        "share_daily_day",
        "pool-buy:1",
        "refund",
        30,
        DEC,
    );
    credit(
        &c,
        "seller",
        "whole-buy",
        "share_daily_day",
        "whole-buy:1",
        "credit",
        300,
        DEC,
    );
    let nov = view(&c, "buyer", "2026-11");
    assert_eq!(nov["previousNetUnits"], "0");
    assert_eq!(nov["items"].as_array().unwrap().len(), 3);
    assert_eq!(nov["items"][0]["title"], "domain-daily");
    assert_eq!(nov["items"][0]["netUnits"], "345520");
    assert_eq!(nov["items"][1]["kind"], "share_whole");
    assert_eq!(nov["items"][2]["kind"], "share_group");
    let dec = view(&c, "buyer", "2026-12");
    assert_eq!(dec["previousNetUnits"], nov["spend"]["netUnits"]);
    assert_eq!(dec["openingUnits"], nov["closingUnits"]);
    assert_eq!(dec["spend"]["netUnits"], "-106");
    assert_eq!(dec["items"][1]["targetId"], "sub-daily");
    assert_eq!(dec["items"][1]["netUnits"], "-76");
    assert_eq!(view(&c, "seller", "2026-12")["incomeUnits"], "300");
}

#[tokio::test]
async fn share_refund_reasons_only_change_the_type_column_in_the_export() {
    let c = crate::test_support::database().unwrap();
    share_refunds(&c);
    let nov = view(&c, "buyer", "2026-11");
    assert_eq!(nov["count"], 9);
    assert_eq!(
        nov["spend"],
        json!({
            "count":9, "grossUnits":"0", "refundUnits":"349920", "netUnits":"-349920"
        })
    );
    assert_eq!(nov["previousNetUnits"], "1814400");
    assert_eq!(nov["items"].as_array().unwrap().len(), 2);
    for (i, (target, count, refund)) in [("sub-b", 1, "1728"), ("sub-a", 8, "348192")]
        .into_iter()
        .enumerate()
    {
        let item = &nov["items"][i];
        assert_eq!(item["kind"], "share_refund");
        assert_eq!(item["targetId"], target);
        assert_eq!(item["count"], count);
        assert_eq!(item["refundUnits"], refund);
    }
    for (zh, down, unused, claim, fallback) in [
        (
            true,
            "Share 中断退款",
            "Share 没用的天数退款",
            "Share 申诉退款",
            "Share 退款",
        ),
        (
            false,
            "Share downtime refund",
            "Refund for unused Share days",
            "Share claim refund",
            "Share refund",
        ),
    ] {
        let body = csv::Export::new(
            c.clone(),
            "buyer".into(),
            Month::parse("2026-11").unwrap(),
            zh,
        )
        .unwrap()
        .body();
        let data =
            String::from_utf8(axum::body::to_bytes(body, 5000).await.unwrap().to_vec()).unwrap();
        let mut rows = data.lines().skip(1);
        // Every journal in posting order, including two lots on the same service day.
        for (minute, (name, amount)) in [
            (down, "0001"),
            (down, "0002"),
            (down, "0003"),
            (down, "0001"),
            (claim, "0097"),
            (unused, "0100"),
            (unused, "0100"),
            (unused, "0100"),
            (fallback, "0001"),
        ]
        .into_iter()
        .enumerate()
        {
            let fields: Vec<_> = rows.next().unwrap().split(',').collect();
            assert_eq!(fields.len(), 8);
            assert_eq!(fields[0], format!("\"2026-11-01 00:{minute:02}:00\""));
            assert_eq!(fields[1], "\"Share\"");
            assert_eq!(fields[2], format!("\"{name}\""));
            assert_eq!(
                fields[3],
                if minute == 1 {
                    "\"studio-lite\""
                } else {
                    "\"studio-pro\""
                }
            );
            assert_eq!(fields[6], format!("+0.{amount}00000000000"));
        }
        assert!(rows.next().is_none());
    }
}

#[test]
fn seat_dispute_and_client_early_returns_follow_the_original_rental() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "original-topup", OCT);
    daily_share(&c, "legacy", "seat-domain");
    // The bill only reads the seat's Share. Its listing is irrelevant here.
    c.pragma_update(None, "foreign_keys", "OFF").unwrap();
    c.execute_batch("INSERT INTO share_market_subscriptions(id,seat_id,listing_id,share_id,installation_id,entitlement_id,
        owner_user_id,owner_email,renter_user_id,renter_email,status,token_period_json,offer_revision,created_at,updated_at)
        VALUES('old-seat','seat','listing','legacy','host','ent','seller','seller@example.org',
        'buyer','buyer@example.org','active','{}',1,'2026-11-01','2026-11-01');
        INSERT INTO client_market_rental_identities(id,installation_id,buyer_user_id,provider_user_id,client_subdomain,provenance,created_at)
        VALUES('lease:host','host','buyer','seller','east','order_snapshot','2026-11-01');").unwrap();
    c.pragma_update(None, "foreign_keys", "ON").unwrap();
    for (id, kind, product) in [
        ("client-period", "client_host", "host"),
        ("share-period", "share", "old-seat"),
    ] {
        let j = debit(&c, "platform_period", id, "capture", 800, NOV);
        c.execute("INSERT INTO market_platform_contracts(id,product_kind,product_ref,trial_scope_ref,quote_id,
            request_fingerprint,buyer_user_id,provider_user_id,offer_revision,billing_model,cycle_price_minor,renewal_policy,status,created_at,updated_at)
            VALUES(?1,?2,?3,?3,?1,?1,'buyer','seller',1,'calendar_month',100,'manual','active',?4,?4)",
            params![id,kind,product,NOV]).unwrap();
        c.execute("INSERT INTO market_platform_periods(id,contract_id,sequence,period_start,period_end,
            settled_through_at,amount_units,debit_journal_id,debited_at,status,created_at,updated_at)
            VALUES(?1,?1,1,?2,?3,?2,800,?4,?2,'open',?2,?2)",params![id,NOV,DEC,j]).unwrap();
    }
    c.execute_batch("INSERT INTO client_market_terminations(id,installation_id,host_id,contract_id,buyer_user_id,
        provider_user_id,policy_version,rate_bps,period_amount_units,remaining_units,compensation_cap_units,
        reason,responsibility,status,cutoff_at,updated_at)
        VALUES('early','host','host','client-period','buyer','seller',1,0,800,500,0,'cancel','buyer','completed','2026-11-10','2026-11-10');
        INSERT INTO market_service_disputes(id,contract_id,buyer_user_id,provider_user_id,reason_code,status,created_at)
        VALUES('claim','share-period','buyer','seller','other','resolved','2026-11-11');").unwrap();
    for action in [
        "return_unused:1",
        "return_compensation:2",
        "return_disputed:3",
    ] {
        credit(
            &c,
            "buyer",
            "client-period",
            "client_termination",
            "early",
            action,
            120,
            NOV,
        );
    }
    for action in [
        "refund_pending:lot",
        "refund_available:lot",
        "refund_commission_revenue:lot",
        "refund_commission_pending:lot",
    ] {
        credit(
            &c,
            "buyer",
            "share-period",
            "service_dispute",
            "claim",
            action,
            30,
            NOV,
        );
    }
    credit(
        &c,
        "buyer",
        "share-period",
        "platform_termination",
        "share-period",
        "refund_current_month",
        90,
        NOV,
    );
    let items = &view(&c, "buyer", "2026-11")["items"];
    assert_eq!(items.as_array().unwrap().len(), 2);
    for (i, kind, target, title, amount) in [
        (0, "share_seat", "old-seat", "seat-domain", "590"),
        (1, "client_payment", "lease:host", "east", "440"),
    ] {
        assert_eq!(items[i]["kind"], kind);
        assert_eq!(items[i]["targetId"], target);
        assert_eq!(items[i]["title"], title);
        assert_eq!(items[i]["netUnits"], amount);
    }
    assert!(
        view(&c, "seller", "2026-11")["months"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn token_keys_include_supplements_and_refunds_keep_revoked_names_and_escape_csv() {
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "token-funding", OCT);
    c.execute_batch("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,revoked_ms)
        VALUES('old','buyer','h1','=team','1234',1,1,2),('secret','someone','h2','Private name','5678',1,1,NULL);").unwrap();
    for i in 1..=9 {
        let id = format!("token-order-{i}");
        let key = if i <= 7 {
            "old"
        } else if i == 8 {
            "secret"
        } else {
            "lost-200123"
        };
        let hold = reserve_wallet_tx(
            &c,
            "buyer",
            "token_order",
            &id,
            "generation",
            100,
            None,
            NOV,
        )
        .unwrap();
        c.execute("INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,
            started_ms,deadline_ms,status,input_estimate,input_cap,output_cap,reserve_units)
            VALUES(?1,'buyer',?2,?1,'req',?3,'{}',?4,1,2,'active',0,1,1,100)",
            params![id,key,format!("@model-{i}"),hold]).unwrap();
        capture_hold_tx(&c, &hold, 100, "unfulfilled", &id, "token_order", &id, NOV).unwrap();
        debit(&c, "token_order", &id, "supplement", i, NOV);
        if i == 1 {
            credit(&c, "buyer", &id, "token_order", &id, "refund", 101, NOV);
        } else if i == 2 {
            credit(&c, "buyer", &id, "token_order", &id, "refund", 102, DEC);
        }
    }
    let nov = view(&c, "buyer", "2026-11");
    assert!(!nov.to_string().contains("Private name"));
    assert_eq!(nov["items"].as_array().unwrap().len(), 3);
    let first = &nov["items"][0];
    assert_eq!(first["title"], "=team");
    assert_eq!(first["grossUnits"], "728");
    assert_eq!(first["refundUnits"], "101");
    assert_eq!(first["netUnits"], "627");
    assert_eq!(first["models"].as_array().unwrap().len(), 6);
    assert_eq!(first["models"][0]["netUnits"], "107");
    assert_eq!(first["models"][5]["model"], Value::Null);
    assert_eq!(first["models"][5]["netUnits"], "102");
    assert_eq!(nov["items"][1]["title"], "…200123");
    let dec = view(&c, "buyer", "2026-12");
    assert_eq!(dec["items"][0]["title"], "=team");
    assert_eq!(dec["items"][0]["netUnits"], "-102");
    let body = csv::Export::new(c, "buyer".into(), Month::parse("2026-11").unwrap(), false)
        .unwrap()
        .body();
    let data =
        String::from_utf8(axum::body::to_bytes(body, 50000).await.unwrap().to_vec()).unwrap();
    assert_eq!(data.lines().count(), 20);
    assert!(data.contains("\"'=team\",\"'@model-1\""));
    assert!(!data.contains("Private name"));
    assert!(data.contains("\"2026-11-01 00:00:00\",") && !data.contains("+00:00"));
}

#[test]
fn empty_months_invalid_months_month_cap_and_balance_mismatch() {
    let c = crate::test_support::database().unwrap();
    for bad in [
        "0000-01",
        "2026-1",
        "2026-13",
        "2025-00",
        "2025-11-01",
        "9999-12",
        " 2025-10",
        "bad",
    ] {
        assert!(matches!(Month::parse(bad), Err(AppError::BadRequest(_))));
    }
    for year in 1998..=2022 {
        let at = format!("{year}-12-31T23:59:59Z");
        topup(&c, "buyer", &at, &at);
    }
    let v = view(&c, "buyer", "2026-11");
    assert_eq!(v["openingUnits"], v["closingUnits"]);
    assert_eq!(v["spend"]["netUnits"], "0");
    assert_eq!(v["previousNetUnits"], Value::Null);
    assert_eq!(v["months"].as_array().unwrap().len(), 24);
    assert_eq!(v["months"][23], "1999-12");
    c.execute(
        "UPDATE market_wallet_accounts SET posted_units=posted_units+1 WHERE user_id='buyer'",
        [],
    )
    .unwrap();
    assert!(matches!(
        read(&c, "buyer", &Month::parse("2026-11").unwrap()),
        Err(AppError::Internal(_))
    ));
}

#[tokio::test]
async fn endpoints_use_only_the_login_and_reject_invalid_months() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use base64::Engine;
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    let state = proxy_test_state(&proxy_test_config("statement"), Default::default());
    let token = "wallet-statement-login";
    let (mine, theirs) = {
        let c = state.store.conn.lock().await;
        let session = crate::market_finance_auth::test_session(&c, "chen");
        c.execute(
            "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
            params![
                base64::engine::general_purpose::STANDARD.encode(Sha256::digest(token)),
                session.session_id
            ],
        )
        .unwrap();
        topup(&c, "ben", "ben-previous", OCT);
        (
            topup(&c, "chen", "my-funding", DEC),
            topup(&c, "ben", "their-funding", DEC),
        )
    };
    let app = routes().with_state(state);
    for ext in ["", ".csv"] {
        for (login, month, status) in [
            (false, "2026-12", StatusCode::UNAUTHORIZED),
            (true, "9999-01", StatusCode::BAD_REQUEST),
            (true, "2026-13", StatusCode::BAD_REQUEST),
            (true, "2026-12", StatusCode::OK),
        ] {
            // Without any credentials a debug build signs in the developer.
            let bearer = if login { token } else { "expired-login" };
            let request = Request::builder()
                .uri(format!(
                    "/v1/market-wallet/statement{ext}?month={month}&userId=ben&locale=en"
                ))
                .header("authorization", format!("Bearer {bearer}"));
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            if status == StatusCode::OK {
                assert_eq!(response.headers()["cache-control"], "private, no-store");
                let body = String::from_utf8(
                    to_bytes(response.into_body(), 10000)
                        .await
                        .unwrap()
                        .to_vec(),
                )
                .unwrap();
                assert!(!body.contains('@') && !body.contains(&theirs));
                if ext.is_empty() {
                    let v: Value = serde_json::from_str(&body).unwrap();
                    assert_eq!(v["topupUnits"], "8640000");
                    assert_eq!(v["openingUnits"], "0");
                    assert_eq!(v["months"], json!(["2026-12"]));
                } else {
                    assert!(body.contains(&mine) && body.starts_with("\u{feff}Time (UTC)"));
                    assert_eq!(body.lines().count(), 2);
                }
            }
        }
    }
}

#[test]
fn statement_uses_indexed_postings_journals_and_orders() {
    let c = crate::test_support::database().unwrap();
    for view in [View::Month, View::Previous, View::Export] {
        let sql = entries_sql(view);
        assert_eq!(
            sql.contains("share_daily_settlements"),
            view == View::Export
        );
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap()
            .query_map(
                params!["buyer", "2026-10", "", "2026-11", i64::MAX, 512],
                |r| r.get::<_, String>(3),
            )
            .unwrap()
            .collect::<db::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        if view == View::Export {
            assert_settlement_lookup(&plan);
        }
        for index in [
            "wallet_statement_postings",
            "wallet_statement_journals",
            "wallet_statement_orders",
        ] {
            if index == "wallet_statement_orders" && view == View::Previous {
                continue;
            }
            assert!(
                plan.lines()
                    .any(|l| l.contains("SEARCH") && l.contains(index)),
                "{plan}"
            );
        }
    }
}

#[tokio::test]
async fn fifty_thousand_orders_group_in_sql_and_export_limit_precedes_stream() {
    use http_body_util::BodyExt;
    let c = crate::test_support::database().unwrap();
    topup(&c, "buyer", "initial-balance", OCT);
    c.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000)
        INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,amount_units,remaining_units,status,created_at,updated_at)
        SELECT 'hold-'||i,'buyer','USD','token_order','order-'||i,'generation',1,0,'captured','2026-11-01','2026-11-01' FROM n;
        INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,
            started_ms,deadline_ms,status,input_estimate,input_cap,output_cap,reserve_units)
        SELECT source_id,user_id,'key',source_id,'req','model','{}',id,1,2,'active',0,1,1,1 FROM market_wallet_holds;
        INSERT INTO market_journal_transactions(id,source_kind,source_id,action,asset_code,fingerprint,created_at)
        SELECT lower(hex(randomblob(16))),'token_order',o.id,a.action,'USD','fixture','2026-11-01T00:00:00Z'
        FROM token_market_orders o CROSS JOIN (SELECT 'capture' AS action UNION ALL SELECT 'supplement') a;
        INSERT INTO market_journal_postings(id,journal_id,account_kind,subject_id,asset_code,signed_units,created_at)
        SELECT id||'w',id,'wallet_available','buyer','USD',1,created_at FROM market_journal_transactions WHERE source_kind='token_order'
        UNION ALL SELECT id||'u',id,'unfulfilled',source_id,'USD',-1,created_at FROM market_journal_transactions WHERE source_kind='token_order';
        INSERT INTO market_journal_seals(journal_id,posting_count,sealed_at)
        SELECT id,2,created_at FROM market_journal_transactions WHERE source_kind='token_order';
        UPDATE market_wallet_accounts SET posted_units=posted_units-100000 WHERE user_id='buyer';").unwrap();
    let month = Month::parse("2026-11").unwrap();
    let reader = c.open_reader().unwrap();
    let start = std::time::Instant::now();
    let v = read(&reader, "buyer", &month).unwrap();
    eprintln!(
        "50,000 Token orders, 100,000 postings: {:?}",
        start.elapsed()
    );
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["spend"]["netUnits"], "100000");
    let mut body = csv::Export::new(reader, "buyer".into(), month, false)
        .unwrap()
        .body();
    let _header = body.frame().await.unwrap().unwrap();
    let batch = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(batch.iter().filter(|b| **b == b'\n').count(), 512);
    // Writes can proceed between chunks. The in-flight export excludes new rows.
    topup(&c, "buyer", "backdated-topup", NOV);
    assert!(matches!(
        csv::Export::new(c, "buyer".into(), Month::parse("2026-11").unwrap(), false),
        Err(AppError::Coded {
            code: "WALLET_CSV_LIMIT",
            ..
        })
    ));
}
