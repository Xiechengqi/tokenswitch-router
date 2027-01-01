use super::*;
use content_notices::scan;

const MARKET: &str = "token@router.test";
const NOTICE: &str = "share_daily_changed";
const WAIT: i64 = 30 * MINUTE_MS;

fn identity(family: &str, category: &str, name: &str) -> Value {
    json!({"schemaVersion":1,"familyId":family,"category":category,"displayName":name,
        "icon":category,"catalogVersion":"1","revision":1})
}

/// What a Client sends of one Share: the identity it shows and, when the
/// Client is new enough, the profile its calls run on.
fn report(c: &Connection, share: &str, identity: Value, profile: Option<&str>) {
    let providers = json!({"codex":[{"id":"p","app":"codex","name":"p","enabled":true,
        "providerType":"codex_oauth","subscriptionLevel":"Pro 20x","apiUrl":"https://relay.example.net/v1",
        "modelPolicy":{"mode":"single","upstreamModel":"gpt-6.1-terra"},"providerIdentity":identity}]});
    let source = profile.map(|name| json!({"profile": name}).to_string());
    c.execute(
        "UPDATE shares SET app_providers_json=?1,market_source_json=?2 WHERE share_id=?3",
        params![providers.to_string(), source, share],
    )
    .unwrap();
}

fn official(c: &Connection, share: &str) {
    let openai = identity("family.openai_oauth", "openai", "OpenAI");
    report(c, share, openai, Some("codex.codex_oauth"));
}

pub(super) fn relay(c: &Connection, share: &str) {
    let typed = identity("family.custom_http", "custom", "Newbie");
    report(c, share, typed, Some("codex.custom_http"));
}

pub(super) fn verify(c: &Connection, share: &str, market: &str, until: i64) {
    c.execute(
        "INSERT INTO token_market_verifications(share_id,installation,market,identity,owner,binding,models,
         explanation,private_note,actor,operation,created_ms,expires_ms)
         VALUES(?1,'client-a',?2,'id','seller@example.org','bind','[\"gpt-6.1-terra\"]','Checked by hand',
         'PRIVATE-NOTE','router-owner@example.test',?1||?2,?3,?4)",
        params![share, market, T, until],
    )
    .unwrap();
}

pub(super) fn shop(c: &Connection, who: Option<&Buyer>, ts: i64) -> Value {
    let mut view = views::catalog(c, who, 30, None, ts).unwrap();
    source::attach(c, MARKET, &mut view, ts).unwrap();
    view
}

fn item(c: &Connection, id: &str, ts: i64) -> Value {
    let view = shop(c, None, ts);
    let items = view["items"].as_array().unwrap();
    items.iter().find(|item| item["id"] == id).unwrap().clone()
}

#[test]
fn a_custom_source_is_shown_as_one_whatever_the_seller_claims() {
    let (c, id) = market();
    official(&c, SHARE);
    let honest = item(&c, &id, T);
    assert_eq!(honest["providerIdentity"]["category"], "openai");
    assert_eq!(honest["subscriptionLevel"], "Pro 20x");
    assert!(honest.get("source").is_none());

    let claims = identity("family.openai_oauth", "openai", "ChatGPT Pro");
    report(&c, SHARE, claims, Some("codex.custom_http"));
    for (profile, name) in [(Some("claimed"), "ChatGPT Pro"), (None, "Newbie")] {
        if profile.is_none() {
            relay(&c, SHARE);
        }
        let shown = item(&c, &id, T);
        assert_eq!(shown["providerIdentity"]["category"], "custom");
        assert_eq!(shown["providerIdentity"]["displayName"], "Custom source");
        assert_eq!(shown["subscriptionLevel"], Value::Null);
        assert_eq!(shown["officialLimits"], Value::Null);
        assert_eq!(shown["capacity"], Value::Null);
        assert_eq!(shown["fixedModel"], "gpt-6.1-terra");
        assert_eq!(
            shown["source"],
            json!({"custom":true,"name":name,"verification":null})
        );
        // It stays on sale at the same price.
        assert_eq!(shown["blockedReason"], Value::Null);
        assert_eq!(shown["monthlyUnits"], honest["monthlyUnits"]);
    }
    // The identity alone is enough for a Client that reports no profile.
    report(
        &c,
        SHARE,
        identity("family.custom_http", "custom", "Newbie"),
        None,
    );
    assert_eq!(item(&c, &id, T)["source"]["custom"], true);
}

#[test]
fn the_sellers_words_are_one_short_line_and_never_an_address() {
    let (c, id) = market();
    let name = |typed: &str| {
        let typed = identity("family.custom_http", "custom", typed);
        report(&c, SHARE, typed, Some("codex.custom_http"));
        item(&c, &id, T)["source"]["name"].clone()
    };
    assert_eq!(name(" New\n\u{202e}bie\t Pro\u{200b} "), "New bie Pro");
    assert_eq!(name(&"字".repeat(60)), "字".repeat(40));
    assert_eq!(name("https://elsewhere.example"), Value::Null);
    assert_eq!(name("via Relay.example.net"), Value::Null);
}

