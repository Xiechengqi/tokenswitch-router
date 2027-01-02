use super::*;
use crate::token_market::{
    inference::tests::{issue, market_state, payload},
    spend_tests::daily,
};

const USD: i64 = 100 * crate::market_common::MONEY_UNITS_PER_MINOR;
const DAY: i64 = 86_400_000;

async fn get(state: &ServerState, key: &str, path: &str, status: u16) -> Value {
    let mut request = Request::builder().uri(path);
    if !key.is_empty() {
        request = if path.starts_with("/v1beta/") {
            request.header("x-goog-api-key", key)
        } else {
            request.header(header::AUTHORIZATION, format!("Bearer {key}"))
        };
    }
    let response = handle(state.clone(), request.body(Body::empty()).unwrap()).await;
    assert_eq!(response.status().as_u16(), status, "{path}");
    assert!(
        response.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    let body = payload(response).await;
    let text = body.to_string();
    assert!(!text.contains('@') && !text.contains("buyer") && !text.contains("tm_live_"));
    body
}

fn wallet(c: &Connection, posted: i64, held: i64) {
    crate::market_wallet::ensure_wallet_tx(c, "buyer", &time(now()).unwrap()).unwrap();
    c.execute(
        "UPDATE market_wallet_accounts SET posted_units=?1,held_units=?2 WHERE user_id='buyer'",
        params![posted, held],
    )
    .unwrap();
}

#[tokio::test]
async fn capped_reports_hide_wallet_and_agree_to_the_microdollar() {
    let state = market_state();
    let (id, key) = issue(&state).await;
    let (other, _) = issue(&state).await;
    let ts = now();
    {
        let c = state.store.conn.lock().await;
        wallet(&c, 90 * USD, USD);
        c.execute(
            "UPDATE token_market_keys SET limit_units=?2,expires_ms=?3 WHERE id=?1",
            params![id, 5 * USD, ts + DAY],
        )
        .unwrap();
        daily(&c, "key", &id, ts / DAY, 2 * USD + 13);
        daily(&c, "key", &other, ts / DAY, 10 * USD);
    }
    for prefix in ["", "/v1"] {
        let balance = get(&state, &key, &format!("{prefix}/user/balance"), 200).await;
        assert_eq!(
            balance,
            json!({"is_available":true,"is_active":true,"balance":2.999998,
            "balance_infos":[{"currency":"USD","total_balance":"2.999998","granted_balance":"0","topped_up_balance":"2.999998"}]})
        );
        let billing = format!("{prefix}/dashboard/billing");
        let sub = get(&state, &key, &format!("{billing}/subscription"), 200).await;
        assert_eq!(
            sub,
            json!({"object":"billing_subscription","has_payment_method":true,
            "soft_limit_usd":4.999999,"hard_limit_usd":4.999999,"system_hard_limit_usd":4.999999,
            "access_until":(ts + DAY) / 1000})
        );
        let usage = get(
            &state,
            &key,
            &format!("{billing}/usage?start_date=2000-01-01&end_date=2000-01-02"),
            200,
        )
        .await;
        assert_eq!(usage, json!({"object":"list","total_usage":200.0001}));
        let left = sub["hard_limit_usd"].as_f64().unwrap()
            - usage["total_usage"].as_f64().unwrap() / 100.0;
        assert!((left - balance["balance"].as_f64().unwrap()).abs() < 1e-10);
    }
    assert_eq!(
        get(&state, &key, "/v1/usage", 200).await,
        json!({"isValid":true,"planName":"TokenSwitch","unit":"USD","remaining":2.999998,
            "quota":{"limit":5.0,"used":2.000001,"remaining":2.999998,"unit":"USD"}})
    );
    assert_eq!(
        get(&state, &key, "/v1/credits", 200).await,
        json!({"data":{"total_credits":4.999999,"total_usage":2.000001}})
    );
    let _ = std::fs::remove_file(&state.config.database.path);
}

#[tokio::test]
async fn reports_follow_wallet_holds_and_never_return_negative_credit() {
    let state = market_state();
    let (id, key) = issue(&state).await;
    {
        let c = state.store.conn.lock().await;
        wallet(&c, 7 * USD, 3 * USD);
        daily(&c, "key", &id, now() / DAY, USD);
        daily(
            &c,
            "key",
            &id,
            keys::Period::Month.window(now()).0 - 1,
            9 * USD,
        );
    }
    assert_eq!(
        get(&state, &key, "/v1/usage", 200).await,
        json!({"isValid":true,"planName":"TokenSwitch","unit":"USD","remaining":4.0})
    );
    assert_eq!(
        get(&state, &key, "/v1/credits", 200).await["data"],
        json!({"total_credits":5.0,"total_usage":1.0})
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE token_market_keys SET limit_units=?1",
            params![20 * USD],
        )
        .unwrap();
    let usage = get(&state, &key, "/v1/usage", 200).await;
    assert_eq!(
        usage["quota"],
        json!({"limit":20.0,"used":1.0,"remaining":4.0,"unit":"USD"})
    );
    let sub = get(&state, &key, "/dashboard/billing/subscription", 200).await;
    assert_eq!(sub["hard_limit_usd"], 5.0);
    assert_eq!(sub["access_until"], 0);

    for change in [
        "UPDATE token_market_keys SET limit_units=864000",
        "UPDATE token_market_keys SET limit_units=NULL;
         UPDATE market_wallet_accounts SET posted_units=0,held_units=0",
        // Current wallets forbid overdrafts. Simulate a negative legacy snapshot.
        "PRAGMA ignore_check_constraints=ON;
         UPDATE market_wallet_accounts SET posted_units=-1;
         PRAGMA ignore_check_constraints=OFF",
    ] {
        state.store.conn.lock().await.execute_batch(change).unwrap();
        let balance = get(&state, &key, "/user/balance", 200).await;
        assert_eq!(balance["balance"], 0.0);
        assert_eq!(balance["is_available"], false);
        assert_eq!(get(&state, &key, "/v1/usage", 200).await["isValid"], false);
    }
    let _ = std::fs::remove_file(&state.config.database.path);
}

#[tokio::test]
async fn only_capped_keys_follow_the_configured_utc_period() {
    use keys::Period::*;
    let state = market_state();
    let (id, key) = issue(&state).await;
    let c = state.store.conn.lock().await;
    let ts = 1_800_000_000_000;
    let (buyer, _) = lookup(&c, &hash(&key)).unwrap().unwrap();
    let mut rules = keys::usable_tx(&c, &id, ts).unwrap();
    daily(&c, "key", &id, Month.window(ts).0 - 1, 4 * USD);
    daily(&c, "key", &id, ts / DAY - 1, 2 * USD);
    daily(&c, "key", &id, ts / DAY, USD);
    for (period, limit, used) in [
        (Day, Some(9 * USD), 1.0),
        (Month, Some(9 * USD), 3.0),
        (Total, Some(9 * USD), 7.0),
        (Day, None, 3.0),
    ] {
        rules.limit_period = period;
        rules.limit_units = limit;
        let credits = balance(&c, &buyer, &rules, ts, Format::Credits).unwrap();
        assert_eq!(credits["data"]["total_usage"], used);
    }
    drop(c);
    let _ = std::fs::remove_file(&state.config.database.path);
}

#[tokio::test]
async fn paused_expired_and_revoked_keys_cannot_read_reports_or_models() {
    let state = market_state();
    let (_, key) = issue(&state).await;
    assert_eq!(
        get(&state, "tm_live_wrong", "/user/balance", 401).await["error"]["code"],
        "api_key_invalid"
    );
    for (change, code) in [
        ("paused=1", "api_key_invalid"),
        ("paused=0,expires_ms=1", "api_key_expired"),
        ("expires_ms=NULL,revoked_ms=1", "api_key_revoked"),
    ] {
        state
            .store
            .conn
            .lock()
            .await
            .execute(&format!("UPDATE token_market_keys SET {change}"), [])
            .unwrap();
        for path in [
            "/v1/models",
            "/v1/models/m",
            "/v1beta/models",
            "/user/balance",
            "/v1/usage",
            "/v1/credits",
        ] {
            assert_eq!(get(&state, &key, path, 401).await["code"], code);
        }
    }
    let _ = std::fs::remove_file(&state.config.database.path);
}

#[tokio::test]
async fn model_details_and_gemini_follow_the_same_scope_and_price_cap() {
    let state = market_state();
    let (_, key) = issue(&state).await;
    assert_eq!(
        get(&state, &key, "/v1beta/models", 200).await,
        json!({"models":[]})
    );
    state
        .store
        .conn
        .lock()
        .await
        .execute_batch(
            r#"
        INSERT INTO token_market_api_rules VALUES('','{"codex":["responses"],"gemini":["gemini"]}');
        INSERT INTO token_market_products VALUES
          ('org/chat+v2','gpt-6.3-astra',1,'{"codex":100000}',1),
          ('gem','gpt-6.3-astra',1,'{"gemini":100000}',1),
          ('costly','gpt-6.3-astra',1,'{"gemini":200000}',1),
          ('hidden','gpt-6.3-astra',1,'{"gemini":100000}',1);
        UPDATE token_market_keys SET max_coefficient_ppm=100000,
          scope_json='{"codex":null,"gemini":["gem","costly"]}';
    "#,
        )
        .unwrap();
    let list = get(&state, &key, "/v1/models", 200).await;
    let items = list["data"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1]["id"], "org/chat+v2");
    assert!(items[1].get("context_length").is_none());
    assert_eq!(
        get(&state, &key, "/v1/models?client_version=%20", 200).await,
        list
    );
    let manifest = get(&state, &key, "/v1/models?client_version=0.169.0", 200).await;
    let names = manifest["models"].as_array().unwrap();
    assert_eq!(names.len(), 1);
    assert_eq!(names[0]["slug"], "org/chat+v2");
    assert_eq!(names[0]["context_window"], 272000);
    assert_eq!(names[0]["shell_type"], "shell_command");
    assert_eq!(names[0]["input_modalities"], json!(["text", "image"]));
    get(&state, &key, "/v1/models/gem?client_version=v", 404).await;
    for path in ["/v1/models/org/chat+v2", "/v1/models/org%2Fchat%2Bv2"] {
        assert_eq!(get(&state, &key, path, 200).await, items[1]);
    }
    for name in ["missing", "hidden", "costly", "org%252Fchat%2Bv2", "%ff"] {
        let error = get(&state, &key, &format!("/v1/models/{name}"), 404).await;
        assert_eq!(error["error"]["code"], "model_not_found");
    }
    let item = json!({"name":"models/gem","displayName":"gem",
        "supportedGenerationMethods":["generateContent","streamGenerateContent"]});
    assert_eq!(
        get(&state, &key, "/v1beta/models", 200).await,
        json!({"models":[item]})
    );
    assert_eq!(get(&state, &key, "/v1beta/models/gem", 200).await, item);
    assert_eq!(
        get(&state, &key, "/v1beta/models/org/chat+v2", 404).await["error"]["status"],
        "NOT_FOUND"
    );
    assert_eq!(
        get(&state, "", &format!("/v1beta/models?key={key}"), 401).await["code"],
        "api_key_missing"
    );
    let _ = std::fs::remove_file(&state.config.database.path);
}
