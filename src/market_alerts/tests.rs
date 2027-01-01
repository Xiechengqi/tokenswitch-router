//! Criteria, debounce, demand aggregation and share matching on a real
//! migrated database; the continent map is re-read from the frontend source
//! so the two implementations cannot drift apart silently.
use super::*;
use crate::share_daily::orders::Buyer;

/// 10:00 UTC on some day.
const T: i64 = 1_800_000_000_000 / 86_400_000 * 86_400_000 + 10 * 3_600_000;

fn user(c: &Connection, name: &str) {
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at) VALUES(?1,?2,?3,?3,?3)",
        params![name, format!("{name}@example.org"), time(T).unwrap()],
    )
    .unwrap();
}

/// A user row with explicit standing, for the participation rules.
fn user_full(c: &Connection, name: &str, status: &str, verified: bool) {
    c.execute(
        "INSERT INTO users(id,email_normalized,status,created_at,last_login_at,email_verified_at) VALUES(?1,?2,?3,?4,?4,?5)",
        params![
            name,
            format!("{name}@example.org"),
            status,
            time(T).unwrap(),
            if verified { Some(time(T).unwrap()) } else { None },
        ],
    )
    .unwrap();
}

fn probe(market: &str, criteria: &Value, ts: i64) -> Alert {
    let (criteria, canonical, key) = validate(market, criteria).unwrap();
    Alert {
        id: String::new(),
        user_id: String::new(),
        market: market.into(),
        criteria,
        criteria_json: canonical,
        criteria_key: key,
        status: "active".into(),
        matched_ms: None,
        created_ms: ts,
        expires_ms: ts + PERIOD_MS,
        notified_ms: None,
    }
}

fn insert(c: &Connection, user: &str, market: &str, criteria: &Value, ts: i64) -> Alert {
    atomic(c, |c| {
        routes::insert_tx(c, user, probe(market, criteria, ts))
    })
    .unwrap()
}