#[test]
fn a_page_reads_the_checks_once_and_shows_only_the_public_part() {
    let (c, id) = market();
    relay(&c, SHARE);
    let mut offers = vec![id];
    for n in 0..4 {
        let name = format!("share-{n}");
        share(&c, &name);
        relay(&c, &name);
        alive(&c, T);
        let seller = offers::Seller {
            id: "seller".into(),
            email: "seller@example.org".into(),
        };
        offers.push(offers::create(&c, &seller, &name, &TERMS, T).unwrap());
    }
    let until = T + DAY_MS;
    verify(&c, SHARE, MARKET, until);
    verify(&c, "share-0", MARKET, until);
    verify(&c, "share-1", "another-router@example.test", until);
    let mut c = c;
    c.query_log = Some(Default::default());
    let log = c.query_log.clone().unwrap();
    let anonymous = shop(&c, None, T);
    c.query_log = None;
    let reads = |table: &str| {
        let log = log.lock().unwrap();
        log.iter().filter(|sql| sql.contains(table)).count()
    };
    assert_eq!(reads("token_market_verifications"), 1);

    let badge = |view: &Value, id: &str| {
        let items = view["items"].as_array().unwrap();
        let item = items.iter().find(|item| item["id"] == *id).unwrap();
        item["source"]["verification"].clone()
    };
    let public =
        json!({"models":["gpt-6.1-terra"],"explanation":"Checked by hand","expiresMs":until});
    assert_eq!(badge(&anonymous, &offers[0]), public);
    assert_eq!(badge(&anonymous, &offers[1]), public);
    for other in &offers[2..] {
        assert_eq!(badge(&anonymous, other), Value::Null);
    }
    let signed_in = shop(&c, Some(&buyer("ann")), T);
    for (a, b) in std::iter::zip(
        anonymous["items"].as_array().unwrap(),
        signed_in["items"].as_array().unwrap(),
    ) {
        for key in ["source", "providerIdentity", "subscriptionLevel"] {
            assert_eq!(a[key], b[key]);
        }
    }
    for text in [anonymous.to_string(), signed_in.to_string()] {
        for private in ["relay.example.net", "PRIVATE-NOTE", "router-owner"] {
            assert!(!text.contains(private), "{private}");
        }
        assert!(!text.contains("shareId"));
    }
    let owners = views::offer_shares(&c).unwrap();
    assert_eq!(owners[&offers[0]], SHARE);
    assert_eq!(owners[&offers[1]], "share-0");
    assert_eq!(owners.len(), offers.len());

    // Gone the moment it runs out, is withdrawn or the source changes: both
    // of the latter retire the row in the same transaction.
    assert_eq!(badge(&shop(&c, None, until), &offers[0]), Value::Null);
    c.execute(
        "UPDATE token_market_verifications SET retired_ms=?1,reason='source_changed' WHERE share_id=?2",
        params![T, SHARE],
    )
    .unwrap();
    let after = shop(&c, None, T);
    assert_eq!(badge(&after, &offers[0]), Value::Null);
    assert_eq!(badge(&after, &offers[1]), public);
}

#[test]
fn every_answer_about_the_product_names_it_alike() {
    let (c, id) = market();
    relay(&c, SHARE);
    let ann = buyer("ann");
    let bought = subscribed(&c, &ann, &id, 30, T);
    verify(&c, SHARE, MARKET, T + DAY_MS);
    let quote = orders::quote(&c, &buyer("bob"), &id, 30, PERIOD_DAYS, false, T).unwrap();
    assert_eq!(quote.official_limits, Value::Null);
    let quote = json!(quote);
    let mine = views::mine(&c, &ann, T).unwrap();
    let detail = views::buyer_detail(&c, "ann", &bought, T).unwrap();
    let selling = views::selling(&c, "seller", T).unwrap();
    let candidates = views::candidates(&c, "seller@example.org", None, T).unwrap();
    let candidate = candidates[0].view.clone();
    let supply = json!(supply::for_seller(&c, "seller", T, true).unwrap());
    for (mut view, at) in [
        (quote, "/service"),
        (mine, "/items/0"),
        (detail, ""),
        (selling, "/items/0"),
        (candidate, ""),
        (supply, "/0"),
    ] {
        source::attach(&c, MARKET, &mut view, T).unwrap();
        let shown = view.pointer(at).unwrap();
        assert_eq!(
            shown["providerIdentity"]["category"], "custom",
            "{at} {view}"
        );
        assert!(shown["subscriptionLevel"].is_null());
        assert_eq!(shown["source"]["name"], "Newbie");
        assert_eq!(
            shown["source"]["verification"]["explanation"],
            "Checked by hand"
        );
    }
}

