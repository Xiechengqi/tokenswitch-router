use super::*;
use crate::market_guide::{share_guide_from_catalogs, token_guide};
use crate::share_daily::tests::{T, share};
use serde_json::json;

fn sample(c: &Connection, id: &str, provider: &str, tier: &str, used: i64, cents: i64, age: i64) {
    share(c, id);
    let providers = json!({
        "claude": [{"id":"other","app":"claude","name":"other","providerType":"grok_oauth","subscriptionLevel":"SuperGrok"}],
        "codex": [{"id":"p","app":"codex","name":"private","providerType":provider,
                   "accountEmail":"account@example.org","subscriptionLevel":tier}]
    });
    c.execute(
        "UPDATE shares SET bindings_json=?1,app_providers_json=?2 WHERE share_id=?3",
        params![
            r#"{"claude":"other","codex":"p"}"#,
            providers.to_string(),
            id
        ],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_daily_capacity(share_id,window_days,used_milli,metered_picos,observed_ms)
         VALUES(?1,7,?2,?3,?4)",
        params![id, used, (cents * 10_000_000_000).to_string(), T - age],
    ).unwrap();
}

#[test]
fn primary_app_highest_reading_and_only_public_fields() {
    let c = crate::test_support::database().unwrap();
    sample(
        &c,
        "high",
        "claude_oauth",
        "Claude Max 5x",
        630,
        193_293,
        share_daily::WEEK_MS,
    );
    sample(&c, "lower", "claude_auth", "max_5x", 630, 100_000, 0);
    sample(&c, "outside", "codex_oauth", "pro", 780, 223, 0);
    sample(&c, "small", "codex_oauth", "plus", 49, 100_000, 0);
    sample(
        &c,
        "old",
        "codex_oauth",
        "pro",
        500,
        300_000,
        2 * share_daily::WEEK_MS,
    );
    sample(
        &c,
        "unknown",
        "claude_oauth",
        "personal label",
        600,
        200_000,
        0,
    );
    sample(&c, "raw", "other_oauth", "personal label", 600, 200_000, 0);
    sample(&c, "api", "codex", "plus", 600, 200_000, 0);
    let plans = read(&c, T, None, None).unwrap();
    assert_eq!(
        json!(plans),
        json!([{
            "provider":"claude_oauth","plan":"max_5x","label":"Claude Max 5x",
            "dailyUsd":430,"shareRateMilli":null,"tokenRatePpm":null
        }])
    );
}

#[test]
fn prices_use_each_buyable_daily_offer_once_and_the_family_token_floor() {
    let c = crate::test_support::database().unwrap();
    sample(&c, "a", "codex_oauth", "pro", 50, 525, 0); // $15 before rounding
    sample(&c, "b", "claude_oauth", "pro", 500, 5_249, 0); // just under $15
    let offer = |rate, reason: Option<&str>, whole, burn: Option<i64>| {
        json!({
            "providerIdentity":{"category":"openai"},"minDailyUsd":15,"availableDailyUsd":15,
            "rateMilli":rate,"whole":whole,"burnMilli":burn,"blockedReason":reason
        })
    };
    let catalog = json!({"policy":{"salesEnabled":true},"items":[
        offer(30, Some("not_enough"), false, None), offer(71, None, false, None),
        offer(100, None, true, None), offer(120, None, false, Some(2500)),
        offer(110, Some("offline"), false, None)
    ]});
    let share = share_guide_from_catalogs(&BTreeMap::from([(30, catalog)]));
    let token = token_guide(&json!({"enabled":true,"open":true,"models":[
        {"model":"gpt-x","available":1,"coefficientPpm":70000},
        {"model":"codex-x","available":1,"coefficientPpm":50000},
        {"model":"claude-x","available":1,"coefficientPpm":10000},
        {"model":"gpt-x","available":1,"coefficientPpm":20000,"burnMilli":2500}
    ]}));
    let plans = read(&c, T, Some(&share), Some(&token)).unwrap();
    assert_eq!(
        json!(plans),
        json!([{
            "provider":"codex_oauth","plan":"pro_20x","label":"ChatGPT Pro 20x",
            "dailyUsd":10,"shareRateMilli":51,"tokenRatePpm":50000
        }])
    );
}

#[test]
fn only_the_eight_largest_tiers() {
    let c = crate::test_support::database().unwrap();
    for (i, tier) in [
        "free",
        "go",
        "plus",
        "prolite",
        "pro",
        "team",
        "business",
        "enterprise",
        "edu",
    ]
    .into_iter()
    .enumerate()
    {
        sample(
            &c,
            tier,
            "codex_oauth",
            tier,
            1000,
            (i as i64 + 2) * 7000,
            0,
        );
    }
    let plans = read(&c, T, None, None).unwrap();
    assert_eq!(
        plans.iter().map(|p| p.daily_usd).collect::<Vec<_>>(),
        [100, 90, 80, 70, 60, 50, 40, 30]
    );
}