#[test]
fn criteria_validation_and_normalization() {
    // Token: empty is anywhere, a model is kept, unknown keys are refused.
    let (criteria, canonical, _) = validate("token", &json!({})).unwrap();
    assert_eq!(criteria, Criteria::Token { model: None });
    assert_eq!(canonical, json!({}));
    let (criteria, _, key) = validate("token", &json!({"model": "claude-x"})).unwrap();
    assert_eq!(
        criteria,
        Criteria::Token {
            model: Some("claude-x".into())
        }
    );
    assert_eq!(key, "{\"model\":\"claude-x\"}");
    assert!(validate("token", &json!({"maxPrice": 3})).is_err());
    assert!(validate("token", &json!({"model": ""})).is_err());
    assert!(validate("token", &json!([])).is_err());

    // Share: daily quota needs a multiple of 5 in range; a whole Share has none.
    assert!(validate("share", &json!({"whole": false})).is_err());
    assert!(validate("share", &json!({"whole": false, "dailyUsd": 31})).is_err());
    assert!(validate("share", &json!({"whole": false, "dailyUsd": 0})).is_err());
    assert!(validate("share", &json!({"whole": false, "dailyUsd": 100005})).is_err());
    assert!(validate("share", &json!({"whole": true, "dailyUsd": 30})).is_err());
    assert!(validate("share", &json!({"dailyUsd": 30})).is_err());
    let (criteria, _, key) = validate(
        "share",
        &json!({"whole": false, "dailyUsd": 30, "provider": "anthropic"}),
    )
    .unwrap();
    assert_eq!(
        criteria,
        Criteria::Share {
            whole: false,
            daily_usd: Some(30),
            provider: Some("anthropic".into())
        }
    );
    // The raw provider type is not a condition: the shop groups by family.
    assert!(
        validate(
            "share",
            &json!({"whole": false, "dailyUsd": 30, "providerType": "claude"})
        )
        .is_err()
    );
    // Key order is fixed regardless of input order.
    let (_, _, other) = validate(
        "share",
        &json!({"provider": "anthropic", "dailyUsd": 30, "whole": false}),
    )
    .unwrap();
    assert_eq!(key, other);
    let (criteria, _, _) = validate("share", &json!({"whole": true})).unwrap();
    assert_eq!(
        criteria,
        Criteria::Share {
            whole: true,
            daily_usd: None,
            provider: None
        }
    );

    // Client: a country overrides the continent in the canonical form, so one
    // demand never splits into two keys.
    let (criteria, canonical, _) =
        validate("client", &json!({"continent": "europe", "country": "us"})).unwrap();
    assert_eq!(
        criteria,
        Criteria::Client {
            continent: None,
            country: Some("US".into())
        }
    );
    assert_eq!(canonical, json!({"country": "US"}));
    let (_, _, a) = validate("client", &json!({"country": "US"})).unwrap();
    let (_, _, b) = validate("client", &json!({"country": "US", "continent": "asia"})).unwrap();
    assert_eq!(a, b);
    assert!(validate("client", &json!({"country": "USA"})).is_err());
    assert!(validate("client", &json!({"country": "U1"})).is_err());
    assert!(validate("client", &json!({"continent": "all"})).is_err());
    assert!(validate("client", &json!({"continent": "antarctica"})).is_err());
    assert!(validate("client", &json!({"region": "asia"})).is_err());

    // Voucher: empty is any card; otherwise a whole-dollar amount in range.
    let (criteria, canonical, key) = validate("voucher", &json!({"amountUsd": 33})).unwrap();
    assert_eq!(
        criteria,
        Criteria::Voucher {
            amount_usd: Some(33)
        }
    );
    assert_eq!(canonical, json!({"amountUsd": 33}));
    assert_eq!(key, r#"{"amountUsd":33}"#);
    assert_eq!(
        validate("voucher", &json!({})).unwrap().0,
        Criteria::Voucher { amount_usd: None }
    );
    for bad in [
        json!({"amountUsd": 0}),
        json!({"amountUsd": 1001}),
        json!({"amountUsd": 2.5}),
        json!({"amountUsd": 10, "face": 1000}),
    ] {
        assert!(validate("voucher", &bad).is_err(), "{bad}");
    }
    assert!(validate("mars", &json!({})).is_err());
}

/// Parse one `continent: [...]` array out of the frontend source.
fn frontend_countries(source: &str, continent: &str) -> Vec<String> {
    let start = source
        .find(&format!("{continent}: ["))
        .unwrap_or_else(|| panic!("frontend continent {continent} missing"))
        + format!("{continent}: [").len();
    let rest = &source[start..];
    let end = rest.find(']').expect("continent array ends");
    rest[..end]
        .split(',')
        .filter_map(|part| {
            let part = part.trim().trim_matches('"');
            (part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_uppercase()))
                .then(|| part.to_owned())
        })
        .collect()
}

#[test]
fn continents_match_the_frontend_source() {
    // Compiled into the test binary: the machine running the tests does not
    // need the repository checkout at the same path.
    let source = include_str!("../../frontend/components/dashboard/client-market/host-utils.ts");
    for (continent, backend) in [
        ("africa", AFRICA),
        ("asia", ASIA),
        ("europe", EUROPE),
        ("north_america", NORTH_AMERICA),
        ("south_america", SOUTH_AMERICA),
        ("oceania", OCEANIA),
    ] {
        let frontend = frontend_countries(source, continent);
        assert!(
            !frontend.is_empty(),
            "frontend continent {continent} parses to countries"
        );
        assert_eq!(
            backend.len(),
            frontend.len(),
            "continent {continent} count drifted"
        );
        for country in &frontend {
            assert_eq!(
                continent_for_country(country),
                continent,
                "country {country} drifted out of {continent}"
            );
        }
        for country in backend {
            assert!(
                frontend.iter().any(|code| code == country),
                "backend country {country} missing from the frontend {continent} list"
            );
        }
    }
    // Unknown, lowercase-normalized and malformed codes are "other".
    assert_eq!(continent_for_country("ZZ"), "other");
    assert_eq!(continent_for_country(""), "other");
    assert_eq!(continent_for_country("usa"), "other");
    assert_eq!(continent_for_country("us"), "north_america");
    assert_eq!(continent_for_country("hk"), "asia");
}

