use super::*;
use crate::market_payments::owner_actions::record_action_tx;
use crate::market_wallet::{
    credit_manual_topup_tx, credit_verified_topup_tx, reverse_topup_credit_tx,
};

const AT: &str = "2026-12-01T10:00:00Z";

fn range(offset: &str) -> Range {
    serde_json::from_value::<Request>(
        json!({"from":"2026-12-01","to":"2026-12-01","offset":offset}),
    )
    .unwrap()
    .range()
    .unwrap()
}

fn fixture(c: &Connection) {
    crate::market_finance_auth::test_session(c, "buyer");
    for kind in ["perpay", "binance_pay", "dujiaopay"] {
        c.execute("INSERT INTO market_payment_channels(id,gateway_kind,display_name,current_revision,created_at,updated_at)
            VALUES(?1,?1,?1,1,'t','t')",params![kind]).unwrap();
        c.execute("INSERT INTO market_payment_channel_revisions(channel_id,revision,merchant_id,merchant_fingerprint,api_key_id,
            api_secret_ciphertext,api_secret_nonce,webhook_secret_ciphertext,webhook_secret_nonce,key_version,created_at)
            VALUES(?1,1,?1,?1,?1,'c','n','c','n',1,'t')",params![kind]).unwrap();
    }
}

fn order(c: &Connection, id: &str, chain: &str, token: &str) {
    let kind = match chain {
        "perpay" | "binance_pay" => chain,
        _ => "dujiaopay",
    };
    c.execute("INSERT INTO market_topup_orders(id,user_id,channel_id,channel_revision,merchant_fingerprint,
        merchant_order_id,gateway_order_id,idempotency_key,request_fingerprint,amount_minor,credit_amount_minor,
        platform_fee_minor,gateway_cost_minor,status,created_at,updated_at,gateway_chain,gateway_token_id)
        VALUES(?1,'buyer',?2,1,?2,'mer-'||?1,'gw-'||?1,?1,'f',1000,980,20,13,'review_required',?3,?3,?4,?5)",
        params![id,kind,AT,chain,token]).unwrap();
}