#[test]
fn a_custom_source_cannot_deliver_a_plan_that_buyers_waited_for() {
    let (c, _) = market();
    share(&c, "share-b");
    alive(&c, T);
    official(&c, "share-b");
    let plan = |c: &Connection| {
        views::candidates(c, "seller@example.org", None, T)
            .unwrap()
            .into_iter()
            .find(|found| found.share == "share-b")
            .unwrap()
            .view["plan"]
            .clone()
    };
    assert!(plan(&c).is_string());
    let claims = identity("family.openai_oauth", "openai", "OpenAI");
    report(&c, "share-b", claims, Some("codex.custom_http"));
    assert_eq!(plan(&c), Value::Null);
}

#[test]
fn an_upgrade_never_looks_like_a_change_of_what_was_sold() {
    let claims = || identity("family.openai_oauth", "openai", "ChatGPT Pro");
    let typed = || identity("family.custom_http", "custom", "Newbie");
    for (identity, profile) in [
        (typed(), Some("codex.custom_http")),
        (claims(), Some("codex.custom_http")),
        (typed(), None),
        (claims(), None),
        (claims(), Some("codex.codex_oauth")),
    ] {
        let (c, offer) = market();
        report(&c, SHARE, identity, profile);
        let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
        // As an older Router left it: no word about the profile.
        c.execute(
            "UPDATE share_daily_subscriptions SET sold_json=json_remove(sold_json,'$.custom')",
            [],
        )
        .unwrap();
        for step in 0..4 {
            let ts = T + step * WAIT;
            alive(&c, ts);
            atomic(&c, |c| scan(c, SHARE, ts)).unwrap();
            assert_eq!(sub(&c, &id).unwrap().content_state, None, "{profile:?}");
            let exit = settle::exit_view(&c, &sub(&c, &id).unwrap(), ts).unwrap();
            assert!(!exit.unwrap().allowed());
        }
        for who in ["ann", "seller"] {
            assert_eq!(note_count(&c, who, NOTICE), 0);
        }
        let sold: Value = serde_json::from_str(&sub(&c, &id).unwrap().sold.unwrap()).unwrap();
        let known = profile.map_or(Value::Null, |name| json!(name.ends_with("custom_http")));
        assert_eq!(sold["custom"], known);
    }
}

#[test]
fn an_official_source_that_really_becomes_a_custom_one_is_a_change() {
    let (c, offer) = market();
    official(&c, SHARE);
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    // Same identity, same model: only the profile tells.
    let claims = identity("family.openai_oauth", "openai", "OpenAI");
    report(&c, SHARE, claims.clone(), Some("codex.custom_http"));
    for ts in [T, T + WAIT] {
        alive(&c, ts);
        atomic(&c, |c| scan(c, SHARE, ts)).unwrap();
    }
    let exit = |ts| {
        settle::exit_view(&c, &sub(&c, &id).unwrap(), ts)
            .unwrap()
            .unwrap()
    };
    assert_eq!(exit(T + WAIT).breach, Some("provider"));
    assert_eq!(note_count(&c, "ann", NOTICE), 1);
    // The wording is about the source, without a name or an address.
    let payload: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE recipient_user_id='ann' AND event_kind=?1",
            params![NOTICE],
            |r| r.get(0),
        )
        .unwrap();
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["changes"][0]["before"], "official");
    assert_eq!(payload["changes"][0]["after"], "relay");
    official(&c, SHARE);
    assert!(!exit(T + WAIT).allowed());
}

#[test]
fn peers_and_token_buyers_compare_like_with_like() {
    let (c, id) = market();
    official(&c, SHARE);
    let bob = offers::Seller {
        id: "bob".into(),
        email: buyer("bob").email,
    };
    for (name, rate_milli) in [("cheap", 20), ("fair", 45)] {
        share(&c, name);
        c.execute(
            "UPDATE shares SET owner_email=?2 WHERE share_id=?1",
            params![name, bob.email],
        )
        .unwrap();
        official(&c, name);
        alive(&c, T);
        let terms = offers::Terms {
            rate_milli,
            ..TERMS
        };
        offers::create(&c, &bob, name, &terms, T).unwrap();
    }
    let ts = T + 3 * DAY_MS;
    alive(&c, ts);
    let peers = || {
        listing_advice::review(&c, &offer(&c, &id).unwrap(), ts).unwrap()["peers"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(peers(), 2);
    relay(&c, "cheap");
    assert_eq!(peers(), 1);
    relay(&c, SHARE);
    assert_eq!(peers(), 1);
}