fn market_db() -> Connection {
    let c = crate::test_support::database().unwrap();
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    for name in ["ann", "bob", "seller"] {
        user(&c, name);
    }
    c
}

#[test]
fn limit_duplicate_and_cancel_rules() {
    let c = market_db();
    for at in 0..LIMIT {
        insert(&c, "ann", "token", &json!({"model": format!("m{at}")}), T);
    }
    // The eleventh is refused with the clear coded error.
    let error = atomic(&c, |c| {
        routes::insert_tx(c, "ann", probe("token", &json!({"model": "eleven"}), T))
    })
    .unwrap_err();
    assert_eq!(error.code(), Some("MARKET_ALERT_LIMIT"));
    // Another user is unaffected by ann's ten.
    insert(&c, "bob", "token", &json!({"model": "eleven"}), T);
    // Re-submitting the same condition returns the existing row, not an error.
    let first = insert(
        &c,
        "bob",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    // bob is at one share alert; the duplicate short-circuit lives in the
    // route, but the unique index backs it: a direct second insert races.
    let raced = atomic(&c, |c| {
        routes::insert_tx(
            c,
            "bob",
            probe("share", &json!({"whole": false, "dailyUsd": 30}), T),
        )
    })
    .unwrap();
    assert_eq!(raced.id, first.id);
    // Cancel: own yes, repeat yes, someone else's or unknown is a 404-shape.
    atomic(&c, |c| routes::cancel_tx(c, &first.id, "bob")).unwrap();
    atomic(&c, |c| routes::cancel_tx(c, &first.id, "bob")).unwrap();
    let error = routes::cancel_tx(&c, &first.id, "ann").unwrap_err();
    assert!(matches!(error, AppError::NotFound(_)));
    let error = routes::cancel_tx(&c, "mal_missing", "ann").unwrap_err();
    assert!(matches!(error, AppError::NotFound(_)));
    // Cancelled frees the slot: the same condition can be created again.
    let again = insert(
        &c,
        "bob",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    assert_ne!(again.id, first.id);
}

#[test]
fn expiry_scan_retires_due_alerts() {
    let c = market_db();
    let mut stale = probe("token", &json!({}), T);
    stale.expires_ms = T - 1;
    let stale = atomic(&c, |c| routes::insert_tx(c, "ann", stale)).unwrap();
    let fresh = insert(&c, "ann", "client", &json!({"country": "US"}), T);
    // The round retires expired rows before paging; neither scan nor count
    // sees them afterwards.
    worker::retire_expired(&c, T).unwrap();
    let due = worker::load_due(&c, None).unwrap();
    assert!(due.iter().all(|pending| pending.alert.id != stale.id));
    assert!(due.iter().any(|pending| pending.alert.id == fresh.id));
    let status: String = c
        .query_row(
            "SELECT status FROM market_alerts WHERE id=?1",
            params![stale.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "expired");
}

fn outbox(c: &Connection, alert: &str) -> i64 {
    c.query_row(
        "SELECT COUNT(*) FROM market_notification_outbox WHERE dedupe_key=?1",
        params![format!("market_alert:{alert}")],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn a_rental_pause_between_match_and_writeback_preserves_alerts_until_resume() {
    let c = market_db();
    for (market, criteria) in [
        ("share", json!({"whole":false,"dailyUsd":30})),
        ("client", json!({"country":"US"})),
    ] {
        let alert = insert(&c, "ann", market, &criteria, T);
        let hit = |n: i64| {
            atomic(&c, |c| {
                worker::writeback_tx(c, &alert, (true, Some(50), false), T + n * 60_000)
            })
            .unwrap()
        };
        hit(0);
        c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
            .unwrap();
        hit(1);
        hit(2);
        assert_eq!(outbox(&c, &alert.id), 0);
        c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
            .unwrap();
        hit(3);
        assert_eq!(outbox(&c, &alert.id), 0);
        hit(4);
        hit(5);
        assert_eq!(outbox(&c, &alert.id), 1);
    }
}

#[test]
fn two_consecutive_matches_notify_exactly_once() {
    let c = market_db();
    let alert = insert(&c, "ann", "token", &json!({}), T);
    let round = 60_000;
    // First match only arms the debounce.
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 0);
    let status: String = c
        .query_row(
            "SELECT status FROM market_alerts WHERE id=?1",
            params![alert.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "active");
    // Second consecutive match notifies once, in the same state change.
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T + round)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 1);
    let (status, notified): (String, Option<i64>) = c
        .query_row(
            "SELECT status, notified_ms FROM market_alerts WHERE id=?1",
            params![alert.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "notified");
    assert_eq!(notified, Some(T + round));
    // Later rounds are silent: the alert is no longer active.
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T + 2 * round)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 1);
    // Re-enqueueing with the same dedupe key stays at one row.
    atomic(&c, |c| {
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "buyer",
            "ann",
            "market_alert_matched",
            "market_alert",
            &alert.id,
            &format!("market_alert:{}", alert.id),
            json!({}),
            &time(T).unwrap(),
        )
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 1);
}

#[test]
fn an_interruption_resets_the_debounce() {
    let c = market_db();
    let alert = insert(&c, "ann", "token", &json!({}), T);
    let round = 60_000;
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T)
    })
    .unwrap();
    // The flash is gone before the second scan: back to zero.
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (false, None, false), T + round)
    })
    .unwrap();
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T + 2 * round)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 0);
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T + 3 * round)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 1);
    // A cancelled alert never fires even while it keeps matching.
    let other = insert(&c, "ann", "client", &json!({}), T);
    atomic(&c, |c| {
        worker::writeback_tx(c, &other, (true, None, false), T)
    })
    .unwrap();
    atomic(&c, |c| routes::cancel_tx(c, &other.id, "ann")).unwrap();
    atomic(&c, |c| {
        worker::writeback_tx(c, &other, (true, None, false), T + round)
    })
    .unwrap();
    assert_eq!(outbox(&c, &other.id), 0);
}