fn credit(c: &Connection, id: &str, amount: &str, manual: bool, at: &str) {
    let post = if manual {
        credit_manual_topup_tx
    } else {
        credit_verified_topup_tx
    };
    let j = post(c, "buyer", id, 1000, id, at).unwrap();
    if manual {
        record_action_tx(
            c,
            id,
            "credit_manual_claim",
            "owner",
            1000,
            0,
            id,
            "verified",
            &j.id,
            at,
        )
        .unwrap();
    }
    if id == "alipay" {
        c.execute(
            "INSERT OR IGNORE INTO market_perpay_orders(order_id) VALUES(?1)",
            params![id],
        )
        .unwrap();
        c.execute("INSERT INTO market_perpay_receipts VALUES(?1,'perpay','gw-alipay',7180,7180,'INFERRED',0,1,?1,?2)",params![id,at]).unwrap();
    } else {
        c.execute("INSERT INTO market_topup_receipts(order_id,chain,token_id,tx_id,settled_amount,confirmations,receipt_fingerprint,observed_at)
            SELECT id,gateway_chain,gateway_token_id,'0xABC123'||id,?2,1,id,?3 FROM market_topup_orders WHERE id=?1",params![id,amount,at]).unwrap();
    }
    c.execute("UPDATE market_topup_orders SET status='credited',credited_journal_id=?2,updated_at=?3 WHERE id=?1",params![id,j.id,at]).unwrap();
}

fn reverse(c: &Connection, id: &str, minor: i64, at: &str) {
    let (j, short) = reverse_topup_credit_tx(c, "buyer", id, minor, "refund1", at).unwrap();
    record_action_tx(
        c,
        id,
        "reverse_external_refund",
        "owner",
        minor,
        short,
        "refund1",
        "returned",
        &j.id,
        at,
    )
    .unwrap();
}

#[tokio::test]
async fn day_reconciles_and_csv_matches_postings() {
    let c = crate::test_support::database().unwrap();
    fixture(&c);
    for (id, chain, token, amount) in [
        ("alipay", "perpay", "CNY", ""),
        ("usdt", "binance_pay", "binance-usdt", "10"),
        ("usdc", "binance_pay", "binance-usdc", "10.01"),
        ("one", "ethereum", "ethereum-eth", "0.1"),
        ("two", "ethereum", "ethereum-eth", "0.2"),
        ("three", "ethereum", "ethereum-eth", "0.000000000000000001"),
        ("manual", "tron", "tron-usdt", "10.9"),
    ] {
        order(&c, id, chain, token);
        credit(&c, id, amount, id == "manual", AT);
    }
    order(&c, "old", "perpay", "CNY");
    let id = crate::market_payments::correction::create_tx(
        &c, "old", "perpay", "CNY", "71.00", 980, 20, AT,
    )
    .unwrap();
    credit(&c, &id, "71.00", true, AT);
    reverse(&c, "manual", 250, AT);
    let v = summary(&c, range("0")).unwrap();
    let groups = v["days"][0]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 5);
    for (token, raw, n, refund) in [
        ("binance-usdt", "10", 1, 0),
        ("binance-usdc", "10.01", 1, 0),
        ("CNY", "142.8", 2, 0),
        ("ethereum-eth", "0.300000000000000001", 3, 0),
        ("tron-usdt", "10.9", 1, 250),
    ] {
        let group = groups.iter().find(|g| g["token"] == token).unwrap();
        assert_eq!(group["original"], raw);
        assert_eq!(
            group["totals"],
            json!({"count":n+i32::from(refund>0),"grossMinor":1000*n,
            "creditMinor":980*n,"feeMinor":20*n,"reversedMinor":refund})
        );
    }
    let net:i64=c.query_row("SELECT sum(signed_units) FROM market_journal_postings p JOIN market_journal_transactions j ON j.id=p.journal_id
        WHERE account_kind='owner_clearing' AND source_kind='topup'",[],|r|r.get(0)).unwrap();
    assert_eq!(
        net,
        (v["total"]["grossMinor"].as_i64().unwrap()
            - v["total"]["reversedMinor"].as_i64().unwrap())
            * MONEY_UNITS_PER_MINOR
    );
    let detail = Rows::new(range("0"), true)
        .batch(&c, Some(("tron", "tron-usdt")), 51)
        .unwrap();
    assert_eq!(detail.len(), 2);
    assert!(
        detail
            .iter()
            .all(|r| r.manual && r.total_reversed_minor == 250)
    );
    assert_eq!(detail[0].original, None);
    let body = export(c, range("0"), true).unwrap();
    let csv =
        String::from_utf8(axum::body::to_bytes(body, 100_000).await.unwrap().to_vec()).unwrap();
    assert!(csv.starts_with("\u{feff}记账时间"));
    assert_eq!(
        csv.lines().count(),
        v["total"]["count"].as_u64().unwrap() as usize + 1
    );
    assert!(csv.contains("\"mer-old\",\"gw-old\"") && csv.contains("buyer@example.test"));
}

#[test]
fn local_midnight_and_later_full_reversal() {
    for (offset, before, after) in [
        (
            "480",
            "2026-12-01T15:59:59.999Z",
            "2026-12-01T16:00:00+00:00",
        ),
        ("-300", "2026-12-02T04:59:59Z", "2026-12-02T05:00:00.001Z"),
    ] {
        let c = crate::test_support::database().unwrap();
        fixture(&c);
        for (id, time) in [("first", before), ("second", after)] {
            order(&c, id, "tron", "tron-usdt");
            credit(&c, id, "10", false, time);
        }
        reverse(&c, "first", 1000, after);
        let q: Request =
            serde_json::from_value(json!({"from":"2026-12-01","to":"2026-12-03","offset":offset}))
                .unwrap();
        let data = summary(&c, q.range().unwrap()).unwrap();
        let days = &data["days"];
        assert_eq!(days[0], json!({"date":"2026-12-03","groups":[],"costs":[]}));
        assert_eq!(days[1]["groups"][0]["totals"]["reversedMinor"], 1000);
        assert_eq!(days[1]["groups"][0]["original"], "10");
        assert_eq!(days[2]["groups"][0]["totals"]["count"], 1);
        assert_eq!(days[2]["groups"][0]["totals"]["reversedMinor"], 0);
        assert_eq!(summary(&c, range(offset)).unwrap()["total"]["count"], 1);
    }
}

#[test]
fn client_cover_is_one_cost_and_never_a_receipt() {
    let c = crate::test_support::database().unwrap();
    let before = summary(&c, range("0")).unwrap();
    for inserted in [true, false] {
        let j =
            crate::market_wallet::credit_client_cover_tx(&c, "seller", 120, "segment", AT).unwrap();
        assert_eq!(j.inserted, inserted);
    }
    let report = summary(&c, range("0")).unwrap();
    assert_eq!(report["total"], before["total"]);
    assert_eq!(
        report["costs"],
        json!([{"kind":"cover","count":1,"units":"120"}])
    );
    assert_eq!(report["days"][0]["costs"], report["costs"]);
}

#[test]
fn downtime_covers_and_reversal_shortfalls_stay_out_of_receipts() {
    let c = crate::test_support::database().unwrap();
    fixture(&c);
    order(&c, "topup", "tron", "tron-usdt");
    credit(&c, "topup", "10", false, AT);
    // Everything is in use, so the platform bears the whole reversal.
    crate::market_wallet::reserve_wallet_tx(
        &c,
        "buyer",
        "test",
        "spent",
        "test",
        980 * MONEY_UNITS_PER_MINOR,
        None,
        AT,
    )
    .unwrap();
    let (j, short) = reverse_topup_credit_tx(&c, "buyer", "topup", 1000, "refund1", AT).unwrap();
    assert_eq!(short, 980, "{}", j.id);
    let receipts = summary(&c, range("0")).unwrap();
    for (source, units, at) in [
        ("lot:1", 123, AT),
        ("lot:2", 86_400, AT),
        ("lot:3", 5, "2026-12-02T00:00:00Z"),
    ] {
        crate::market_wallet::credit_daily_cover_tx(&c, "seller", units, source, at).unwrap();
    }
    let v = summary(&c, range("0")).unwrap();
    assert_eq!(v["days"][0]["groups"], receipts["days"][0]["groups"]);
    assert_eq!(v["total"], receipts["total"]);
    let shortfall =
        json!({"kind":"shortfall","count":1,"units":(980*MONEY_UNITS_PER_MINOR).to_string()});
    assert_eq!(receipts["costs"], json!([shortfall]));
    let expected = json!([{"kind":"cover","count":2,"units":"86523"}, shortfall]);
    assert_eq!(v["days"][0]["costs"], expected);
    assert_eq!(v["costs"], expected);
    // All days together match the overview.
    let q: Request =
        serde_json::from_value(json!({"from":"2026-12-01","to":"2026-12-02","offset":"0"}))
            .unwrap();
    let all = summary(&c, q.range().unwrap()).unwrap();
    let overview =
        serde_json::to_value(crate::market_payments::admin_finance::overview_tx(&c).unwrap())
            .unwrap();
    assert_eq!(all["costs"][0]["units"], "86528");
    assert_eq!(overview["platformCoverUnits"], "86528");
    assert_eq!(
        overview["ownerLossUnits"],
        (980 * MONEY_UNITS_PER_MINOR + 86_528).to_string()
    );
    let plan = c
        .prepare(&format!("EXPLAIN QUERY PLAN {COSTS}"))
        .unwrap()
        .query_map(params!["2026-12-01", "2026-12-02"], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<db::Result<Vec<_>>>()
        .unwrap()
        .join("\n");
    assert!(
        plan.contains("created_at>") && !plan.contains("SCAN"),
        "{plan}"
    );
}

#[test]
fn a_paid_gateway_order_without_a_topup_is_pending_until_handled() {
    let c = crate::test_support::database().unwrap();
    c.execute("INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
        VALUES('c','gateway_orphan_paid_order','gateway_order','m:do_1','open',?1)",params![AT]).unwrap();
    let p = pending(&c, &range("0")).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0]["chain"], "unmatched");
    assert_eq!(
        (p[0]["count"].as_i64(), &p[0]["original"]),
        (Some(1), &Value::Null)
    );
    c.execute(
        "UPDATE market_finance_reconciliation_cases SET status='resolved',resolved_at=?1",
        params![AT],
    )
    .unwrap();
    assert!(pending(&c, &range("0")).unwrap().is_empty());
}

#[test]
fn pending_excludes_returned_ignored_and_credited() {
    let c = crate::test_support::database().unwrap();
    fixture(&c);
    order(&c, "alipay", "perpay", "CNY");
    order(&c, "chain", "tron", "tron-usdt");
    c.execute("INSERT INTO market_perpay_orders(order_id,received_fen,payment_status,review_reason,checked_at)
        VALUES('alipay',5000,'CONFIRMED','perpay_manual',?1)",params![AT]).unwrap();
    c.execute("INSERT INTO market_topup_gateway_observations(id,order_id,source,gateway_status,evidence_flags_json,evidence_sha256,first_observed_at,last_observed_at)
        VALUES('obs','chain','reconcile','paid','[]','hash',?1,?1)",params![AT]).unwrap();
    c.execute_batch("INSERT INTO market_binance_pay_accounts(id,channel_id,label,binance_uid,key_version,
        api_key_ciphertext,api_key_nonce,api_secret_ciphertext,api_secret_nonce,proxy_ciphertext,proxy_nonce,
        api_key_hint,proxy_hint,verified_at,created_at,updated_at)
        VALUES('a','binance_pay','test','uid',1,'c','n','c','n','c','n','hint','hint','t','t','t');").unwrap();
    for (key, status) in [
        ("tr1", "unmatched"),
        ("tr2", "ignored"),
        ("tr3", "ignored"),
        ("tr4", "review"),
    ] {
        c.execute("INSERT INTO market_binance_pay_transfers(account_id,binance_order_id,order_type,currency,
            amount_text,transaction_time_ms,status,first_seen_at,updated_at,order_id,outcome,outcome_reference,outcome_at)
            VALUES('a',?1,'C2C','USDC','1.5',?2,?3,?4,?4,iif(?1='tr1',NULL,'chain'),
            iif(?1='tr3','refunded',NULL),iif(?1='tr3','return1',NULL),iif(?1='tr3',?4,NULL))",
            params![key,range("0").start_ms+1000,status,AT]).unwrap();
    }
    let p = pending(&c, &range("0")).unwrap();
    assert_eq!(p.len(), 3);
    assert_eq!(p[0]["count"], 2);
    assert_eq!(p[0]["original"], "3");
    assert_eq!(p[1]["original"], "50");
    assert_eq!(p[2]["orders"], json!(["chain"]));
    assert_eq!(p[2]["original"], Value::Null);
    assert_eq!(
        lookup(
            &c,
            Search {
                q: Some("tr4".into()),
                order_id: None
            },
            false
        )
        .unwrap()[0]["orderId"],
        "chain"
    );
    credit(&c, "alipay", "", false, AT);
    credit(&c, "chain", "10", false, AT);
    c.execute(
        "UPDATE market_binance_pay_transfers SET status='matched' WHERE binance_order_id='tr4'",
        [],
    )
    .unwrap();
    let p = pending(&c, &range("0")).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0]["count"], 1);
}

