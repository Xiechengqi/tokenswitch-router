//! Next exports the same per-route metadata it uses after hydration. At
//! request time we add the serving origin, indexing policy and an anonymous
//! snapshot. Shared items also replace the matching metadata in the initial
//! Next payload so the same title survives hydration.
use std::{collections::BTreeMap, sync::LazyLock};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};

use crate::models::{GlobalUsageResponse, PublicNetworkStatsResponse};
use crate::{ServerState, market_alerts::provider_family_name, share_daily};

#[derive(Deserialize)]
struct PublicPage {
    name: String,
    title: String,
    description: String,
    #[serde(rename = "zhName")]
    zh_name: String,
    #[serde(rename = "zhDescription")]
    zh_description: String,
}

static PAGES: LazyLock<BTreeMap<String, PublicPage>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../frontend/lib/public-pages.json"))
        .expect("invalid public page registry")
});

#[derive(Deserialize)]
struct PrivateViews {
    parameters: Vec<String>,
    views: Vec<String>,
}

static PRIVATE: LazyLock<PrivateViews> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../frontend/lib/private-views.json"))
        .expect("invalid private view rules")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteClass {
    Public,
    Console,
}

fn classify_route(path: &str) -> Option<RouteClass> {
    if PAGES.contains_key(path) {
        return Some(RouteClass::Public);
    }
    match path.trim_matches('/') {
        "client-activation" | "client-login" | "clients" | "gateway" | "logs" | "markets"
        | "rentals" | "metrics" | "operations" | "settings" | "wallet-checkout" => {
            Some(RouteClass::Console)
        }
        rest if rest == "account" || rest.starts_with("account/") => Some(RouteClass::Console),
        _ => None,
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_json_for_html(json: &str) -> String {
    // JSON-LD inside a script tag must not be able to close the tag early.
    json.replace('<', "\\u003c")
}

/// SEO + security headers shared by every UI document response. CSP is
/// deliberately not set: the shell relies on inline bootstrap scripts, so a
/// partial policy would break the app for no real gain.
fn apply_document_headers(builder: axum::http::response::Builder) -> axum::http::response::Builder {
    builder
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(
            "strict-transport-security",
            "max-age=15552000; includeSubDomains",
        )
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "SAMEORIGIN")
        .header("referrer-policy", "strict-origin-when-cross-origin")
}

fn document_response(html: String, status: StatusCode, method: &Method) -> Response {
    let builder = apply_document_headers(Response::builder().status(status));
    let body = if *method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(html)
    };
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Owned copy of everything the document layer needs from a request.
/// `Request<Body>` is not `Sync` (the body is only `Send`), so a `&Request`
/// must never be held across an `.await` — handlers build this upfront and
/// the borrow ends before the future does any work.
#[derive(Debug, Clone)]
pub(super) struct DocumentRequest {
    pub host: String,
    pub method: Method,
    pub path: String,
    pub query: Option<String>,
}

impl DocumentRequest {
    pub(super) fn from_request(req: &Request) -> Self {
        Self {
            host: req
                .headers()
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string(),
            method: req.method().clone(),
            path: req.uri().path().to_string(),
            query: req.uri().query().map(str::to_string),
        }
    }
}

/// A page path, as opposed to a static asset. `ui_document_fallback_path`
/// also admits `*.txt`, because the static export's RSC payloads
/// (`/share-market/index.txt`, `__next.*.txt`) live there; those belong to the
/// asset server. Treating them as documents 404s every payload the Next router
/// fetches on a navbar click, and it falls back to a full page load.
fn is_document_path(path: &str) -> bool {
    super::ui_document_fallback_path(path) && !path.ends_with(".txt")
}

fn normalized_route(path: &str) -> String {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        "/".into()
    } else {
        format!("/{trimmed}/")
    }
}

/// Document-aware serving for GET/HEAD requests. Returns:
/// - `None` when the path is not document-like, so the caller falls through
///   to static assets and the tunnel proxy;
/// - a 308 to the canonical trailing-slash path for valid routes requested
///   in a non-canonical form;
/// - an injected document for valid routes;
/// - a real 404 (with the shell, for the SPA not-found view) otherwise.
pub(super) async fn serve_document(state: &ServerState, doc: DocumentRequest) -> Option<Response> {
    let path = doc.path.as_str();
    // Requests for the underlying export must not bypass canonicalization
    // and private robots headers through the raw asset handler.
    let document = path
        .strip_suffix("index.html")
        .filter(|base| base.ends_with('/'))
        .unwrap_or(path);
    if !is_document_path(document) {
        return None;
    }
    let route_path = normalized_route(document);
    let Some(class) = classify_route(&route_path) else {
        return Some(not_found_document_response(&doc.method));
    };
    if path != route_path {
        let mut location = route_path.clone();
        if let Some(query) = doc.query.as_deref() {
            location.push('?');
            location.push_str(query);
        }
        return axum::response::Redirect::permanent(&location)
            .into_response()
            .into();
    }
    let apex = is_apex_host(&state.config.tunnel_domain, &doc.host);
    if !apex && route_path == "/login/" {
        return Some(not_found_document_response(&doc.method));
    }
    let robots = robots_meta_for(apex, class, &route_path, doc.query.as_deref());
    Some(seo_document_response(state, &doc, &route_path, robots).await)
}

// Cloudflare preserves the visitor scheme even when the origin connection
// uses HTTP. Never infer it from the local socket, which may sit behind TLS.
fn http_visitor(headers: &HeaderMap) -> bool {
    headers
        .get("cf-visitor")
        .and_then(|value| serde_json::from_slice::<Value>(value.as_bytes()).ok())
        .is_some_and(|v| v["scheme"] == "http")
}

pub(super) fn host_redirect(state: &ServerState, req: &Request) -> Option<Response> {
    let apex = &state.config.tunnel_domain;
    let host = super::request_host(req);
    let domain = crate::config::tunnel_domain_host(apex)?;
    let name = crate::config::tunnel_domain_host(&host)?;
    let path = req.uri().path();
    // Keep the HTTPS rule confined to known Router UI documents. API clients,
    // asset requests, tenants and tunnel traffic must retain their own scheme.
    let upgrade = name == domain
        && !state.config.use_localhost
        && matches!(*req.method(), Method::GET | Method::HEAD)
        && http_visitor(req.headers())
        && classify_route(&normalized_route(path)).is_some();
    if name != format!("www.{domain}") && !upgrade {
        return None;
    }
    let mut location = format!("https://{apex}{path}");
    if let Some(query) = req.uri().query() {
        location.push('?');
        location.push_str(query);
    }
    Some(axum::response::Redirect::permanent(&location).into_response())
}

fn canonical_origin(state: &ServerState, host: &str) -> String {
    if state.config.tunnel_domain.is_empty() {
        format!("https://{host}")
    } else {
        state.config.web_origin()
    }
}

fn is_apex_host(tunnel_domain: &str, host: &str) -> bool {
    let Some(apex) = crate::config::tunnel_domain_host(tunnel_domain) else {
        return true;
    };
    crate::config::tunnel_domain_host(host)
        .is_some_and(|name| name == apex || name == format!("www.{apex}"))
}

fn robots_meta_for(
    apex: bool,
    class: RouteClass,
    path: &str,
    query: Option<&str>,
) -> Option<&'static str> {
    if !apex {
        return Some("noindex, nofollow");
    }
    let private_view =
        url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()).any(|(key, value)| {
            path == "/login/"
                || PRIVATE.parameters.iter().any(|k| k == &key)
                || (matches!(key.as_ref(), "view" | "tab")
                    && PRIVATE.views.iter().any(|v| v == &value))
                || (key == "scope" && value == "mine")
        });
    (class == RouteClass::Console || private_view).then_some("noindex")
}