#[test]
fn demand_counts_people_not_rows_and_hides_identity() {
    let c = market_db();
    insert(
        &c,
        "ann",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    insert(
        &c,
        "bob",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    insert(&c, "bob", "share", &json!({"whole": true}), T);
    // ann watches too: excluded from what ann sees, and expired rows vanish.
    insert(
        &c,
        "seller",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    // An expired row still waiting for its sweep never counts; it belongs to
    // a fourth user because the partial unique index spans active rows.
    user(&c, "carl");
    let mut stale = probe("share", &json!({"whole": false, "dailyUsd": 30}), T);
    stale.expires_ms = T - 1;
    stale.user_id = "carl".into();
    stale.id = "mal_stale".into();
    c.execute(
        "INSERT INTO market_alerts(id,user_id,market,criteria_json,criteria_key,status,created_ms,expires_ms)
         VALUES(?1,'carl','share',?2,?2,'active',?3,?4)",
        params![stale.id, stale.criteria_key, T, T - 1],
    )
    .unwrap();
    let items = routes::demand_tx(&c, "share", "seller", T).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["people"], 2);
    assert_eq!(
        items[0]["criteria"],
        json!({"dailyUsd": 30, "whole": false})
    );
    assert_eq!(items[1]["people"], 1);
    // No identity field exists anywhere in the response shape.
    let text = json!(items).to_string();
    for forbidden in ["ann", "bob", "user_id", "email", "example.org"] {
        assert!(!text.contains(forbidden), "demand leaks {forbidden}");
    }
    // Only the viewer's own rows are excluded: ann still sees bob and the
    // seller waiting for $30, two people.
    let own = routes::demand_tx(&c, "share", "ann", T).unwrap();
    assert_eq!(own[0]["people"], 2);
    // Cancelled and notified alerts no longer count.
    atomic(&c, |c| routes::cancel_tx(c, &c.query_row("SELECT id FROM market_alerts WHERE user_id='bob' AND criteria_key LIKE '%dailyUsd%'", [], |r| r.get::<_, String>(0)).unwrap(), "bob")).unwrap();
    let items = routes::demand_tx(&c, "share", "seller", T).unwrap();
    assert_eq!(items[0]["people"], 1);
}

/// A seller with one Share on sale, mirroring the share_daily fixtures.
fn share_market() -> (Connection, String) {
    use crate::share_daily::{offers, usage};
    let c = market_db();
    let at = time(T).unwrap();
    c.execute(
        "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,subdomain,app_type,
         enabled_codex,token_limit,parallel_limit,tokens_used,requests_count,share_status,created_at,expires_at,
         user_grants_json,bindings_json,supported_user_token_periods_json,config_revision,updated_at,
         share_access_policy_version,runtime_refreshed_at)
         VALUES('share-a','share-a','client-a','share-a','seller@example.org','share-a','codex',1,-1,8,0,0,'active',?1,'9999-12-31T23:59:59Z',
         '{}','{\"codex\":\"p\"}','[\"day\"]',1,?1,?2,?1)",
        params![at, i64::from(crate::models::GRANT_CAPABILITY_CONTRACT_VERSION)],
    )
    .unwrap();
    c.execute(
        "INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64)
         VALUES('client-a','key','linux','1',?1,?1,'local')",
        params![at],
    )
    .unwrap();
    c.execute_batch(
        "INSERT INTO share_value_pricing_snapshots VALUES('rev','{}',1,'model-prices',1);
         INSERT INTO share_value_pricing_config VALUES(1,'rev',1);
         INSERT INTO share_value_pricing_acks VALUES('client-a','rev',1);
         UPDATE share_daily_policy SET sales_enabled=1;",
    )
    .unwrap();
    usage::supported_tx(&c, "client-a", true, None, T).unwrap();
    c.execute(
        "INSERT OR REPLACE INTO share_health_checks(share_id,checked_at,is_healthy,status,reason,router_epoch)
         SELECT share_id,?1,1,'healthy','test','test' FROM shares",
        params![T / 1000],
    )
    .unwrap();
    c.execute("UPDATE shares SET runtime_refreshed_at=?1", params![at])
        .unwrap();
    let seller = offers::Seller {
        id: "seller".into(),
        email: "seller@example.org".into(),
    };
    let terms = offers::Terms {
        total_daily_usd: 300,
        min_daily_usd: 30,
        rate_milli: 50,
        allow_seven_days: None,
        allow_web_search: None,
        trial_enabled: true,
        whole: false,
    };
    let offer = atomic(&c, |c| offers::create(c, &seller, "share-a", &terms, T)).unwrap();
    (c, offer)
}

fn buyer(name: &str) -> Buyer {
    Buyer {
        id: name.into(),
        email: format!("{name}@example.org"),
    }
}

#[test]
fn share_matching_follows_the_shop_rules() {
    let (c, _offer) = share_market();
    let wanted = Criteria::Share {
        whole: false,
        daily_usd: Some(30),
        provider: None,
    };
    // A buyer with no restrictions matches the offer, and the notification
    // price is the shop's own thirty-day figure: $30 a day at 0.05 is $45.
    let found = worker::share_available_tx(&c, &buyer("ann"), &wanted, T).unwrap();
    assert!(found.0);
    assert_eq!(found.1, Some(4500));
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
    assert_eq!(
        worker::share_available_tx(&c, &buyer("ann"), &wanted, T).unwrap(),
        (false, None, false)
    );
    c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
        .unwrap();
    // With a usage finding it still matches, and still names its own price
    // while nothing else is on offer.
    crate::token_market::usage_check::test_finding(&c, "share", "seller", "share-a", "m", Some(3.));
    assert_eq!(
        worker::share_available_tx(&c, &buyer("ann"), &wanted, T).unwrap(),
        found
    );
    // The seller never matches their own offer.
    assert!(
        !worker::share_available_tx(&c, &buyer("seller"), &wanted, T)
            .unwrap()
            .0
    );
    // More quota than the Share has left does not match.
    let too_much = Criteria::Share {
        whole: false,
        daily_usd: Some(1000),
        provider: None,
    };
    assert!(
        !worker::share_available_tx(&c, &buyer("ann"), &too_much, T)
            .unwrap()
            .0
    );
    // A whole-share criterion does not match a quota offer.
    let whole = Criteria::Share {
        whole: true,
        daily_usd: None,
        provider: None,
    };
    assert!(
        !worker::share_available_tx(&c, &buyer("ann"), &whole, T)
            .unwrap()
            .0
    );
    // Denied buyers do not match, exactly like the shop shows not_for_you.
    let at = time(T).unwrap();
    c.execute(
        "INSERT INTO market_counterparties(id,supplier_user_id,supplier_email,buyer_user_id,buyer_email,status,created_at,updated_at)
         VALUES('ann','seller','seller@example.org','ann','ann@example.org','active',?1,?1)",
        params![at],
    )
    .unwrap();
    c.execute(
        "INSERT INTO market_counterparty_access_rules VALUES('ann','share','paid','deny',?1,?1)",
        params![at],
    )
    .unwrap();
    assert!(
        !worker::share_available_tx(&c, &buyer("ann"), &wanted, T)
            .unwrap()
            .0
    );
    assert!(
        worker::share_available_tx(&c, &buyer("bob"), &wanted, T)
            .unwrap()
            .0
    );
}

#[test]
fn creation_is_refused_when_already_available() {
    // The POST route probes exactly this before inserting: in stock means it
    // answers {available:true} and never reaches insert_tx. The share probe
    // is the transaction-level half of that wiring.
    let (c, _offer) = share_market();
    let wanted = Criteria::Share {
        whole: false,
        daily_usd: Some(30),
        provider: None,
    };
    assert!(
        worker::share_available_tx(&c, &buyer("ann"), &wanted, T)
            .unwrap()
            .0
    );
    // What the share probe would miss stays creatable.
    let missing = Criteria::Share {
        whole: true,
        daily_usd: None,
        provider: None,
    };
    assert!(
        !worker::share_available_tx(&c, &buyer("ann"), &missing, T)
            .unwrap()
            .0
    );
}

#[test]
fn load_due_pages_through_every_alert_and_carries_the_right_email() {
    let c = market_db();
    // 201 rows exceed one page: the cursor walk must reach the last one.
    for at in 0..201 {
        c.execute(
            "INSERT INTO market_alerts(id,user_id,market,criteria_json,criteria_key,status,created_ms,expires_ms)
             VALUES(?1,'ann','token',?2,?2,'active',?3,?4)",
            params![
                format!("mal_{at:03}"),
                json!({"model": format!("m{at}")}).to_string(),
                T,
                T + PERIOD_MS
            ],
        )
        .unwrap();
    }
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<(i64, String)> = None;
    loop {
        let page =
            worker::load_due(&c, cursor.as_ref().map(|(ms, id)| (*ms, id.as_str()))).unwrap();
        if page.is_empty() {
            break;
        }
        cursor = page
            .last()
            .map(|pending| (pending.alert.created_ms, pending.alert.id.clone()));
        assert!(page.len() as i64 <= SCAN_BATCH);
        seen.extend(page.iter().map(|pending| pending.alert.id.clone()));
        // The join carries the login email for buyer-scoped matching.
        assert!(
            page.iter()
                .all(|pending| pending.email == "ann@example.org")
        );
        if seen.len() > 400 {
            panic!("pagination never terminates");
        }
    }
    assert_eq!(seen.len(), 201);
    assert!(seen.contains(&"mal_200".to_owned()));
    // And the last page's alert notifies exactly like the first page's would.
    let last = probe("token", &json!({"model": "m200"}), T);
    let last = Alert {
        id: "mal_200".into(),
        user_id: "ann".into(),
        ..last
    };
    atomic(&c, |c| {
        worker::writeback_tx(c, &last, (true, None, false), T)
    })
    .unwrap();
    atomic(&c, |c| {
        worker::writeback_tx(c, &last, (true, None, false), T + 60_000)
    })
    .unwrap();
    assert_eq!(outbox(&c, "mal_200"), 1);
}

#[test]
fn disabled_and_unverified_users_neither_scan_nor_count() {
    let c = market_db();
    user_full(&c, "ghost", "suspended", true);
    user_full(&c, "shy", "active", false);
    insert(
        &c,
        "ghost",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    insert(
        &c,
        "shy",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    insert(
        &c,
        "ann",
        "share",
        &json!({"whole": false, "dailyUsd": 30}),
        T,
    );
    // Matching skips them entirely: only ann's row is due.
    let due = worker::load_due(&c, None).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].alert.user_id, "ann");
    assert_eq!(due[0].email, "ann@example.org");
    // Demand counts them out just the same.
    let items = routes::demand_tx(&c, "share", "seller", T).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["people"], 1);
}

