use super::*;
use token::PATH;

const ID: &str = "gpt-6.1-sol";
const ORIGIN: &str = "https://example.test";

fn row(supplier: &str, ppm: u64) -> Value {
    json!({"model":ID, "supplier":supplier, "quote":"private-quote", "available":1,
        "coefficientPpm":ppm, "requests":40, "successes":39,
        "price":{"rates":{"standard/base":{"input":"2000000","output":"10000000"}}}})
}

fn catalog(rows: Vec<Value>) -> Value {
    json!({"enabled":true,"open":true,"models":rows,"email":"private@example.test"})
}

fn document(query: &str, catalog: Option<&Value>) -> String {
    let mut shell = test_shell(PATH);
    let mut preview = String::new();
    let mut robots = robots_meta_for(true, RouteClass::Public, PATH, Some(query));
    let mut model = None;
    if robots.is_none() {
        preview = preview_intro(&PAGES[PATH]);
        (model, robots) = token::render(
            &mut shell,
            &mut preview,
            catalog,
            token::offer_from(Some(query)).as_deref(),
        );
    }
    let head = head_injection(ORIGIN, PATH, robots, model.as_deref());
    inject_shell(shell, &head, &preview).unwrap()
}

fn check_url(html: &str, suffix: &str) {
    let url = format!("{ORIGIN}{PATH}{suffix}");
    assert!(html.contains(&format!(r#"rel="canonical" href="{url}""#)));
    assert!(html.contains(&format!(r#"property="og:url" content="{url}""#)));
}

#[test]
fn published_model_updates_tags_flight_breadcrumb_and_bilingual_preview() {
    let mut offer = row("codex_oauth", 100_000);
    offer["trialAvailable"] = json!(true);
    let html = document("model=gpt-6.1-sol&model=other", Some(&catalog(vec![offer])));
    check_tags(
        &html,
        "GPT-6.1 Sol API, from $0.20 in / $1.00 out per 1M tokens | TokenSwitch",
        "GPT-6.1 Sol API · 90% off list price · 1 supplier · 97.5% success in 24h. Pay as you go through one OpenAI-compatible endpoint. Try it free first.",
    );
    check_url(&html, "?model=gpt-6.1-sol");
    assert!(html.contains(r#""position":3"#) && html.contains(r#""name":"GPT-6.1 Sol""#));
    assert_eq!(html.matches("<h1>").count(), 1);
    assert!(html.contains("<section><h2>GPT-6.1 Sol</h2>"));
    assert!(html.contains("OpenAI OAuth") && html.contains("每百万 Token 输入 $0.20 / 输出 $1.00"));
    assert!(
        html.contains("39 of 40 requests succeeded")
            && html.contains("24 小时 40 次请求成功 39 次")
    );
    for hidden in [
        "noindex",
        "private-",
        r#""@type":"Product""#,
        r#""@type":"Offer""#,
    ] {
        assert!(!html.contains(hidden));
    }
}

#[test]
fn card_order_groups_endpoints_and_explicit_offer_keeps_its_own_price() {
    let mut busy = row("codex", 125_000);
    busy["available"] = json!(0);
    busy["busy"] = json!(1);
    let mut slower = row("router_verified", 100_000);
    slower["burnMilli"] = json!(1500);
    slower["requests"] = json!(2);
    slower["successes"] = json!(2);
    let mut lead = row("codex", 125_000);
    lead["price"]["rates"]["standard/base"]["input"] = json!("100001");
    let mut tied = row("codex_oauth", 125_000);
    tied["speed"] = json!({"firstMsP50":500});
    lead["speed"] = json!({"firstMsP50":200});
    let data = catalog(vec![busy, slower, tied, lead]);
    let html = document("model=gpt-6.1-sol", Some(&data));
    assert!(html.contains("from $0.012500125 in / $1.25 out"));
    assert!(html.contains("87.5% off list price · 3 suppliers") && html.contains("官方价 1.25 折"));
    assert!(html.contains("Custom source") && html.contains("自定义来源"));
    assert_eq!(html.matches("OpenAI API Key").count(), 1);
    assert!(!html.contains("router_verified"));
    let offer = document(
        "model=ignored&offer=router_verified%2Fgpt-6.1-sol&use=calls",
        Some(&data),
    );
    check_url(&offer, "?model=gpt-6.1-sol");
    check_tags(
        &offer,
        "GPT-6.1 Sol API, $0.20 in / $1.00 out per 1M tokens | TokenSwitch",
        "GPT-6.1 Sol API · 90% off list price · 3 suppliers. Pay as you go through one OpenAI-compatible endpoint.",
    );
    let list = document("", Some(&data));
    assert_eq!(list.matches("<article>").count(), 1);
    assert_eq!(
        list.matches(r#"<a href="/token-market/?model=gpt-6.1-sol">gpt-6.1-sol</a>"#)
            .count(),
        1
    );
    assert!(list.contains("From $0.012500125 in / $1.25 out") && list.contains("3 家在售"));
    assert!(list.contains(r#""numberOfItems":1"#));
}

#[test]
fn unavailable_models_do_not_advertise_a_buyable_price() {
    for (key, value) in [
        ("price", Value::Null),
        ("quote", json!("")),
        ("available", json!(0)),
        ("open", json!(false)),
        ("enabled", json!(false)),
    ] {
        let mut data = catalog(vec![row("codex", 100_000)]);
        if matches!(key, "open" | "enabled") {
            data[key] = value
        } else {
            data["models"][0][key] = value
        }
        let html = document("model=gpt-6.1-sol", Some(&data));
        check_tags(
            &html,
            "GPT-6.1 Sol | TokenSwitch",
            "GPT-6.1 Sol is unavailable right now. See other models on the Token Market.",
        );
        assert!(html.contains("noindex"));
        assert_eq!(
            sitemap_body(ORIGIN, Some(&data)),
            sitemap_body(ORIGIN, None)
        );
    }
}

#[test]
fn private_invalid_and_unknown_links_keep_the_generic_head() {
    let data = catalog(vec![row("codex", 100_000)]);
    for (query, catalog) in [
        ("model=%3Cscript%3Eunknown%3C%2Fscript%3E", Some(&data)),
        ("offer=codex/unknown&model=gpt-6.1-sol", Some(&data)),
        ("model=gpt-6.1-sol&view=usage", Some(&data)),
        ("offer=codex/gpt-6.1-sol&ticket=unknown", Some(&data)),
        ("model=gpt-6.1-sol", None),
    ] {
        let html = document(query, catalog);
        check_tags(&html, &PAGES[PATH].title, &PAGES[PATH].description);
        check_url(&html, "");
        assert!(
            html.contains("noindex") && !html.contains("unknown") && !html.contains("<section>")
        );
    }
}

#[test]
fn published_ids_are_encoded_in_links_and_escaped_in_markup() {
    let mut offer = row("internal_id", 125_000);
    offer["model"] = json!("vendor/m&</script>");
    let mut rows = vec![offer; 51];
    for n in 0..50 {
        let mut other = row("codex", 100_000);
        other["model"] = json!(format!("m{n}"));
        rows.push(other);
    }
    let data = catalog(rows);
    let html = document(
        "offer=internal_id/vendor%2Fm%26%3C%2Fscript%3E",
        Some(&data),
    );
    check_url(&html, "?model=vendor%2Fm%26%3C%2Fscript%3E");
    assert!(html.contains("vendor/m&amp;&lt;/script&gt;") && html.contains(r#"\u003c/script>"#));
    assert_eq!(html.matches("<article>").count(), 50);
    assert!(html.contains(r#""numberOfItems":50"#));
    for hidden in ["vendor/m&</script>", "internal_id", "private"] {
        assert!(!html.contains(hidden));
    }
}

#[test]
fn home_and_sitemap_link_only_distinct_buyable_models() {
    let mut offline = row("codex", 10_000);
    offline["available"] = json!(0);
    let mut missing = row("codex", 100_000);
    missing["price"] = Value::Null;
    missing["model"] = json!("missing");
    let mut data = catalog(vec![
        offline,
        missing,
        row("codex_oauth", 100_000),
        row("codex", 200_000),
    ]);
    let model = |id| json!({"model":id,"inputTokens":0,"outputTokens":0,"cacheReadTokens":0,"cacheCreationTokens":0,"totalTokens":0});
    let usage = json!({"period":"24h","bucketGranularity":"hour","days":1,"inputTokens":0,"outputTokens":0,
        "cacheReadTokens":0,"cacheCreationTokens":0,"totalTokens":0,"daily":[],"activeShares":0,"activeClients":0,
        "models":[model(ID),model("missing"),model("<text>")]});
    let usage: GlobalUsageResponse = serde_json::from_value(usage).unwrap();
    for source in [Some(&data), None] {
        let stats = PublicNetworkStatsResponse {
            active_shares: 0,
            active_clients: 0,
        };
        let home = render_home_body(None, Some((stats, Some(usage.clone()))), source);
        assert_eq!(home.contains(&token::link(ID)), source.is_some());
        assert!(home.contains("missing, &lt;text&gt;") && !home.contains("model=missing"));
    }
    assert_eq!(sitemap_body(ORIGIN, None).matches("<loc>").count(), 7);
    let xml = sitemap_body(ORIGIN, Some(&data));
    assert_eq!(xml.matches("<loc>").count(), 8);
    assert!(xml.contains("<loc>https://example.test/token-market/?model=gpt-6.1-sol</loc>"));
    for n in 0..205 {
        let mut offer = row("codex", 100_000);
        offer["model"] = json!(format!("vendor/{n}"));
        data["models"].as_array_mut().unwrap().push(offer);
    }
    let xml = sitemap_body(ORIGIN, Some(&data));
    assert_eq!(xml.matches("?model=").count(), 200);
    assert!(xml.contains("?model=vendor%2F0</loc>"));
}