fn head_injection(origin: &str, path: &str, robots: Option<&str>) -> String {
    let url = escape_html(&format!("{origin}{path}"));
    let mut out =
        format!(r#"<link rel="canonical" href="{url}"/><meta property="og:url" content="{url}"/>"#);
    if let Some(robots) = robots {
        out.push_str(&format!(
            r#"<meta data-router="" name="robots" content="{robots}"/>"#
        ));
    } else if let Some(page) = PAGES.get(path) {
        let graph = if path == "/" {
            vec![
                json!({"@type":"WebSite","name":"TokenSwitch","alternateName":"TokenSwitch Router","url":format!("{origin}/")}),
                json!({"@type":"Organization","name":"TokenSwitch","url":"https://tokenswitch.org/","logo":format!("{origin}/router-logo.svg")}),
            ]
        } else {
            vec![json!({"@type":"BreadcrumbList","itemListElement":[
                {"@type":"ListItem","position":1,"name":"TokenSwitch Router","item":format!("{origin}/")},
                {"@type":"ListItem","position":2,"name":page.name,"item":format!("{origin}{path}")},
            ]})]
        };
        let ld = json!({"@context":"https://schema.org","@graph":graph});
        out.push_str(&format!(r#"<script type="application/ld+json" id="router-schema" data-path="{path}">{}</script>"#,escape_json_for_html(&ld.to_string())));
    }
    out
}

fn early_catalog_endpoint(path: &str, query: Option<&str>) -> Option<&'static str> {
    // rootTaskHref can send a query-bearing home to a different page.
    if path == "/" {
        return query.is_none_or(str::is_empty).then_some("/v1/dashboard");
    }
    // Only the untouched default shop view. Filters, deep links and Share
    // subdomains all keep the normal client request path.
    let default_view = match path {
        "/share-market/" | "/token-market/" | "/client-market/" => "catalog",
        "/vouchers/" => "shop",
        _ => return None,
    };
    if let Some(query) = query.filter(|q| !q.is_empty()) {
        let params: Vec<_> = url::form_urlencoded::parse(query.as_bytes()).collect();
        if params.len() != 1 || params[0].0 != "view" || params[0].1 != default_view {
            return None;
        }
    }
    match path {
        "/share-market/" => Some("/v1/share-daily/catalog"),
        "/token-market/" => Some("/v1/token-market/models"),
        "/client-market/" => {
            Some("/v1/client-market/online/listings?includeAvailableHours24=false")
        }
        "/vouchers/" => Some("/v1/public/voucher-listings"),
        _ => None,
    }
}

fn early_catalog_script(endpoint: &str) -> String {
    // A failed storage read leaves auth undefined. Only a known guest may
    // preload the dashboard without a Bearer, and must never send cookies.
    let dashboard = endpoint == "/v1/dashboard";
    let (guard, credentials, timeout, cleanup, finish) = if dashboard {
        (
            r#"if(!auth)return;
if(!token&&(auth.accessToken||auth.refreshToken||auth.email))return;
var started=Date.now();"#,
            r#"...(token?{credentials:"same-origin"}:{credentials:"omit"})"#,
            10000,
            "delete window.__routerCatalogPreloadAuth[u];",
            r#"var now=Date.now();if(c.signal.aborted||now-started>10000){drop();return}
result.completedAt=now;result.loginEpoch=auth.loginEpoch;result.email=auth.email;
setTimeout(drop,15001);"#,
        )
    } else {
        ("", r#"credentials:"same-origin""#, 8000, "", "")
    };
    format!(
        r#"<script>(function(){{
var u={endpoint:?},c=new AbortController(),token="";
try{{var auth=JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2")||"{{}}")||{{}};
if(auth.accessToken&&Date.parse(auth.expiresAt||"")>Date.now()+10000)token=auth.accessToken}}catch(e){{}}
{guard}
window.__routerCatalogPreload=window.__routerCatalogPreload||{{}};
window.__routerCatalogPreloadAuth=window.__routerCatalogPreloadAuth||{{}};
window.__routerCatalogPreloadAuth[u]=token;
function drop(){{delete window.__routerCatalogPreload[u];{cleanup}}}
var headers=token?{{authorization:"Bearer "+token}}:undefined;
var timer=setTimeout(function(){{c.abort();drop()}},{timeout});
window.__routerCatalogPreload[u]=fetch(u,{{cache:"no-store",{credentials},signal:c.signal,headers:headers}})
.then(function(r){{
if({dashboard}&&r.status!==200){{clearTimeout(timer);c.abort();drop();return}}
return r.arrayBuffer().then(function(body){{
clearTimeout(timer);
var result={{status:r.status,headers:r.headers,body:body}};
{finish}
return result
}})}}).catch(function(){{clearTimeout(timer);drop()}})
}})();</script>"#
    )
}

fn inject_early_catalog(
    head: &mut String,
    doc: &DocumentRequest,
    apex: bool,
    robots: Option<&str>,
) {
    if doc.method == Method::GET
        && robots.is_none()
        && apex
        && let Some(endpoint) = early_catalog_endpoint(&doc.path, doc.query.as_deref())
    {
        head.push_str(&early_catalog_script(endpoint));
    }
}

const PREVIEW: &str = r#"<div id="router-preview">"#;

// Frontend builds verify this slot. Never fall back to a bare shell when the
// head is missing: that could silently drop a private document's noindex.
fn inject_shell(mut shell: String, head: &str, preview: &str) -> Option<String> {
    if !preview.is_empty() {
        let start = shell.find(PREVIEW)? + PREVIEW.len();
        shell.insert_str(start, preview);
    }
    let end = shell.find("</head>")?;
    shell.insert_str(end, head);
    Some(shell)
}

fn preview_intro(page: &PublicPage) -> String {
    let mut out = format!(
        r#"<div class="preview-header"><a href="/"><img src="/router-logo.svg" alt="" width="32" height="32">{}</a><nav aria-label="TokenSwitch">"#,
        bilingual_text("Home", "首页")
    );
    for path in [
        "/token-market/",
        "/share-market/",
        "/client-market/",
        "/vouchers/",
        "/providers/",
    ] {
        let label = bilingual_text(&PAGES[path].name, &PAGES[path].zh_name);
        out.push_str(&format!(r#"<a href="{path}">{label}</a>"#));
    }
    let login = &PAGES["/login/"];
    out.push_str(&format!(
        r#"</nav><a href="/login/">{}</a></div><h1>{}</h1><p>{}</p>"#,
        bilingual_text(&login.name, &login.zh_name),
        bilingual_text(&page.name, &page.zh_name),
        bilingual_text(&page.description, &page.zh_description)
    ));
    out
}

fn bilingual_text(en: &str, zh: &str) -> String {
    format!(
        r#"<span class="i18n-en">{}</span><span class="i18n-zh">{}</span>"#,
        escape_html(en),
        escape_html(zh)
    )
}

fn money_minor_to_usd(minor: i64) -> String {
    format!("{:.2}", minor as f64 / 100.0)
}

fn micros_to_usd(text: &str) -> Option<String> {
    let micros: i64 = text.parse().ok()?;
    Some(format!("{:.2}", micros as f64 / 1_000_000.0))
}

fn compact_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1e9)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

fn seat_price_line(seat: &Value) -> String {
    let pricing = seat
        .get("pricingModel")
        .and_then(Value::as_str)
        .unwrap_or("");
    if pricing == "free" || pricing.is_empty() && seat.get("cyclePriceMinor").is_none() {
        return "Free".to_string();
    }
    let currency = seat
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("USD");
    if let Some(minor) = seat.get("cyclePriceMinor").and_then(Value::as_i64) {
        let interval = seat
            .get("billingInterval")
            .and_then(Value::as_str)
            .unwrap_or("prepaid_calendar_month");
        let unit = if interval.contains("month") {
            "/month"
        } else {
            "/cycle"
        };
        return format!(
            "{} {} {}{}",
            currency,
            money_minor_to_usd(minor),
            "per seat".to_string(),
            unit
        )
        .replace("  ", " ");
    }
    if let Some(minor) = seat.get("dailyRateMinor").and_then(Value::as_i64) {
        return format!("{} {}/day", currency, money_minor_to_usd(minor));
    }
    "Free".to_string()
}

/// The same wording as the cards: a discount, never a multiplier.
fn list_price_text(ppm: u64) -> String {
    if ppm == 1_000_000 {
        return bilingual_text("List price", "官方原价");
    }
    if ppm > 1_000_000 {
        let above = (ppm - 1_000_000) as f64 / 10_000.0;
        return bilingual_text(
            &format!("{above}% above list price"),
            &format!("比官方价高 {above}%"),
        );
    }
    let off = (1_000_000 - ppm) as f64 / 10_000.0;
    let tenths = ppm as f64 / 100_000.0;
    bilingual_text(
        &format!("{off}% off list price"),
        &format!("官方价 {tenths} 折"),
    )
}

fn render_token_market_body(models: &[Value]) -> String {
    if models.is_empty() {
        return format!(
            "<p>{}</p>",
            bilingual_text("No models published yet.", "暂时没有已发布的模型。")
        );
    }
    let mut out = String::from("<ul>");
    for row in models {
        let name = escape_html(row["model"].as_str().unwrap_or("Model"));
        let mut facts = Vec::new();
        if let Some(supplier) = row["supplier"].as_str() {
            let (zh, en) = crate::secret_protection::supplier_name(supplier);
            // The display helper falls back to the internal ID for unknown suppliers.
            if en != supplier {
                facts.push(if zh == en {
                    escape_html(&en)
                } else {
                    bilingual_text(&en, &zh)
                });
            }
        }
        // Display the published multiplier only when the UI has a base tariff.
        // Never copy a quote, account address or the raw JSON into a document.
        if row["price"]["rates"]["standard/base"].is_object()
            && let Some(ppm) = row["coefficientPpm"].as_u64()
        {
            facts.push(list_price_text(ppm));
        }
        if let (Some(ok), Some(total)) = (row["successes"].as_u64(), row["requests"].as_u64())
            && total > 0
        {
            facts.push(bilingual_text(
                &format!("{ok} of {total} requests succeeded in 24h"),
                &format!("24 小时 {total} 次请求成功 {ok} 次"),
            ));
        }
        out.push_str(&format!(
            "<li><article><h2>{name}</h2><p>{}</p></article></li>",
            facts.join(" · ")
        ));
    }
    out.push_str("</ul>");
    out
}

/// The shop's own rows at its default $30 a day, or none when it is empty.
fn render_daily_body(catalog: &Value) -> Option<String> {
    let items = catalog["items"].as_array()?;
    let mut out = String::from("<ul>");
    let mut names = Vec::new();
    for item in items.iter().take(50) {
        let Some(rate) = item["rateMilli"].as_i64() else {
            continue;
        };
        // Never quote a price that the page would not let the reader pay.
        if !item["blockedReason"].is_null() {
            continue;
        }
        let name = plan_name(item);
        let whole = item["whole"] == true;
        let daily = if whole {
            item["totalDailyUsd"].as_i64()
        } else {
            catalog["dailyUsd"].as_i64()
        };
        let Some(daily) = daily else { continue };
        let price = money_minor_to_usd(share_daily::monthly_price_cents(daily, rate));
        let mut facts = vec![if whole {
            bilingual_text(
                &format!("Whole Share, 30 days: ${price}"),
                &format!("整租 30 天 ${price}"),
            )
        } else {
            bilingual_text(
                &format!("${daily} a day, 30 days: ${price}"),
                &format!("每天 ${daily}，30 天 ${price}"),
            )
        }];
        if rate < 1000 {
            let off = (1000 - rate) as f64 / 10.0;
            let tenths = rate as f64 / 100.0;
            facts.push(bilingual_text(
                &format!("{off}% off"),
                &format!("{tenths} 折"),
            ));
        }
        out.push_str(&format!(
            "<li><article><h2>{}</h2><p>{}</p></article></li>",
            match custom_source_name(item, "自定义来源") {
                Some(zh) => bilingual_text(&name, &zh),
                None => escape_html(&name),
            },
            facts.join(" · ")
        ));
        names.push(name);
    }
    if names.is_empty() {
        // A different amount may still be available on a listed Share.
        return (!items.is_empty()).then(|| format!("<p>{}</p>", bilingual_text(
            "No offers match this quota right now. Try another amount or set a stock alert.",
            "暂时没有符合当前额度的挂售，可以换个额度或设有货提醒。",
        )));
    }
    out.push_str("</ul>");
    out.push_str(&item_list(&names));
    Some(out)
}

fn item_list(names: &[String]) -> String {
    let items: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| json!({"@type":"ListItem","position":i+1,"name":name}))
        .collect();
    let list = json!({"@context":"https://schema.org","@type":"ItemList","numberOfItems":names.len(),"itemListElement":items});
    format!(
        r#"<script type="application/ld+json">{}</script>"#,
        escape_json_for_html(&list.to_string())
    )
}