#[test]
fn a_chatgpt_condition_ignores_a_custom_source_that_claims_to_be_one() {
    let (c, _offer) = share_market();
    let providers = json!({"codex":[{"id":"p","app":"codex","name":"p","enabled":true,"providerType":"codex_oauth",
        "providerIdentity":{"schemaVersion":1,"familyId":"family.openai_oauth","category":"openai",
          "displayName":"OpenAI","catalogVersion":"1","revision":1}}]});
    let found = |profile: &str, family: &str| {
        c.execute(
            "UPDATE shares SET app_providers_json=?1,market_source_json=?2",
            params![
                providers.to_string(),
                json!({"profile": profile}).to_string()
            ],
        )
        .unwrap();
        let wanted = Criteria::Share {
            whole: false,
            daily_usd: Some(30),
            provider: Some(family.into()),
        };
        worker::share_available_tx(&c, &buyer("ann"), &wanted, T)
            .unwrap()
            .0
    };
    assert!(found("codex.codex_oauth", "openai"));
    assert!(!found("codex.custom_http", "openai"));
    assert!(found("codex.custom_http", "custom"));
}

#[test]
fn share_provider_conditions_match_by_family_not_raw_type() {
    let (c, _offer) = share_market();
    // Whatever family the fixture's offer lands in, a condition naming it
    // matches and a condition naming another family does not.
    let catalog = crate::share_daily::views::catalog(&c, Some(&buyer("ann")), 30, None, T).unwrap();
    let item = catalog["items"][0].clone();
    let family = worker::share_item_family(&item).to_owned();
    assert!(!family.is_empty());
    let wanted = Criteria::Share {
        whole: false,
        daily_usd: Some(30),
        provider: Some(family.clone()),
    };
    assert!(
        worker::share_available_tx(&c, &buyer("ann"), &wanted, T)
            .unwrap()
            .0
    );
    let other = Criteria::Share {
        whole: false,
        daily_usd: Some(30),
        provider: Some(format!("not-{family}")),
    };
    assert!(
        !worker::share_available_tx(&c, &buyer("ann"), &other, T)
            .unwrap()
            .0
    );
}