#[test]
fn literal_prefix_and_exact_reference_search() {
    let c = crate::test_support::database().unwrap();
    fixture(&c);
    order(&c, "order1", "ethereum", "ethereum-eth");
    credit(&c, "order1", "0.1", true, AT);
    c.execute("UPDATE market_topup_orders SET payment_report_reference='0xhint12345678901234' WHERE id='order1'",[]).unwrap();
    // Paid on chain, still in review: only the verification evidence has the hash.
    order(&c, "stuck", "ethereum", "ethereum-eth");
    c.execute("INSERT INTO market_chain_verification_evidence VALUES('e','stuck','ethereum','ethereum-eth','0xDEF789','r','1','{}','{}','f',?1)",params![AT]).unwrap();
    let find = |s: &str, owner| {
        lookup(
            &c,
            Search {
                q: Some(s.into()),
                order_id: None,
            },
            owner,
        )
    };
    for q in [
        "order1",
        "mer-order1",
        "gw-order1",
        "abc123ORDER1",
        "0XAbc123order1",
    ] {
        let hits = find(q, false).unwrap();
        assert_eq!(hits.len(), 1, "{q}");
        assert_eq!(hits[0]["manual"], true);
        assert_eq!(hits[0]["creditedAt"], AT);
        assert!(!hits[0].to_string().contains("hint"));
    }
    assert_eq!(find("def789", false).unwrap()[0]["orderId"], "stuck");
    assert!(matches!(find("bu", true), Err(AppError::BadRequest(_))));
    for q in [
        "mer-ord",
        "gw-ord",
        "abc123",
        "bu%",
        "bu_",
        "hint12345678901234",
    ] {
        assert!(find(q, false).unwrap().is_empty(), "{q}");
    }
    for q in ["BUY", "buyer@"] {
        assert_eq!(find(q, false).unwrap().len(), 2, "{q}");
    }
    assert_eq!(
        find("HINT12345678901234", true).unwrap()[0]["buyerMatch"],
        true
    );
}