fn empty_share_body(token_open: bool) -> String {
    let (en, zh) = if token_open {
        (
            r#" or pay as you go on the <a href="/token-market/">Token Market</a>"#,
            r#"，或在 <a href="/token-market/">Token 市场</a>按用量付费"#,
        )
    } else {
        ("", "")
    };
    format!(
        r#"<p><span class="i18n-en">Nobody is renting out daily quota right now. You can set a stock alert{en}.</span><span class="i18n-zh">现在没有人出租每日额度，可以设有货提醒{zh}。</span></p>"#
    )
}

// Public listings include occupied seats. Filter before limiting the rows
// and building the ItemList, so both previews describe the same offers.
fn available_seats(mut catalog: Value) -> Option<String> {
    let listings = catalog["listings"].as_array_mut()?;
    listings.retain_mut(|listing| {
        let Some(seats) = listing["seats"].as_array_mut() else {
            return false;
        };
        seats.retain(|seat| seat["publiclyAvailable"] == true);
        !seats.is_empty()
    });
    (!listings.is_empty()).then(|| render_catalog(&catalog, Market::Share))
}

fn render_share_market_body(catalog: &Value, listings: &[Value]) -> String {
    let mut out = String::new();
    let trial_hours = catalog
        .get("trialHours")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if trial_hours > 0 {
        out.push_str(&format!(
            "<p>{}</p>",
            bilingual_text(
                &format!(
                    "Paid seats include a {trial_hours}-hour healthy-service free trial by default."
                ),
                &format!("付费座位默认含 {trial_hours} 小时健康服务试用。"),
            )
        ));
    }
    out.push_str("<ul>");
    for listing in listings {
        let name = listing
            .get("shareName")
            .and_then(Value::as_str)
            .unwrap_or("Share");
        let apps = listing
            .get("supportedApps")
            .and_then(Value::as_array)
            .map(|apps| {
                apps.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let provider = listing
            .get("providerIdentity")
            .and_then(|p| p.get("displayName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let online = listing
            .get("shareOnline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push_str("<li><article>");
        out.push_str(&format!("<h2>{}</h2>", escape_html(name)));
        let mut facts = Vec::new();
        if !apps.is_empty() {
            facts.push(format!(
                "{}{}",
                bilingual_text("Apps: ", "应用："),
                escape_html(&apps)
            ));
        }
        if !provider.is_empty() {
            facts.push(format!(
                "{}{}",
                bilingual_text("Provider type: ", "供应商类型："),
                escape_html(provider)
            ));
        }
        facts.push(if online {
            bilingual_text("Currently online", "当前在线")
        } else {
            bilingual_text("Currently offline", "当前离线")
        });
        out.push_str(&format!("<p>{}</p>", facts.join(" · ")));
        if let Some(seats) = listing.get("seats").and_then(Value::as_array) {
            out.push_str("<ul>");
            for seat in seats {
                let mut seat_facts = vec![seat_price_line(seat)];
                if let Some(limit) = seat.get("tokenLimit").and_then(Value::as_u64) {
                    seat_facts.push(format!("{} tokens quota", compact_tokens(limit)));
                }
                if let Some(vq) = seat.get("valueQuota") {
                    if let Some(usd) = vq
                        .get("limitUsdMicros")
                        .and_then(Value::as_str)
                        .and_then(micros_to_usd)
                    {
                        seat_facts.push(format!("US${} API value quota", usd));
                    }
                }
                if let Some(hours) = seat.get("trialHours").and_then(Value::as_i64) {
                    if hours > 0 {
                        seat_facts.push(format!("{}h free trial", hours));
                    }
                }
                let status = seat.get("status").and_then(Value::as_str).unwrap_or("");
                if !status.is_empty() {
                    seat_facts.push(format!("status: {}", status));
                }
                out.push_str(&format!(
                    "<li>{}</li>",
                    escape_html(&seat_facts.join(" · "))
                ));
            }
            out.push_str("</ul>");
        }
        out.push_str("</article></li>");
    }
    out.push_str("</ul>");
    out.push_str("<p><a href=\"https://tokenswitch.org\">What is TokenSwitch?</a> · <a href=\"https://docs.tokenswitch.org\">Documentation</a></p>");
    out
}

fn client_title(listing: &Value) -> &str {
    listing["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| listing["label"].as_str())
        .unwrap_or("TokenSwitch client")
}

fn render_client_market_body(listings: &[Value]) -> String {
    if listings.is_empty() {
        return format!(
            "<p>{}</p>",
            bilingual_text(
                "No clients are listed for rent right now.",
                "暂时没有可租用的 Client。"
            )
        );
    }
    let mut out = String::from("<ul>");
    for listing in listings {
        let title = escape_html(client_title(listing));
        let mut facts = Vec::new();
        if let Some(country) = listing["country"].as_str() {
            facts.push(escape_html(country));
        }
        let hardware = &listing["hardware"];
        if let Some(cpu) = hardware["cpu"].as_u64() {
            facts.push(bilingual_text(
                &format!("{cpu} CPU cores"),
                &format!("{cpu} 个 CPU 核心"),
            ));
        }
        if let Some(memory) = hardware["memoryBytes"].as_u64() {
            facts.push(format!(
                "{:.1} GiB {}",
                memory as f64 / 1073741824.0,
                bilingual_text("RAM", "内存")
            ));
        }
        if let Some(price) = listing["cyclePriceMinor"].as_i64() {
            facts.push(format!("US${}/month", money_minor_to_usd(price)));
        }
        if let Some(uptime) = listing["onlineRate24h"].as_f64() {
            facts.push(bilingual_text(
                &format!("24h uptime {uptime:.0}%"),
                &format!("24 小时在线率 {uptime:.0}%"),
            ));
        }
        out.push_str(&format!(
            "<li><article><h2>{title}</h2><p>{}</p></article></li>",
            facts.join(" · ")
        ));
    }
    out.push_str("</ul>");
    out
}

fn guide_money(cents: u64) -> String {
    let mut dollars = (cents / 100).to_string();
    let mut i = dollars.len();
    while i > 3 {
        i -= 3;
        dollars.insert(i, ',');
    }
    format!("${dollars}.{:02}", cents % 100)
}

fn guide_stat(market: Market, part: &Value) -> String {
    if part.is_null() || (!matches!(market, Market::Client) && part["open"] != true) {
        return String::new();
    }
    let key = match market {
        Market::Token => "models",
        Market::Share => "offers",
        Market::Client => "available",
    };
    let n = part[key].as_u64().unwrap_or_default();
    if n == 0 {
        return bilingual_text("Out of stock; you can set an alert", "暂时没货，可设提醒");
    }
    let plural = if n == 1 { "" } else { "s" };
    match market {
        Market::Token => {
            let en = format!("{n} model{plural} available");
            let zh = format!("{n} 个模型可用");
            let Some(ppm) = part["lowestPpm"].as_u64() else {
                return bilingual_text(&en, &zh);
            };
            let percent = ppm.abs_diff(1_000_000) as f64 / 10_000.0;
            match ppm {
                1_000_000 => bilingual_text(
                    &format!("from List price · {en}"),
                    &format!("原价起 · {zh}"),
                ),
                0..1_000_000 => bilingual_text(
                    &format!("up to {percent}% off · {en}"),
                    &format!("{} 折起 · {zh}", ppm as f64 / 100_000.0),
                ),
                _ => bilingual_text(
                    &format!("from {percent}% above list · {en}"),
                    &format!("溢价 {percent}%起 · {zh}"),
                ),
            }
        }
        Market::Share => {
            let Some(price) = part["from30"].as_u64().map(guide_money) else {
                return String::new();
            };
            bilingual_text(
                &format!("$30 a day, 30 days from {price} · {n} available"),
                &format!("每天 $30 额度，30 天 {price} 起 · {n} 个可买"),
            )
        }
        Market::Client => {
            let (en, zh) = match part["fromCents"].as_u64() {
                None => return String::new(),
                Some(0) => ("Some are free".into(), "有免费的".into()),
                Some(cents) => {
                    let price = guide_money(cents);
                    (format!("from {price}/month"), format!("{price}/月起"))
                }
            };
            let (approval, approval_zh) = if part["approval"] == true {
                (" · seller approval needed", " · 需卖家批准")
            } else {
                ("", "")
            };
            bilingual_text(
                &format!("{en} · {n} machine{plural} rentable{approval}"),
                &format!("{zh} · {n} 台可租{approval_zh}"),
            )
        }
    }
}

type HomeStats = (PublicNetworkStatsResponse, Option<GlobalUsageResponse>);

fn render_home_body(guide: Option<&Value>, stats: Option<HomeStats>) -> String {
    let mut out = String::with_capacity(4096);
    if let Some(guide) = guide {
        out.push_str(&format!(
            r#"<section class="preview-guide" aria-labelledby="preview-guide-title"><h2 id="preview-guide-title">{}</h2>"#,
            bilingual_text("How do you want to use AI?", "你要怎么用？")
        ));
        for (path, query, usage, description, stat) in [
            (
                "/token-market/",
                "?use=calls",
                bilingual_text(
                    "Occasional use, or calls from a program",
                    "偶尔用，或给程序调用",
                ),
                bilingual_text(
                    "Pay per use, only for what you use.",
                    "按用量付费，用多少付多少。",
                ),
                guide_stat(Market::Token, &guide["token"]),
            ),
            (
                "/share-market/",
                "",
                bilingual_text("You code with AI every day", "每天都用 AI 写代码"),
                bilingual_text(
                    "Prepay a fixed daily quota for 7 or 30 days.",
                    "每天固定额度，预付 7 天或 30 天。",
                ),
                guide_stat(Market::Share, &guide["share"]),
            ),
            (
                "/client-market/",
                "",
                bilingual_text(
                    "Already subscribed and want a dedicated machine",
                    "已有订阅，想要一台固定的机器",
                ),
                bilingual_text(
                    "Put your own subscription on it for exclusive use.",
                    "把自己的订阅放上去独占使用。",
                ),
                guide_stat(Market::Client, &guide["client"]),
            ),
        ] {
            let page = &PAGES[path];
            out.push_str(&format!(
                r#"<a href="{path}{query}"><span>{usage}</span><span>{description}</span><span class="preview-stat">{stat}</span><span>{}</span></a>"#,
                bilingual_text(&page.name, &page.zh_name)
            ));
        }
        out.push_str("</section>");
    }
    let Some((stats, usage)) = stats else {
        return out;
    };
    let active_shares = stats.active_shares;
    let active_clients = stats.active_clients;
    out.push_str("<p>");
    out.push_str(&bilingual_text(
        &format!("{active_clients} active clients and {active_shares} active shares now."),
        &format!("当前有 {active_clients} 个活跃 Client、{active_shares} 个活跃 Share。"),
    ));
    if let Some(usage) = usage {
        let tokens = compact_tokens(usage.total_tokens);
        out.push_str(&bilingual_text(
            &format!(" Usage in the last 24 hours: {tokens} tokens."),
            &format!("最近 24 小时用量：{tokens} Token。"),
        ));
        let models = usage
            .models
            .iter()
            .take(8)
            .map(|row| row.model.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if !models.is_empty() {
            out.push_str(&bilingual_text(
                &format!(" Models in use: {models}."),
                &format!("正在使用的模型：{models}。"),
            ));
        }
    }
    out.push_str("</p>");
    out
}

#[derive(Clone, Copy)]
enum Market {
    Token,
    Share,
    Client,
}

// Use only the public fields also shown on the cards. The preview, including
// its list markup, is replaced together when the interactive catalog mounts.
fn render_catalog(catalog: &Value, market: Market) -> String {
    let key = match market {
        Market::Token => "models",
        Market::Share | Market::Client => "listings",
    };
    let Some(listings) = catalog[key].as_array() else {
        return String::new();
    };
    let rows = &listings[..listings.len().min(50)];
    let mut body = match market {
        Market::Token => render_token_market_body(rows),
        Market::Share => render_share_market_body(catalog, rows),
        Market::Client => render_client_market_body(rows),
    };
    if !rows.is_empty() {
        let names: Vec<_> = rows
            .iter()
            .map(|row| {
                match market {
                    Market::Token => row["model"].as_str().unwrap_or("Model"),
                    Market::Share => row["shareName"].as_str().unwrap_or("Share"),
                    Market::Client => client_title(row),
                }
                .to_owned()
            })
            .collect();
        body.push_str(&item_list(&names));
    }
    body
}

/// Decode one embedded HTML document. Each static-export route ships its
/// own shell carrying that route's RSC flight payload — serving the wrong
/// one would make hydration re-fetch or misrender, so documents must start
/// from their own shell, never the root one.
fn shell_html(asset_path: &str) -> Option<String> {
    let asset = super::ui_assets::ui_asset(asset_path)?;
    if let Some(gzip) = asset.gzip.as_ref() {
        if let Ok(bytes) = gzip.identity_bytes(asset.stored) {
            return String::from_utf8(bytes.to_vec()).ok();
        }
    }
    String::from_utf8(asset.stored.to_vec()).ok()
}

fn shell_asset_path(route_path: &str) -> String {
    let trimmed = route_path.trim_matches('/');
    if trimmed.is_empty() {
        "index.html".to_string()
    } else {
        format!("{trimmed}/index.html")
    }
}

struct ShareLink {
    id: String,
    weekly: bool,
    group: bool,
    daily: i64,
}

impl ShareLink {
    fn parse(path: &str, query: Option<&str>) -> Option<Self> {
        if path != "/share-market/" {
            return None;
        }
        let params = url::form_urlencoded::parse(query?.as_bytes());
        let get = |name: &str| params.clone().find(|(key, _)| key == name).map(|(_, v)| v);
        let group = get("pool").is_some();
        let id = get(if group { "pool" } else { "offer" })?;
        if id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        let daily = get("dailyUsd").map_or(Some(30), |n| n.parse().ok())?;
        if !(5..=100_000).contains(&daily) || daily % 5 != 0 {
            return None;
        }
        Some(Self {
            id: id.into_owned(),
            weekly: !group && get("days").as_deref() == Some("7"),
            group,
            daily,
        })
    }

    async fn load(&self, state: &ServerState) -> Option<(String, String)> {
        let c = state.store.conn.lock().await;
        let now = chrono::Utc::now().timestamp_millis();
        let catalog = if self.group {
            share_daily::public_pools(&c, now)
        } else {
            share_daily::views::catalog(&c, None, self.daily, None, now)
        }
        .ok()?;
        self.metadata(&catalog, now)
    }

    fn metadata(&self, catalog: &Value, now: i64) -> Option<(String, String)> {
        let item = catalog["items"]
            .as_array()?
            .iter()
            .find(|row| row["id"] == self.id)?;
        let name = plan_name(item);
        let rate = item["rateMilli"].as_i64()?;
        let days = if self.weekly && item["allowSevenDays"] == true && item["whole"] != true {
            7
        } else {
            30
        };
        let price =
            |amount| money_minor_to_usd(share_daily::period_price_cents(amount, rate, days));
        // Never quote a price that the page would not let the reader pay.
        let blocked = !item["blockedReason"].is_null();
        let nearest = item["nearestDailyUsd"].as_i64();
        if blocked && nearest.is_none() {
            return Some((
                format!("{name} | TokenSwitch"),
                "Not on sale right now. See similar plans on the Share market.".to_owned(),
            ));
        }
        if item["whole"] == true {
            let total = price(item["totalDailyUsd"].as_i64()?);
            return Some((
                format!("{name}, whole Share | TokenSwitch"),
                format!("Rent the whole Share for 30 days: ${total}."),
            ));
        }
        let discount = if rate == 1000 {
            "List price".to_owned()
        } else {
            format!("{}% off", (1000 - rate) as f64 / 10.0)
        };
        let kind = if self.group { " group" } else { "" };
        let title = format!("{name}{kind}, {discount} | TokenSwitch");
        let mut daily = nearest.filter(|_| blocked).unwrap_or(self.daily);
        let mut status = String::new();
        if self.group {
            let reached = match item["status"].as_str()? {
                "open" => false,
                "reached" => true,
                _ => return None,
            };
            let deadline = item[if reached { "bindByMs" } else { "closesMs" }].as_i64()?;
            if deadline <= now {
                return None;
            }
            let end = chrono::DateTime::from_timestamp_millis(deadline)?;
            let by = end.format("%b %-d, %H:%M UTC");
            let left = item["availableDailyUsd"].as_i64()?;
            let min = item["minDailyUsd"].as_i64()?;
            // Match the card: the nearest portion that leaves a sellable remainder.
            daily = (min..=left)
                .step_by(5)
                .filter(|n| *n == left || left - n >= min)
                .min_by_key(|n| n.abs_diff(self.daily))
                .unwrap_or(min);
            status = if reached {
                format!(" Target met. ${left} a day left. Delivery due by {by}.")
            } else {
                let missing =
                    item["targetDailyUsd"].as_i64()? - (item["totalDailyUsd"].as_i64()? - left);
                format!(" Needs ${missing} a day more by {by}. Nothing is charged if it fails.")
            };
        }
        Some((
            title,
            format!("${daily} a day for {days} days: ${}.{status}", price(daily)),
        ))
    }
}

/// The name the shop card shows: `planName` in
/// `frontend/components/market/daily/model.ts`. A bare `plus` or `Pro 20x`
/// needs the product's name in front.
fn plan_name(item: &Value) -> String {
    if let Some(name) = custom_source_name(item, "Custom source") {
        return name;
    }
    let identity = &item["providerIdentity"];
    let provider = item["providerType"].as_str().unwrap_or("Share");
    let category = identity["category"].as_str().filter(|c| *c != "unknown");
    let display = identity["displayName"].as_str();
    let product = matches!(category, Some("anthropic" | "openai" | "xai" | "google"))
        .then(|| provider_family_name(category.unwrap_or_default()));
    let level = item["subscriptionLevel"].as_str().unwrap_or("").trim();
    if level.is_empty() {
        return category.and(display).unwrap_or(provider).to_owned();
    }
    if level.contains(|c: char| c.is_ascii_uppercase() || c == ' ') {
        return match product {
            Some(p) if !level.to_lowercase().contains(&p.to_lowercase()) => format!("{p} {level}"),
            _ => level.to_owned(),
        };
    }
    let words: Vec<String> = level
        .split(['_', '-'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        })
        .collect();
    if words.len() > 1 {
        return words.join(" ");
    }
    let family = product.as_deref().or(display).unwrap_or(provider);
    format!("{family} {}", words.concat())
}

/// What the seller typed never names a custom source.
fn custom_source_name(item: &Value, word: &str) -> Option<String> {
    (item["source"]["custom"] == true).then(|| match item["fixedModel"].as_str() {
        Some(model) => format!("{word} · {}", model_name(model)),
        None => word.to_owned(),
    })
}

/// `modelName` in `frontend/components/market/token/model-groups.ts`.
fn model_name(id: &str) -> String {
    let parts: Vec<_> = id.split('-').collect();
    let plain = |part: &&str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
    };
    let family = parts[0].to_ascii_lowercase();
    let gpt = family == "gpt"
        && parts
            .get(1)
            .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()));
    if parts.len() < 2
        || !parts.iter().all(plain)
        || !(gpt || matches!(family.as_str(), "claude" | "gemini"))
    {
        return id.to_owned();
    }
    let word = |part: &str| part[..1].to_ascii_uppercase() + &part[1..];
    if gpt {
        let mut words = vec![format!("GPT-{}", parts[1])];
        words.extend(parts[2..].iter().map(|part| word(part)));
        return words.join(" ");
    }
    // claude-opus-4-5-20251101: a short number pair is a version, a long one a date.
    let short = |part: &str| part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit());
    let mut words: Vec<String> = parts.iter().map(|part| word(part)).collect();
    if let Some(at) = (1..parts.len() - 1).find(|&i| short(parts[i]) && short(parts[i + 1])) {
        let minor = words.remove(at + 1);
        words[at] = format!("{}.{minor}", words[at]);
    }
    words.join(" ")
}

// Flight strings are JSON inside a JavaScript string. A leading dollar sign
// must be doubled or React interprets a price as a reference to another row.
fn flight_string(value: &str) -> String {
    let value = if value.starts_with('$') {
        format!("${value}")
    } else {
        value.to_owned()
    };
    let quoted = json!(json!(value).to_string()).to_string();
    escape_json_for_html(&quoted[1..quoted.len() - 1])
}

fn replace_share_metadata(shell: &mut String, title: &str, description: &str) {
    let page = &PAGES["/share-market/"];
    let Some(end) = shell.find("</head>") else {
        return;
    };
    let mut payload = shell.split_off(end);
    for (old, new) in [(&page.description, description), (&page.title, title)] {
        *shell = shell.replace(&escape_html(old), &escape_html(new));
        payload = payload.replace(&flight_string(old), &flight_string(new));
    }
    shell.push_str(&payload);
}

async fn home_stats(state: &ServerState) -> Option<HomeStats> {
    let stats = state.store.public_network_stats().await.ok()?;
    let usage = state.store.usage_global("24h").await.ok();
    Some((stats, usage))
}

async fn market_snapshot(state: &ServerState, path: &str) -> Option<String> {
    match path {
        "/token-market/" => {
            let axum::Json(catalog) =
                crate::token_market::control::models(axum::extract::State(state.clone()))
                    .await
                    .ok()?;
            Some(render_catalog(&catalog, Market::Token))
        }
        "/share-market/" => {
            {
                let c = state.store.conn.lock().await;
                let now = chrono::Utc::now().timestamp_millis();
                let catalog = share_daily::views::catalog(&c, None, 30, None, now).ok()?;
                if let Some(body) = render_daily_body(&catalog) {
                    return Some(body);
                }
            }
            let catalog = crate::share_market::public_catalog_value(state)
                .await
                .ok()?;
            if let Some(body) = available_seats(catalog) {
                return Some(body);
            }
            let token_open = crate::token_market::control::cached_catalog(state)
                .await
                .is_ok_and(|token| token["enabled"] == true && token["open"] == true);
            Some(empty_share_body(token_open))
        }
        "/client-market/" => {
            let catalog = crate::online_client_market::public_listings_value(state)
                .await
                .ok()?;
            Some(render_catalog(&catalog, Market::Client))
        }
        _ => None,
    }
}

async fn snapshot(
    state: &ServerState,
    doc: &DocumentRequest,
    robots: Option<&str>,
    head: &mut String,
    shell: &mut String,
) -> String {
    const BUDGET: Duration = Duration::from_millis(750);
    let path = doc.path.as_str();
    if robots.is_some() || path == "/login/" || doc.method != Method::GET {
        return String::new();
    }
    let mut preview = preview_intro(&PAGES[path]);
    if path == "/" {
        let (stats, guide) = tokio::join!(
            timeout(BUDGET, home_stats(state)),
            timeout(BUDGET, crate::market_guide::cached_guide(state)),
        );
        let guide = guide.ok();
        if let Some(guide) = &guide {
            head.push_str(&format!(
                "<script>window.__routerMarketGuide={}</script>",
                escape_json_for_html(&guide.to_string())
            ));
        }
        preview.push_str(&render_home_body(guide.as_ref(), stats.ok().flatten()));
    } else {
        let market = async {
            if let Some(link) = ShareLink::parse(path, doc.query.as_deref())
                && let Some((title, description)) = link.load(state).await
            {
                replace_share_metadata(shell, &title, &description);
            }
            market_snapshot(state, path).await
        };
        if let Ok(Some(body)) = timeout(BUDGET, market).await {
            preview.push_str(&body);
        }
    }
    preview
}

async fn seo_document_response(
    state: &ServerState,
    doc: &DocumentRequest,
    path: &str,
    robots: Option<&'static str>,
) -> Response {
    let Some(mut shell) = shell_html(&shell_asset_path(path)) else {
        return not_found_document_response(&doc.method);
    };
    let origin = canonical_origin(state, &doc.host);
    let mut head = head_injection(&origin, path, robots);
    if doc
        .host
        .parse::<axum::http::uri::Authority>()
        .is_ok_and(|host| super::is_router_ui_host(&host, &state.config.tunnel_domain))
    {
        // The answer of /v1/ui/context for this host, without the round trip.
        head.push_str(r#"<script>window.__routerUiContext={mode:"router"}</script>"#);
    }
    inject_early_catalog(
        &mut head,
        doc,
        is_apex_host(&state.config.tunnel_domain, &doc.host),
        robots,
    );
    let preview = snapshot(state, doc, robots, &mut head, &mut shell).await;
    let Some(html) = inject_shell(shell, &head, &preview) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut response = document_response(html, StatusCode::OK, &doc.method);
    if let Some(value) = robots {
        response
            .headers_mut()
            .insert("x-robots-tag", header::HeaderValue::from_static(value));
    }
    response
}

/// A document path that matches no static route: serve the shell so people
/// see the SPA not-found view, but answer 404 so crawlers drop the URL.
pub(super) fn not_found_document_response(method: &Method) -> Response {
    let shell = shell_html("_not-found/index.html")
        .or_else(|| shell_html("index.html"))
        .unwrap_or_else(|| "Not found".to_string());
    let html = if shell.contains(r#"<meta name="robots" content="noindex""#) {
        shell
    } else {
        shell.replacen(
            "</head>",
            r#"<meta name="robots" content="noindex"/></head>"#,
            1,
        )
    };
    let mut response = document_response(html, StatusCode::NOT_FOUND, method);
    response
        .headers_mut()
        .insert("x-robots-tag", header::HeaderValue::from_static("noindex"));
    response
}

pub(super) fn robots_txt(state: &ServerState, host: &str) -> Response {
    let origin = canonical_origin(state, host);
    let body = if is_apex_host(&state.config.tunnel_domain, host) {
        format!("User-agent: *\nAllow: /\n\nSitemap: {origin}/sitemap.xml\n")
    } else {
        // Share and tunnel subdomain hosts exist for API traffic and owner
        // convenience; nothing here should enter a search index.
        "User-agent: *\nDisallow: /\n".to_string()
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(Body::from(body))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub(super) fn sitemap_xml(state: &ServerState, host: &str) -> Response {
    if !is_apex_host(&state.config.tunnel_domain, host) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let origin = canonical_origin(state, host);
    let mut xml = String::with_capacity(1024);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    for page in PAGES.keys() {
        xml.push_str(&format!(
            "  <url><loc>{}</loc></url>\n",
            escape_html(&format!("{}{}", origin, page))
        ));
    }
    xml.push_str("</urlset>\n");
    Response::builder()
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(Body::from(xml))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_classification() {
        assert_eq!(classify_route("/"), Some(RouteClass::Public));
        assert_eq!(classify_route("/share-market/"), Some(RouteClass::Public));
        assert_eq!(classify_route("/settings/"), Some(RouteClass::Console));
        assert_eq!(
            classify_route("/account/wallet/"),
            Some(RouteClass::Console)
        );
        assert_eq!(classify_route("/about/"), None);
        assert_eq!(classify_route("/login/"), Some(RouteClass::Public));
        assert_eq!(classify_route("/no-such-page/"), None);
    }

    fn home_guide() -> Value {
        json!({
            "token": {"open": true, "models": 1, "lowestPpm": 750001,
                "trial": {"model": "a</script><b", "supplier": "example"}},
            "share": {"open": true, "offers": 1, "from30": 123456},
            "client": {"available": 2, "fromCents": 50, "approval": true},
            "families": [],
        })
    }

    #[test]
    fn home_cards_match_both_languages_and_precede_stats() {
        let stats = PublicNetworkStatsResponse {
            active_shares: 3,
            active_clients: 4,
        };
        let body = render_home_body(Some(&home_guide()), Some((stats, None)));
        let (cards, stats) = body.split_once("</section>").unwrap();
        assert!(stats.contains("4 active clients") && stats.contains("4 个活跃 Client"));
        assert_eq!(cards.matches("<a ").count(), 3);
        assert!(
            !cards.contains("trial") && !cards.contains("selling") && !cards.contains("免费试")
        );
        let mut rest = cards;
        for text in [
            bilingual_text("How do you want to use AI?", "你要怎么用？"),
            r#"<a href="/token-market/?use=calls">"#.into(),
            bilingual_text(
                "Occasional use, or calls from a program",
                "偶尔用，或给程序调用",
            ),
            bilingual_text(
                "Pay per use, only for what you use.",
                "按用量付费，用多少付多少。",
            ),
            bilingual_text(
                "up to 24.9999% off · 1 model available",
                "7.50001 折起 · 1 个模型可用",
            ),
            bilingual_text("Token Market", "Token 市场"),
            r#"<a href="/share-market/">"#.into(),
            bilingual_text("You code with AI every day", "每天都用 AI 写代码"),
            bilingual_text(
                "Prepay a fixed daily quota for 7 or 30 days.",
                "每天固定额度，预付 7 天或 30 天。",
            ),
            bilingual_text(
                "$30 a day, 30 days from $1,234.56 · 1 available",
                "每天 $30 额度，30 天 $1,234.56 起 · 1 个可买",
            ),
            bilingual_text("Share Market", "Share 市场"),
            r#"<a href="/client-market/">"#.into(),
            bilingual_text(
                "Already subscribed and want a dedicated machine",
                "已有订阅，想要一台固定的机器",
            ),
            bilingual_text(
                "Put your own subscription on it for exclusive use.",
                "把自己的订阅放上去独占使用。",
            ),
            bilingual_text(
                "from $0.50/month · 2 machines rentable · seller approval needed",
                "$0.50/月起 · 2 台可租 · 需卖家批准",
            ),
            bilingual_text("Client Market", "Client 市场"),
        ] {
            rest = rest
                .split_once(&text)
                .unwrap_or_else(|| panic!("missing {text}"))
                .1;
        }
    }

    #[test]
    fn home_cards_match_list_price_premium_and_free_rentals() {
        for (ppm, en, zh) in [
            (json!(null), "2 models available", "2 个模型可用"),
            (
                json!(1000000),
                "from List price · 2 models available",
                "原价起 · 2 个模型可用",
            ),
            (
                json!(1125000),
                "from 12.5% above list · 2 models available",
                "溢价 12.5%起 · 2 个模型可用",
            ),
        ] {
            let guide = json!({
                "token": {"open": true, "models": 2, "lowestPpm": ppm},
                "share": {"open": true, "offers": 4, "from30": 1500},
                "client": {"available": 1, "fromCents": 0, "approval": false},
            });
            let body = render_home_body(Some(&guide), None);
            assert!(body.contains(&bilingual_text(en, zh)));
            assert!(body.contains(&bilingual_text(
                "$30 a day, 30 days from $15.00 · 4 available",
                "每天 $30 额度，30 天 $15.00 起 · 4 个可买"
            )));
            assert!(body.contains(&bilingual_text(
                "Some are free · 1 machine rentable",
                "有免费的 · 1 台可租"
            )));
        }
    }

    #[test]
    fn home_distinguishes_empty_closed_and_failed_markets() {
        let mut guide = json!({
            "token": {"open": true, "models": 0},
            "share": {"open": true, "offers": 0},
            "client": {"available": 0},
        });
        let empty = bilingual_text("Out of stock; you can set an alert", "暂时没货，可设提醒");
        let blank = r#"<span class="preview-stat"></span>"#;
        let body = render_home_body(Some(&guide), None);
        assert_eq!(body.matches(&empty).count(), 3);
        for part in ["token", "share", "client"] {
            let mut partial = guide.clone();
            partial[part] = Value::Null;
            let body = render_home_body(Some(&partial), None);
            assert_eq!(body.matches("<a ").count(), 3);
            assert_eq!(body.matches(&empty).count(), 2);
            assert_eq!(body.matches(blank).count(), 1);
        }
        guide["token"]["open"] = json!(false);
        guide["share"]["open"] = json!(false);
        let body = render_home_body(Some(&guide), None);
        assert_eq!(body.matches("<a ").count(), 3);
        assert_eq!(body.matches(&empty).count(), 1);
        assert_eq!(body.matches(blank).count(), 2);

        let stats = PublicNetworkStatsResponse {
            active_clients: 0,
            active_shares: 0,
        };
        let body = render_home_body(None, Some((stats, None)));
        assert!(!body.contains("<section") && !body.contains("<a "));
        assert!(body.contains(&bilingual_text(
            "0 active clients and 0 active shares now.",
            "当前有 0 个活跃 Client、0 个活跃 Share。"
        )));
        assert!(render_home_body(None, None).is_empty());
    }

    async fn preview_document(state: &ServerState, host: &str, uri: &str) -> String {
        let req = Request::builder()
            .header(header::HOST, host)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let doc = DocumentRequest::from_request(&req);
        let apex = is_apex_host(&state.config.tunnel_domain, host);
        let robots = robots_meta_for(apex, RouteClass::Public, &doc.path, doc.query.as_deref());
        let mut shell = format!("<head></head><body>{PREVIEW}</div></body>");
        let mut head = head_injection("https://router.test", &doc.path, robots);
        let body = snapshot(state, &doc, robots, &mut head, &mut shell).await;
        inject_shell(shell, &head, &body).unwrap()
    }

    #[tokio::test]
    async fn only_the_public_home_seeds_the_escaped_guide() {
        use crate::proxy::tests::{proxy_test_config, proxy_test_state};
        let dir = crate::test_support::TestDirectory::new().unwrap();
        let mut config = proxy_test_config("home-guide");
        config.database.path = dir.path().join("main.db");
        config.metrics.db_path = dir.path().join("metrics.db");
        let state = proxy_test_state(&config, Default::default());
        *state.store.market_guide.lock().await = Some((std::time::Instant::now(), home_guide()));
        let host = "router.test";
        let home = preview_document(&state, host, "/").await;
        let (_, script) = home.split_once("window.__routerMarketGuide=").unwrap();
        let (seed, _) = script.split_once("</script>").unwrap();
        assert!(!seed.contains('<'));
        assert_eq!(serde_json::from_str::<Value>(seed).unwrap(), home_guide());
        assert!(home.contains(r#"class="preview-guide""#));
        for (host, uri) in [("tenant.router.test", "/"), (host, "/?tab=mine")] {
            let html = preview_document(&state, host, uri).await;
            assert!(html.contains("noindex") && html.contains(&format!("{PREVIEW}</div>")));
            assert!(!html.contains("__routerMarketGuide") && !html.contains("preview-guide"));
        }
        for path in PAGES.keys().filter(|path| *path != "/") {
            let html = preview_document(&state, host, path).await;
            assert!(
                !html.contains("__routerMarketGuide") && !html.contains("preview-guide"),
                "{path}"
            );
        }

        tokio::time::pause();
        let _busy = state.store.market_guide.lock().await;
        let html = preview_document(&state, host, "/").await;
        assert!(!html.contains("__routerMarketGuide") && !html.contains("preview-guide"));
        assert!(html.contains("active clients") && html.contains("活跃 Client"));
    }

    #[test]
    fn only_the_plain_apex_home_gets_a_dashboard_preload() {
        let script = |method, host: &str, uri: &str| {
            let req = Request::builder()
                .method(method)
                .header(header::HOST, host)
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            let doc = DocumentRequest::from_request(&req);
            let apex = is_apex_host("router.test", &doc.host);
            let robots = robots_meta_for(apex, RouteClass::Public, &doc.path, doc.query.as_deref());
            let mut head = String::new();
            inject_early_catalog(&mut head, &doc, apex, robots);
            head
        };
        let home = script(Method::GET, "router.test", "/");
        assert_eq!(home.matches("\"/v1/dashboard\"").count(), 1);
        assert!(home.contains("window.__routerCatalogPreload"));
        assert!(home.contains("localStorage.getItem"));
        assert!(home.contains("completedAt"));
        assert!(home.contains("if(!auth)return;"));
        assert!(
            home.contains("if(!token&&(auth.accessToken||auth.refreshToken||auth.email))return;")
        );
        assert!(home.contains(r#"credentials:"omit""#));
        assert!(home.contains(r#"credentials:"same-origin""#));
        assert!(home.contains("Date.now()+10000") && home.contains(",10000)"));
        for uri in [
            "/?view=catalog",
            "/?utm_source=search",
            "/?clientRedirect=x",
            "/login/",
        ] {
            assert!(script(Method::GET, "router.test", uri).is_empty());
        }
        assert!(script(Method::GET, "share.router.test", "/").is_empty());
        assert!(script(Method::GET, "another.test", "/").is_empty());
        assert!(script(Method::HEAD, "router.test", "/").is_empty());
    }

    #[test]
    fn default_market_preloads_keep_their_endpoints_and_timeout() {
        for (path, view, endpoint) in [
            ("/share-market/", "view=catalog", "/v1/share-daily/catalog"),
            ("/token-market/", "view=catalog", "/v1/token-market/models"),
            (
                "/client-market/",
                "view=catalog",
                "/v1/client-market/online/listings?includeAvailableHours24=false",
            ),
            ("/vouchers/", "view=shop", "/v1/public/voucher-listings"),
        ] {
            assert_eq!(early_catalog_endpoint(path, None), Some(endpoint));
            assert_eq!(early_catalog_endpoint(path, Some(view)), Some(endpoint));
            assert_eq!(early_catalog_endpoint(path, Some("view=mine")), None);
            let script = early_catalog_script(endpoint);
            assert!(script.contains(endpoint) && script.contains("8000"));
            assert!(script.contains(r#"credentials:"same-origin""#));
            assert!(!script.contains(r#"credentials:"omit""#));
            assert!(!script.contains("/v1/dashboard"));
        }
    }

    #[test]
    fn activation_uses_the_private_client_document() {
        let path = "/client-activation/";
        let class = classify_route(path).expect("activation link must resolve");
        assert_eq!(class, RouteClass::Console);
        assert_eq!(robots_meta_for(true, class, path, None), Some("noindex"));
        assert_eq!(shell_asset_path(path), "client-activation/index.html");
        assert_eq!(classify_route("/client-activation/other/"), None);
        let path = "/client-login/";
        let class = classify_route(path).expect("Client login link must resolve");
        assert_eq!(class, RouteClass::Console);
        assert_eq!(robots_meta_for(true, class, path, None), Some("noindex"));
        assert_eq!(shell_asset_path(path), "client-login/index.html");
    }

    #[test]
    fn preview_and_route_head_are_independent_of_exported_title() {
        let shell = format!(
            "<html><head><title>Any title</title></head><body>{PREVIEW}</div></body></html>"
        );
        let head = head_injection("https://example.test", "/", None);
        let out = inject_shell(shell, &head, &preview_intro(&PAGES["/"])).unwrap();
        assert!(out.contains("<title>Any title</title>"));
        assert!(out.contains(r#"<link rel="canonical" href="https://example.test/"/>"#));
        assert!(out.contains("TokenSwitch Router") && out.contains("首页"));
        assert!(out.contains("卡密市场"));
        assert!(!out.contains("hidden"));
        for path in PAGES.keys() {
            assert!(out.contains(&format!(r#"href="{path}""#)));
        }
        assert!(inject_shell("unusable".into(), &head, "").is_none());
    }

    #[test]
    fn only_public_documents_advertise_their_content() {
        for path in PAGES.keys() {
            let class = classify_route(path).unwrap();
            assert_eq!(robots_meta_for(true, class, path, None), None);
            assert_eq!(
                robots_meta_for(false, class, path, None),
                Some("noindex, nofollow")
            );
            let head = head_injection("https://example.test", path, None);
            assert!(head.contains(if path == "/" {
                "WebSite"
            } else {
                "BreadcrumbList"
            }));
            assert!(!head.contains("noindex"));
        }
        for (path, query) in [
            ("/login/", "email=x"),
            ("/client-market/", "openLease=x"),
            ("/share-market/", "scope=mine"),
            ("/", "clientRedirect=x"),
            ("/", "tab=mine"),
            ("/token-market/", "view=catalog&view=%6Beys"),
            ("/share-market/", "subscriptionId=s"),
            ("/client-market/", "view=selling"),
            ("/vouchers/", "cardOrder=o"),
        ] {
            let robots = robots_meta_for(true, classify_route(path).unwrap(), path, Some(query));
            assert_eq!(robots, Some("noindex"));
            let head = head_injection("https://example.test", path, robots);
            assert!(!head.contains("application/ld+json"));
            assert!(!head.contains(query));
        }
        for query in [
            "",
            "provider=mp_1&view=catalog",
            "scope=all",
            "utm_source=search",
        ] {
            assert_eq!(
                robots_meta_for(true, RouteClass::Public, "/share-market/", Some(query)),
                None
            );
        }
    }

    fn share_document(path: &str, query: &str, item: &Value) -> String {
        let page = &PAGES["/share-market/"];
        let (t, d) = (&page.title, &page.description);
        let mut shell = format!(
            r#"<head><title>{t}</title><meta name="description" content="{d}"/>
            <meta property="og:title" content="{t}"/><meta property="og:description" content="{d}"/>
            <meta name="twitter:title" content="{t}"/><meta name="twitter:description" content="{d}"/></head>
            <body>{PREVIEW}</div><script>self.__next_f.push([1,"[\"{t}\",\"{d}\"]"])</script></body>"#
        );
        if let Some(link) = ShareLink::parse(path, Some(query))
            && let Some((title, description)) =
                link.metadata(&json!({"items":[item]}), 1_798_420_000_000)
        {
            replace_share_metadata(&mut shell, &title, &description);
        }
        inject_shell(
            shell,
            &head_injection("https://example.test", path, None),
            "",
        )
        .unwrap()
    }

    fn check_share_tags(html: &str, title: &str, description: &str) {
        let (head, payload) = html.split_once("</head>").unwrap();
        assert_eq!(head.matches("<title>").count(), 1);
        assert!(head.contains(&format!("<title>{}</title>", escape_html(title))));
        for (attr, text) in [
            (r#"name="description""#, description),
            (r#"property="og:title""#, title),
            (r#"property="og:description""#, description),
            (r#"name="twitter:title""#, title),
            (r#"name="twitter:description""#, description),
        ] {
            assert_eq!(head.matches(attr).count(), 1);
            assert!(head.contains(&format!(r#"{attr} content="{}""#, escape_html(text))));
        }
        assert!(head.contains(r#"rel="canonical" href="https://example.test/share-market/""#));
        assert!(!html.contains("private@example.test") && !html.contains("private-share"));
        let js = payload
            .split_once("[1,")
            .unwrap()
            .1
            .split_once("])</script>")
            .unwrap()
            .0;
        let row: String = serde_json::from_str(js).unwrap();
        let values: [String; 2] = serde_json::from_str(&row).unwrap();
        assert_eq!(values[0], title);
        assert_eq!(
            values[1],
            if description.starts_with('$') {
                format!("${description}")
            } else {
                description.to_owned()
            }
        );
    }

    #[test]
    fn public_group_tags_follow_target_and_expiry() {
        let path = "/share-market/";
        let query = "view=pools&pool=g";
        let mut group = json!({"id":"g","status":"open","subscriptionLevel":"SuperGrok","rateMilli":50,
            "totalDailyUsd":300,"minDailyUsd":30,"availableDailyUsd":270,"targetDailyUsd":90,
            "closesMs":1_798_428_000_000_i64,"bindByMs":1_798_514_400_000_i64,
            "sellerEmail":"private@example.test","shareName":"private-share"});
        let title = "SuperGrok group, 95% off | TokenSwitch";
        let original = share_document(path, query, &group);
        group["sellerProfile"] = json!({"id":"mp_a","displayName":"Maple","official":false});
        assert_eq!(share_document(path, query, &group), original);
        check_share_tags(
            &share_document(path, query, &group),
            title,
            "$30 a day for 30 days: $45.00. Needs $60 a day more by Dec 28, 03:20 UTC. Nothing is charged if it fails.",
        );
        group["status"] = json!("reached");
        group["availableDailyUsd"] = json!(210);
        check_share_tags(
            &share_document(path, query, &group),
            title,
            "$30 a day for 30 days: $45.00. Target met. $210 a day left. Delivery due by Dec 29, 03:20 UTC.",
        );
        let original = share_document(path, "", &group);
        assert_eq!(
            share_document(path, "view=pools&pool=missing", &group),
            original
        );
        group["bindByMs"] = json!(1);
        assert_eq!(share_document(path, query, &group), original);
        for status in ["failed", "bound"] {
            group["status"] = json!(status);
            assert_eq!(share_document(path, query, &group), original);
        }
    }

    #[test]
    fn public_offer_tags_escape_html_and_flight_and_leave_other_routes_alone() {
        let path = "/share-market/";
        let query = "offer=o&dailyUsd=60";
        let name = r#"Pro "20x" & '</title></script><script>bad"#;
        let mut item = json!({"id":"o","subscriptionLevel":name,"rateMilli":22,"whole":false,
            "email":"private@example.test","shareName":"private-share"});
        let html = share_document(path, query, &item);
        item["sellerProfile"] =
            json!({"id":"mp_a","displayName":"Maple","official":false,"rankPosition":1});
        assert_eq!(share_document(path, query, &item), html);
        check_share_tags(
            &html,
            &format!("{name}, 97.8% off | TokenSwitch"),
            "$60 a day for 30 days: $39.60.",
        );
        assert!(!html.contains("<script>bad"));
        assert!(html.contains("&quot;20x&quot; &amp; &#39;&lt;/title&gt;"));
        item["allowSevenDays"] = json!(true);
        check_share_tags(
            &share_document(path, "offer=o&dailyUsd=60&days=7", &item),
            &format!("{name}, 97.8% off | TokenSwitch"),
            "$60 a day for 7 days: $9.24.",
        );
        item["whole"] = json!(true);
        item["totalDailyUsd"] = json!(10);
        item["subscriptionLevel"] = json!("ChatGPT Pro 20x");
        check_share_tags(
            &share_document(path, "offer=o&dailyUsd=10&whole=1", &item),
            "ChatGPT Pro 20x, whole Share | TokenSwitch",
            "Rent the whole Share for 30 days: $6.60.",
        );
        let original = share_document(path, "", &item);
        for bad in ["offer=gone", "offer=../o", "offer=o&dailyUsd=30x"] {
            assert_eq!(share_document(path, bad, &item), original);
        }
        for other in ["/", "/client-market/", "/token-market/"] {
            assert_eq!(
                share_document(other, query, &item),
                share_document(other, "", &item)
            );
        }
    }

    #[test]
    fn linked_plans_are_named_as_on_the_shop_card() {
        for (level, category, name) in [
            (json!("Pro 20x"), "openai", "ChatGPT Pro 20x"),
            (json!("ChatGPT Pro 20x"), "openai", "ChatGPT Pro 20x"),
            (json!("plus"), "openai", "ChatGPT Plus"),
            (json!("claude_max_20x"), "anthropic", "Claude Max 20x"),
            (json!("SuperGrok Heavy"), "xai", "SuperGrok Heavy"),
            (json!("AI Ultra"), "google", "Gemini AI Ultra"),
            (json!("pro"), "custom", "Newbie Pro"),
            (json!(null), "custom", "Newbie"),
            (json!(" "), "unknown", "codex"),
        ] {
            let item = json!({"subscriptionLevel":level,"providerType":"codex",
                "providerIdentity":{"category":category,"displayName":"Newbie"}});
            assert_eq!(plan_name(&item), name);
        }
        assert_eq!(plan_name(&json!({})), "Share");
        let mut item = json!({"subscriptionLevel":null,"providerType":"codex","fixedModel":null,
            "providerIdentity":{"category":"custom","displayName":"Newbie"},"source":{"custom":true,"name":"Newbie"}});
        assert_eq!(plan_name(&item), "Custom source");
        for (model, name) in [
            ("gpt-6.1-terra", "GPT-6.1 Terra"),
            ("claude-opus-4-5-20251101", "Claude Opus 4.5 20251101"),
            ("gemini-3.5-pro", "Gemini 3.5 Pro"),
            ("glm-5.3-flash", "glm-5.3-flash"),
            ("gpt", "gpt"),
        ] {
            item["fixedModel"] = json!(model);
            assert_eq!(plan_name(&item), format!("Custom source · {name}"));
        }
        item["rateMilli"] = json!(50);
        let body = render_daily_body(&json!({"dailyUsd":30,"items":[item]})).unwrap();
        assert!(body.contains("自定义来源 · gpt") && !body.contains("Newbie"));
    }

    #[test]
    fn offer_tags_never_quote_an_amount_that_cannot_be_bought() {
        let path = "/share-market/";
        let query = "offer=o&dailyUsd=60";
        let mut item = json!({"id":"o","subscriptionLevel":"ChatGPT Plus","rateMilli":50,
            "whole":false,"blockedReason":"not_enough","nearestDailyUsd":30});
        check_share_tags(
            &share_document(path, query, &item),
            "ChatGPT Plus, 95% off | TokenSwitch",
            "$30 a day for 30 days: $45.00.",
        );
        item["blockedReason"] = json!("sold_out");
        item["nearestDailyUsd"] = json!(null);
        for whole in [false, true] {
            item["whole"] = json!(whole);
            check_share_tags(
                &share_document(path, query, &item),
                "ChatGPT Plus | TokenSwitch",
                "Not on sale right now. See similar plans on the Share market.",
            );
        }
    }

    #[test]
    fn public_snapshots_escape_user_text_and_omit_identities() {
        let value = json!({"listings":[{"title":null,"label":"</script><script>alert(1)","cyclePriceMinor":1200,"sellerEmail":"private@example.test","hardware":{"cpu":2},"onlineRate24h":98.0}]});
        let out = render_catalog(&value, Market::Client);
        assert!(out.contains("US$12.00/month"));
        assert!(out.contains("2 CPU cores"));
        assert!(out.contains("98%"));
        assert!(!out.contains("private@example.test"));
        assert!(!out.contains("</script><script>"));
        assert!(out.contains("&lt;/script&gt;"));
        assert!(out.contains(r#"\u003c/script>"#));
    }

    #[test]
    fn share_snapshot_quotes_only_daily_offers_a_visitor_can_buy() {
        let item = json!({"providerIdentity":{"category":"openai"},"subscriptionLevel":"plus",
            "rateMilli":50,"blockedReason":null,"whole":false,"sellerEmail":"private@example.test"});
        let mut blocked = item.clone();
        blocked["blockedReason"] = json!("sold_out");
        blocked["subscriptionLevel"] = json!("Pro 20x");
        let out = render_daily_body(&json!({"dailyUsd":30,"items":[item, blocked]})).unwrap();
        let mut named = item.clone();
        named["sellerProfile"] = json!({"id":"mp_a","displayName":"Maple","official":false});
        assert_eq!(
            render_daily_body(&json!({"dailyUsd":30,"items":[named, blocked]})).unwrap(),
            out
        );
        assert!(out.contains("$30 a day, 30 days: $45.00") && out.contains("95% off"));
        assert!(out.contains("每天 $30，30 天 $45.00") && out.contains("0.5 折"));
        assert_eq!(out.matches("<article>").count(), 1);
        assert!(!out.contains("private") && !out.contains("20x"));
        let blocked =
            render_daily_body(&json!({"items":[{"rateMilli":50,"blockedReason":"remainder"}]}))
                .unwrap();
        assert!(blocked.contains("换个额度") && !blocked.contains("现在没有人出租"));
    }

    #[test]
    fn empty_share_snapshot_offers_alerts_and_only_links_an_open_token_market() {
        assert!(render_daily_body(&json!({"dailyUsd":30,"items":[]})).is_none());
        for listings in [
            json!([]),
            json!([{"seats":[{"publiclyAvailable":false,"status":"occupied"}]}]),
        ] {
            assert!(available_seats(json!({"trialHours":2,"listings":listings})).is_none());
        }
        for open in [false, true] {
            let body = empty_share_body(open);
            assert!(
                body.contains("现在没有人出租每日额度，可以设有货提醒")
                    && body.contains("stock alert")
            );
            assert!(!body.contains("座位") && !body.to_lowercase().contains("seat"));
            assert_eq!(body.contains(r#"href="/token-market/""#), open);
            assert_eq!(body.contains("按用量付费"), open);
            assert_eq!(body.contains("pay as you go"), open);
        }
    }

    #[test]
    fn legacy_share_snapshot_only_lists_publicly_available_seats() {
        let body = available_seats(json!({"trialHours":2,"listings":[
            {"shareName":"Full","seats":[{"publiclyAvailable":false}]},
            {"shareName":"Sunny","seats":[
                {"publiclyAvailable":false,"status":"reserved"},
                {"publiclyAvailable":true,"status":"available","cyclePriceMinor":1200}
            ]}
        ]}))
        .unwrap();
        assert!(body.contains("Sunny") && body.contains("12.00") && body.contains("付费座位"));
        assert!(body.contains(r#""numberOfItems":1"#));
        assert!(!body.contains("Full") && !body.contains("reserved"));
    }

    #[test]
    fn token_snapshot_uses_shop_names_and_omits_unknown_suppliers() {
        let body = render_token_market_body(&[
            json!({"supplier":"codex_oauth"}),
            json!({"supplier":"codex"}),
            json!({"supplier":"router_verified"}),
            json!({"supplier":"internal_id"}),
        ]);
        assert!(body.contains("OpenAI OAuth") && body.contains("OpenAI API Key"));
        assert!(body.contains("Custom source") && body.contains("自定义来源"));
        for id in ["codex", "router_verified", "internal_id"] {
            assert!(!body.contains(id));
        }
    }

    #[test]
    fn token_snapshot_only_uses_public_card_fields() {
        let row = json!({"model":"model</script>", "supplier":"test", "quote":"private-quote",
            "price":{"rates":{"standard/base":{}}},"coefficientPpm":125000,
            "requests":44,"successes":43});
        let value = json!({"models":vec![row; 51],"email":"private@example.test"});
        let out = render_catalog(&value, Market::Token);
        assert_eq!(out.matches("<article>").count(), 50);
        assert!(out.contains("model&lt;/script&gt;"));
        assert!(out.contains("87.5% off list price") && out.contains("官方价 1.25 折"));
        assert!(out.contains("43 of 44 requests succeeded"));
        assert!(out.contains(r#""numberOfItems":50"#));
        assert!(!out.contains("private"));
    }

    #[test]
    fn rsc_payloads_are_not_documents() {
        assert!(is_document_path("/"));
        assert!(is_document_path("/share-market/"));
        assert!(is_document_path("/share-market"));
        assert!(!is_document_path("/index.txt"));
        assert!(!is_document_path("/share-market/index.txt"));
        assert!(!is_document_path("/share-market/__next._tree.txt"));
        assert!(!is_document_path("/_next/static/chunks/a.js"));
    }

    #[test]
    fn escaping_blocks_markup() {
        assert_eq!(
            escape_html("<script>\"'&"),
            "&lt;script&gt;&quot;&#39;&amp;"
        );
    }

    #[test]
    fn price_lines() {
        let seat = json!({"pricingModel": "prepaid_calendar_month", "cyclePriceMinor": 1200, "currency": "USD", "billingInterval": "prepaid_calendar_month"});
        assert!(seat_price_line(&seat).contains("12.00"));
        let free = json!({"pricingModel": "free"});
        assert_eq!(seat_price_line(&free), "Free");
    }
}