#[test]
fn deep_links_prefilter_each_market() {
    assert_eq!(
        deep_link(
            "token",
            &Criteria::Token {
                model: Some("claude x".into())
            }
        ),
        "/token-market/?model=claude%20x"
    );
    assert_eq!(
        deep_link(
            "share",
            &Criteria::Share {
                whole: false,
                daily_usd: Some(30),
                provider: Some("anthropic".into())
            }
        ),
        "/share-market/?view=shop&dailyUsd=30&family=anthropic"
    );
    assert_eq!(
        deep_link(
            "share",
            &Criteria::Share {
                whole: true,
                daily_usd: None,
                provider: None
            }
        ),
        "/share-market/?view=shop&whole=1"
    );
    assert_eq!(
        deep_link(
            "client",
            &Criteria::Client {
                continent: None,
                country: Some("US".into())
            }
        ),
        "/client-market/?country=US"
    );
    assert_eq!(
        deep_link(
            "client",
            &Criteria::Client {
                continent: Some("asia".into()),
                country: None
            }
        ),
        "/client-market/?continent=asia"
    );
}

#[test]
fn client_stock_alerts_count_applicable_listings_but_prefer_directly_rentable_stock() {
    let base = json!({
        "owned": false,
        "country": "US",
        "cyclePriceMinor": 1200,
        "availability": "available",
    });
    let catalog = |rows: Vec<Value>| json!({"listings": rows});
    let row = |extra: &[(&str, Value)]| {
        let mut row = base.as_object().unwrap().clone();
        for (key, value) in extra {
            row.insert((*key).into(), value.clone());
        }
        Value::Object(row)
    };
    let criteria = Criteria::Client {
        continent: None,
        country: Some("US".into()),
    };
    assert_eq!(
        worker::client_matches(
            &catalog(vec![row(&[("buyerAction", json!("request_access"))])]),
            &criteria,
        ),
        (true, Some(1200), true),
    );
    let mut paused = catalog(vec![row(&[("buyerAction", json!("rent"))])]);
    paused["rentalsPaused"] = json!(true);
    assert_eq!(
        worker::client_matches(&paused, &criteria),
        (false, None, false)
    );
    for reason in ["approval_pending", "access_denied"] {
        assert_eq!(
            worker::client_matches(
                &catalog(vec![row(&[
                    ("buyerAction", json!("request_access")),
                    ("buyerBlockReason", json!(reason))
                ])]),
                &criteria,
            ),
            (false, None, false),
        );
    }
    assert_eq!(
        worker::client_matches(
            &catalog(vec![
                row(&[
                    ("buyerAction", json!("request_access")),
                    ("cyclePriceMinor", json!(900))
                ]),
                row(&[
                    ("buyerAction", json!("rent")),
                    ("cyclePriceMinor", json!(1500))
                ]),
            ]),
            &criteria,
        ),
        (true, Some(1500), false),
    );
}