#[test]
fn index_plan_csv_escape_and_limit_before_stream() {
    let c = crate::test_support::database().unwrap();
    for detail in [true, false] {
        let plan = c
            .prepare(&format!("EXPLAIN QUERY PLAN {}", entries_sql(detail)))
            .unwrap()
            .query_map(
                params![
                    "2026-12-01",
                    "2026-12-02",
                    i64::MAX,
                    "2026-12-02",
                    i64::MAX,
                    "tron",
                    "tron-usdt",
                    51
                ],
                |r| r.get::<_, String>(3),
            )
            .unwrap()
            .collect::<db::Result<Vec<_>>>()
            .unwrap()
            .join("\n");
        assert!(
            plan.lines().any(|line| line.contains("SEARCH")
                && line.contains("idx_market_journal_postings_subject")
                && line.contains("created_at>")),
            "{plan}"
        );
    }
    for value in ["=1", " +1", "-1", "@x", "\tx", "\rline", "\nline"] {
        let mut out = String::new();
        csv_text(&mut out, value);
        assert!(out.starts_with("\"'") && !out.contains(['\n', '\r']));
    }
    c.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001)
        INSERT INTO market_journal_transactions(id,source_kind,source_id,action,asset_code,fingerprint,created_at)
        SELECT 'j'||i,'topup','o'||i,'credit','USD','test','2026-12-01T12:00:00Z' FROM n;
        INSERT INTO market_journal_postings(id,journal_id,account_kind,subject_id,asset_code,signed_units,created_at)
        SELECT id,id,'owner_clearing','owner','USD',86400,created_at FROM market_journal_transactions WHERE source_kind='topup';").unwrap();
    assert!(matches!(
        export(c, range("0"), false),
        Err(AppError::Coded {
            code: "RECEIPTS_CSV_LIMIT",
            ..
        })
    ));
}