#[test]
fn voucher_alerts_notify_exactly_once_and_link_to_the_shop() {
    let c = market_db();
    let alert = insert(&c, "ann", "voucher", &json!({"amountUsd": 33}), T);
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 0);
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T + 60_000)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 1);
    atomic(&c, |c| {
        worker::writeback_tx(c, &alert, (true, None, false), T + 120_000)
    })
    .unwrap();
    assert_eq!(outbox(&c, &alert.id), 1);
    assert_eq!(
        deep_link(
            "voucher",
            &Criteria::Voucher {
                amount_usd: Some(33)
            }
        ),
        "/vouchers/?view=shop"
    );
}

#[test]
fn voucher_demand_counts_people_without_identity() {
    let c = market_db();
    insert(&c, "ann", "voucher", &json!({"amountUsd": 33}), T);
    insert(&c, "bob", "voucher", &json!({"amountUsd": 33}), T);
    insert(&c, "seller", "voucher", &json!({}), T);
    let items = routes::demand_tx(&c, "voucher", "seller", T).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["criteria"], json!({"amountUsd": 33}));
    assert_eq!(items[0]["people"], 2);
    let text = json!(items).to_string();
    assert!(!text.contains("ann") && !text.contains("bob") && !text.contains("user_id"));
}

#[test]
fn token_alerts_restart_the_two_matches_after_the_buyer_is_allowed_back() {
    let c = market_db();
    let a = insert(&c, "ann", "token", &json!({}), T);
    let hit = |step: i64| {
        atomic(&c, |c| {
            worker::writeback_tx(c, &a, (true, None, false), T + step * 60_000)
        })
        .unwrap()
    };
    hit(0);
    c.execute(
        "INSERT INTO token_market_blocks VALUES('buyer','ann','private owner note')",
        [],
    )
    .unwrap();
    hit(1);
    hit(2);
    assert_eq!(outbox(&c, &a.id), 0);
    c.execute("DELETE FROM token_market_blocks", []).unwrap();
    hit(3);
    assert_eq!(outbox(&c, &a.id), 0);
    hit(4);
    hit(5);
    assert_eq!(outbox(&c, &a.id), 1);
}