#[test]
fn token_differences_compare_settlement_not_a_legitimate_shortfall() {
    let c = crate::test_support::database().unwrap();
    c.execute_batch("INSERT INTO market_wallet_holds(id,user_id,asset_code,source_kind,source_id,purpose,amount_units,remaining_units,status,created_at,updated_at)
        VALUES('h','buyer','USD','token_order','tm','generation',864000,0,'captured','t','t');
        INSERT INTO token_market_audit(seq,actor,action,subject,details_json,created_ms)
        VALUES(1,'test','settle','tm','{\"due\":100,\"paid\":0,\"fee\":0}',1);
        INSERT INTO token_market_orders(id,buyer,key_id,idem,request_hash,model,terms_json,hold_id,
            started_ms,deadline_ms,status,input_estimate,input_cap,output_cap,reserve_units,settlement_seq,due_units,settled_ms)
        VALUES('tm','buyer','key','id','req','model','{}','h',1,2,'success',0,1,1,1,1,150,2);
        INSERT INTO market_finance_reconciliation_cases(id,code,object_kind,object_id,status,created_at)
        VALUES('c','token_order_mismatch','token_order','tm','open','t');").unwrap();
    assert_eq!(
        differences(&c, &["tm"]).unwrap()["tm"],
        json!({"kind":"due","expected":"150","actual":"100"})
    );
}

#[tokio::test]
async fn route_permissions_dates_and_private_reference() {
    use crate::proxy::tests::{proxy_test_config, proxy_test_state};
    use base64::Engine;
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;
    let mut config = proxy_test_config("receipts");
    config.router_owner_email = Some("router@example.test".into());
    for name in ["router", "admin"] {
        config.admin_emails.insert(format!("{name}@example.test"));
    }
    let state = proxy_test_state(&config, Default::default());
    {
        let c = state.store.conn.lock().await;
        fixture(&c);
        for name in ["router", "admin", "member"] {
            let session = crate::market_finance_auth::test_session(&c, name);
            let hash = base64::engine::general_purpose::STANDARD
                .encode(Sha256::digest(format!("test-{name}")));
            c.execute(
                "UPDATE user_sessions SET access_token_hash=?1 WHERE id=?2",
                params![hash, session.session_id],
            )
            .unwrap();
        }
        order(&c, "match", "tron", "tron-usdt");
        credit(&c, "match", "10", false, AT);
        c.execute("UPDATE market_topup_orders SET payment_report_reference='privatehint123456' WHERE id='match'",[]).unwrap();
    }
    let app = routes().with_state(state);
    let valid = "?from=2026-12-01&to=2026-12-01&offset=0";
    let details = format!("/entries{valid}&chain=tron&token=tron-usdt");
    let csv = format!(".csv{valid}&locale=en");
    let hint = "/search?q=privatehint123456";
    for (user, path, status) in [
        ("member", valid, 403),
        ("member", &details, 403),
        ("member", hint, 403),
        ("admin", valid, 200),
        ("admin", &details, 200),
        ("admin", &csv, 403),
        ("router", &csv, 200),
        ("admin", hint, 200),
        ("router", hint, 200),
        ("admin", "/search?q=ab", 400),
        ("admin", "?from=2026-12-01&to=2026-11-30&offset=0", 400),
        ("admin", "?from=2026-09-01&to=2026-12-02&offset=0", 400),
        ("admin", "?from=2026-12-01&to=2026-12-01&offset=841", 400),
    ] {
        let req = axum::http::Request::builder()
            .uri(format!("/v1/admin/market-finance/receipts{path}"))
            .header("authorization", format!("Bearer test-{user}"))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status().as_u16(), status, "{user} {path}");
        if status == 200 {
            assert_eq!(response.headers()["cache-control"], "private, no-store");
            let text = String::from_utf8(
                axum::body::to_bytes(response.into_body(), 10000)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            assert!(!text.contains("privatehint"));
            if path == hint {
                assert_eq!(text == "[]", user == "admin");
            }
            if path == csv {
                assert!(text.starts_with("\u{feff}Posted (UTC)") && text.lines().count() == 2);
            }
        }
    }
}
