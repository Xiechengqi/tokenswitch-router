//! SEO serving layer for the statically exported UI shell.
//!
//! The console is a static export whose every document is the same loading
//! shell: correct for an authenticated app, invisible to crawlers. This
//! module rewrites document responses at serve time — never the bytes of
//! hashed static assets — so that:
//!
//! - public pages (`/`, `/share-market/`, `/client-market/`, `/vouchers/`,
//!   `/providers/`) carry unique titles, descriptions, canonical links,
//!   JSON-LD and a semantic HTML rendering of the live public catalog, the
//!   same facts the anonymous JSON APIs already publish;
//! - console documents carry `noindex` and a correct shell title;
//! - documents served on non-apex hosts (share subdomains) carry `noindex`;
//! - unknown document paths return a real 404 status while still serving
//!   the shell, so the SPA renders its own not-found view for people.
//!
//! Nothing here user-agent sniffs: every client receives the same bytes.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::ServerState;

/// One public, indexable page of the router UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PublicPage {
    Home,
    TokenMarket,
    ShareMarket,
    ClientMarket,
    Vouchers,
    Providers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteClass {
    Public(PublicPage),
    Console,
}

struct PageMeta {
    title: &'static str,
    description: &'static str,
    heading: &'static str,
}

fn public_page_meta(page: PublicPage) -> PageMeta {
    match page {
        PublicPage::Home => PageMeta {
            title: "TokenSwitch — the live network for sharing idle AI token capacity",
            description: "Live view of a TokenSwitch regional router: providers sharing idle Claude, Codex and Gemini subscription capacity, active clients, real-time usage and market activity.",
            heading: "The live TokenSwitch network",
        },
        PublicPage::TokenMarket => PageMeta {
            title: "Token Market | TokenSwitch",
            description: "Compare metered model prices, current supply and success rates on TokenSwitch.",
            heading: "Token Market",
        },
        PublicPage::ShareMarket => PageMeta {
            title: "Share Market — rent Claude, Codex and Gemini seats | TokenSwitch",
            description: "Browse seats on the TokenSwitch Share Market: rent verified Claude, Codex and Gemini subscription capacity by the month, with free trials, uptime history and metered quotas.",
            heading: "Share Market — find a seat",
        },
        PublicPage::ClientMarket => PageMeta {
            title: "Client Market — rent a dedicated TokenSwitch client | TokenSwitch",
            description: "Rent a whole verified TokenSwitch client by the month: dedicated Linux host, your own providers, shares and workspace, billed per healthy service hour.",
            heading: "Client Market — rent a dedicated client",
        },
        PublicPage::Vouchers => PageMeta {
            title: "Vouchers — TokenSwitch",
            description: "TokenSwitch voucher marketplace: buy and redeem balance vouchers and card keys for router platform credit.",
            heading: "Vouchers",
        },
        PublicPage::Providers => PageMeta {
            title: "Become a provider — earn from idle AI capacity | TokenSwitch",
            description: "Run tokenswitch-client on your Linux node, keep your API keys on your own machine, and earn when buyers use your Claude, Codex or Gemini capacity through the router.",
            heading: "Earn as a provider",
        },
    }
}

/// Map a request path to its route class. Only exact static-export routes
/// are valid; everything else is a real 404. Paths arrive trailing-slash
/// normalized by the caller.
fn classify_route(path: &str) -> Option<RouteClass> {
    let trimmed = path.trim_matches('/');
    let class = match trimmed {
        "" => RouteClass::Public(PublicPage::Home),
        "token-market" => RouteClass::Public(PublicPage::TokenMarket),
        "share-market" => RouteClass::Public(PublicPage::ShareMarket),
        "client-market" => RouteClass::Public(PublicPage::ClientMarket),
        "vouchers" => RouteClass::Public(PublicPage::Vouchers),
        "providers" => RouteClass::Public(PublicPage::Providers),
        "client-activation" | "client-login" | "clients" | "gateway" | "logs" | "markets"
        | "rentals" | "metrics" | "operations" | "settings" | "wallet-checkout" => {
            RouteClass::Console
        }
        rest if rest == "account" || rest.starts_with("account/") => RouteClass::Console,
        _ => return None,
    };
    Some(class)
}

/// The fixed shell strings the injection relies on. Both come from the
/// exported `index.html`; a build that changes them fails the unit tests.
const SHELL_TITLE: &str = "<title>TokenSwitch Router</title>";
const SHELL_DESCRIPTION: &str = "<meta name=\"description\" content=\"tokenswitch-router dashboard and administration console\"/>";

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

/// One normalized document request: how the route classifies and the
/// canonical path it belongs to.
pub(super) struct DocumentTarget {
    pub class: RouteClass,
    pub route_path: String,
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

/// Document-aware serving for GET/HEAD requests. Returns:
/// - `None` when the path is not document-like, so the caller falls through
///   to static assets and the tunnel proxy;
/// - a 301 to the canonical trailing-slash path for valid routes requested
///   in a non-canonical form;
/// - an injected document for valid routes;
/// - a real 404 (with the shell, for the SPA not-found view) otherwise.
pub(super) async fn serve_document(state: &ServerState, doc: DocumentRequest) -> Option<Response> {
    let path = doc.path.as_str();
    if !is_document_path(path) {
        return None;
    }
    let trimmed = path.trim_matches('/');
    let route_path = if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("/{trimmed}/")
    };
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
    let target = DocumentTarget { class, route_path };
    seo_document_response(state, &doc, &target)
        .await
        .or_else(|| Some(StatusCode::NOT_FOUND.into_response()))
}

/// `www.` requests duplicate the apex site; fold them into one canonical
/// host before any routing decision. Only the exact `www.<tunnel-domain>`
/// owner console host is affected — tenant and share subdomains pass through.
pub(super) fn host_redirect(state: &ServerState, req: &Request) -> Option<Response> {
    let apex = &state.config.tunnel_domain;
    if apex.is_empty() {
        return None;
    }
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string();
    let www = format!("www.{apex}");
    if !host.eq_ignore_ascii_case(&www) {
        return None;
    }
    let mut location = format!("https://{apex}{}", req.uri().path());
    if let Some(query) = req.uri().query() {
        location.push('?');
        location.push_str(query);
    }
    Some(axum::response::Redirect::permanent(&location).into_response())
}

fn canonical_origin(state: &ServerState, host: &str) -> String {
    let apex = state
        .config
        .tunnel_domain
        .trim_matches(|c| c == '/')
        .to_string();
    let host_only = host.split(':').next().unwrap_or_default();
    if host_only.eq_ignore_ascii_case(&apex) || apex.is_empty() {
        format!("https://{host_only}")
    } else {
        format!("https://{apex}")
    }
}

/// True when the UI document is served on the apex site itself. Documents on
/// share subdomains and tunnel hosts are operator conveniences and must not
/// enter the index.
fn is_apex_host(state: &ServerState, host: &str) -> bool {
    let apex = &state.config.tunnel_domain;
    if apex.is_empty() {
        return true;
    }
    let host_only = host.split(':').next().unwrap_or_default();
    host_only.eq_ignore_ascii_case(apex) || host_only.eq_ignore_ascii_case(&format!("www.{apex}"))
}

fn head_injection(
    meta_title: &str,
    description: &str,
    canonical: &str,
    robots: Option<&str>,
    json_ld: Option<&str>,
) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("<link rel=\"canonical\" href=\"");
    out.push_str(&escape_html(canonical));
    out.push_str("\"/>");
    out.push_str("<meta property=\"og:type\" content=\"website\"/>");
    out.push_str("<meta property=\"og:site_name\" content=\"TokenSwitch\"/>");
    out.push_str("<meta property=\"og:title\" content=\"");
    out.push_str(&escape_html(meta_title));
    out.push_str("\"/>");
    out.push_str("<meta property=\"og:description\" content=\"");
    out.push_str(&escape_html(description));
    out.push_str("\"/>");
    out.push_str("<meta property=\"og:url\" content=\"");
    out.push_str(&escape_html(canonical));
    out.push_str("\"/>");
    out.push_str("<meta name=\"twitter:card\" content=\"summary\"/>");
    if let Some(robots) = robots {
        out.push_str("<meta name=\"robots\" content=\"");
        out.push_str(robots);
        out.push_str("\"/>");
    }
    if let Some(json_ld) = json_ld {
        out.push_str("<script type=\"application/ld+json\">");
        out.push_str(&escape_json_for_html(json_ld));
        out.push_str("</script>");
    }
    out
}

/// Rewrite the exported shell for one document request. The shell's loading
/// view stays untouched, so people only ever see "Loading…" before the app
/// mounts. The semantic rendering goes in a `hidden` block appended to
/// `<body>`: crawlers that read raw HTML still get the text, it never paints,
/// and React 19 hydration skips unexpected direct children of `<body>`.
fn inject_shell(
    shell: &str,
    title: &str,
    description: &str,
    head_extra: &str,
    body_html: &str,
) -> Option<String> {
    let mut out = shell.to_string();
    if !out.contains(SHELL_TITLE) || !out.contains("</body>") {
        return None;
    }
    out = out.replacen(
        SHELL_TITLE,
        &format!("<title>{}</title>", escape_html(title)),
        1,
    );
    let description_tag = format!(
        "<meta name=\"description\" content=\"{}\"/>",
        escape_html(description)
    );
    if out.contains(SHELL_DESCRIPTION) {
        out = out.replacen(SHELL_DESCRIPTION, &description_tag, 1);
    } else {
        // A build that drops the placeholder description still gets one.
        out = out.replacen("</head>", &format!("{description_tag}</head>"), 1);
    }
    out = out.replacen("</head>", &format!("{head_extra}</head>"), 1);
    let body_end = out.rfind("</body>")?;
    out.insert_str(body_end, &format!("<div hidden>{body_html}</div>"));
    Some(out)
}

// ---------------------------------------------------------------------------
// Live public data, reused from the same assembly the JSON APIs serve.
// ---------------------------------------------------------------------------

use serde_json::{Value, json};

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

fn render_share_market_body(catalog: &Value, heading: &str) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str(&format!("<h1>{}</h1>", escape_html(heading)));
    out.push_str("<p>Seats listed by independent providers on this regional TokenSwitch router. ");
    out.push_str("Renting a seat gives you metered access to the provider's Claude, Codex or Gemini subscription capacity through the router; provider API keys never leave the provider's own node.</p>");
    let listings = catalog
        .get("listings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let trial_hours = catalog
        .get("trialHours")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if trial_hours > 0 {
        out.push_str(&format!(
            "<p>Paid seats include a {}-hour healthy-service free trial by default.</p>",
            trial_hours
        ));
    }
    if listings.is_empty() {
        out.push_str(
            "<p>No seats are listed right now — new capacity appears as providers come online.</p>",
        );
    }
    out.push_str("<ul>");
    for listing in &listings {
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
            facts.push(format!("Apps: {}", escape_html(&apps)));
        }
        if !provider.is_empty() {
            facts.push(format!("Provider type: {}", escape_html(provider)));
        }
        facts.push(if online {
            "Currently online".into()
        } else {
            "Currently offline".into()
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

fn render_client_market_body(catalog: &Value, heading: &str) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str(&format!("<h1>{}</h1>", escape_html(heading)));
    out.push_str("<p>Whole TokenSwitch clients rented by the month. A rented client is your dedicated Linux host: you sign in to an independent workspace, connect your own provider accounts and run your own shares. Billing follows healthy service time, metered hour by hour.</p>");
    let listings = catalog
        .get("listings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if listings.is_empty() {
        out.push_str("<p>No clients are listed for rent right now.</p>");
    }
    out.push_str("<ul>");
    for listing in &listings {
        let title = listing
            .get("publicTitle")
            .or_else(|| listing.get("title"))
            .or_else(|| listing.get("label"))
            .and_then(Value::as_str)
            .unwrap_or("TokenSwitch client");
        out.push_str("<li><article>");
        out.push_str(&format!("<h2>{}</h2>", escape_html(title)));
        let mut facts = Vec::new();
        for (key, label) in [
            ("region", "Region"),
            ("cpuCores", "CPU cores"),
            ("memoryMb", "Memory (MB)"),
            ("arch", "Architecture"),
        ] {
            if let Some(value) = listing.get(key) {
                let text = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !text.is_empty() && text != "null" {
                    facts.push(format!("{}: {}", label, escape_html(&text)));
                }
            }
        }
        if let Some(price) = listing
            .get("monthlyPriceMinor")
            .or_else(|| listing.get("rentPriceMinor"))
            .or_else(|| listing.get("priceMinor"))
            .and_then(Value::as_i64)
        {
            facts.push(format!("US${}/month", money_minor_to_usd(price)));
        }
        if let Some(uptime) = listing
            .get("uptime24h")
            .or_else(|| listing.get("onlineRatio24h"))
            .and_then(Value::as_f64)
        {
            facts.push(format!("24h uptime {:.0}%", uptime * 100.0));
        }
        if !facts.is_empty() {
            out.push_str(&format!("<p>{}</p>", facts.join(" · ")));
        }
        out.push_str("</article></li>");
    }
    out.push_str("</ul>");
    out.push_str("<p><a href=\"https://tokenswitch.org\">What is TokenSwitch?</a> · <a href=\"https://docs.tokenswitch.org\">Documentation</a></p>");
    out
}

fn render_home_body(stats: &Value, usage: Option<&Value>, heading: &str) -> String {
    let active_shares = stats
        .get("activeShares")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let active_clients = stats
        .get("activeClients")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut out = String::with_capacity(4096);
    out.push_str(&format!("<h1>{}</h1>", escape_html(heading)));
    out.push_str("<p>TokenSwitch is an open network for sharing idle AI token capacity. Providers run the free, open-source tokenswitch-client on their own Linux nodes; regional routers verify, route, meter and settle. Buyer traffic reaches providers through reverse SSH tunnels, and provider API keys never leave the provider's machine.</p>");
    out.push_str(&format!(
        "<p>This regional router currently shows <strong>{} active clients</strong> and <strong>{} active shares</strong>.",
        active_clients, active_shares
    ));
    if let Some(usage) = usage {
        if let Some(tokens) = usage.get("totalTokens").and_then(Value::as_u64) {
            out.push_str(&format!(
                " Metered usage over the last 24 hours: <strong>{} tokens</strong>.",
                compact_tokens(tokens)
            ));
        }
        let models = usage
            .get("models")
            .and_then(Value::as_array)
            .map(|m| {
                m.iter()
                    .filter_map(|row| row.get("model").and_then(Value::as_str))
                    .take(8)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !models.is_empty() {
            out.push_str(" Models in use: ");
            out.push_str(&escape_html(&models.join(", ")));
            out.push('.');
        }
    }
    out.push_str("</p>");
    out.push_str("<ul><li><a href=\"/share-market/\">Share Market — rent Claude, Codex and Gemini seats</a></li><li><a href=\"/client-market/\">Client Market — rent a dedicated client</a></li><li><a href=\"/vouchers/\">Vouchers</a></li><li><a href=\"/providers/\">Become a provider</a></li></ul>");
    out.push_str("<p><a href=\"https://tokenswitch.org\">What is TokenSwitch?</a> · <a href=\"https://docs.tokenswitch.org\">Documentation</a> · <a href=\"https://github.com/Xiechengqi/tokenswitch-router\">Source code</a></p>");
    out
}

fn render_static_body(heading: &str, paragraphs: &[&str]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str(&format!("<h1>{}</h1>", escape_html(heading)));
    for paragraph in paragraphs {
        out.push_str(&format!("<p>{}</p>", escape_html(paragraph)));
    }
    out.push_str("<ul><li><a href=\"/share-market/\">Share Market</a></li><li><a href=\"/client-market/\">Client Market</a></li><li><a href=\"/\">Network home</a></li></ul>");
    out.push_str("<p><a href=\"https://tokenswitch.org\">What is TokenSwitch?</a> · <a href=\"https://docs.tokenswitch.org\">Documentation</a></p>");
    out
}

fn organization_json_ld(origin: &str) -> String {
    json!({
        "@context": "https://schema.org",
        "@type": "Organization",
        "name": "TokenSwitch",
        "url": "https://tokenswitch.org/",
        "logo": format!("{}/router-logo.svg", origin),
    })
    .to_string()
}

fn website_json_ld(origin: &str) -> String {
    json!({
        "@context": "https://schema.org",
        "@type": "WebSite",
        "name": "TokenSwitch",
        "url": format!("{}/", origin),
    })
    .to_string()
}

fn item_list_json_ld(
    catalog: &Value,
    origin: &str,
    path: &str,
    item_name: impl Fn(&Value) -> String,
) -> String {
    let listings = catalog
        .get("listings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let items: Vec<Value> = listings
        .iter()
        .take(50)
        .enumerate()
        .map(|(index, listing)| {
            json!({
                "@type": "ListItem",
                "position": index + 1,
                "name": item_name(listing),
                "url": format!("{}{}", origin, path),
            })
        })
        .collect();
    json!({
        "@context": "https://schema.org",
        "@type": "ItemList",
        "numberOfItems": listings.len(),
        "itemListElement": items,
    })
    .to_string()
}

fn combined_json_ld(parts: &[String]) -> String {
    if parts.len() == 1 {
        return parts[0].clone();
    }
    let values: Vec<Value> = parts
        .iter()
        .filter_map(|part| serde_json::from_str(part).ok())
        .collect();
    json!({ "@context": "https://schema.org", "@graph": values }).to_string()
}

// ---------------------------------------------------------------------------
// Serving entry points.
// ---------------------------------------------------------------------------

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

fn robots_meta_for(apex: bool, class: RouteClass) -> Option<&'static str> {
    if !apex {
        return Some("noindex, nofollow");
    }
    match class {
        RouteClass::Console => Some("noindex"),
        RouteClass::Public(_) => None,
    }
}

async fn fetch_usage_value(state: &ServerState) -> Option<Value> {
    let data = state.store.usage_global("24h").await.ok()?;
    serde_json::to_value(data).ok()
}

/// Render the document for one valid route. Never `None` for a shell that
/// matches the expected markers — a mismatched build falls back to the
/// untouched shell rather than failing the request.
pub(super) async fn seo_document_response(
    state: &ServerState,
    doc: &DocumentRequest,
    target: &DocumentTarget,
) -> Option<Response> {
    let shell =
        shell_html(&shell_asset_path(&target.route_path)).or_else(|| shell_html("index.html"))?;
    let host = doc.host.clone();
    let apex = is_apex_host(state, &host);
    let origin = canonical_origin(state, &host);
    let canonical = format!("{}{}", origin, target.route_path);
    let robots = robots_meta_for(apex, target.class);

    let (title, description, body_html, json_ld) = match target.class {
        RouteClass::Public(page) => {
            let meta = public_page_meta(page);
            let (body, ld) = match page {
                PublicPage::Home => {
                    let stats = match state.store.public_network_stats().await {
                        Ok(stats) => serde_json::to_value(stats).unwrap_or_else(|_| json!({})),
                        Err(_) => json!({}),
                    };
                    let usage = fetch_usage_value(state).await;
                    let body = render_home_body(&stats, usage.as_ref(), meta.heading);
                    let ld = combined_json_ld(&[
                        organization_json_ld(&origin),
                        website_json_ld(&origin),
                    ]);
                    (body, Some(ld))
                }
                PublicPage::ShareMarket => {
                    let catalog = crate::share_market::public_catalog_value(state)
                        .await
                        .unwrap_or_else(|_| json!({"listings": []}));
                    let body = render_share_market_body(&catalog, meta.heading);
                    let ld = item_list_json_ld(&catalog, &origin, "/share-market/", |listing| {
                        listing
                            .get("shareName")
                            .and_then(Value::as_str)
                            .unwrap_or("Share")
                            .to_string()
                    });
                    let ld = combined_json_ld(&[organization_json_ld(&origin), ld]);
                    (body, Some(ld))
                }
                PublicPage::ClientMarket => {
                    let catalog = crate::online_client_market::public_listings_value(state)
                        .await
                        .unwrap_or_else(|_| json!({"listings": []}));
                    let body = render_client_market_body(&catalog, meta.heading);
                    let ld = item_list_json_ld(&catalog, &origin, "/client-market/", |listing| {
                        listing
                            .get("publicTitle")
                            .or_else(|| listing.get("title"))
                            .or_else(|| listing.get("label"))
                            .and_then(Value::as_str)
                            .unwrap_or("TokenSwitch client")
                            .to_string()
                    });
                    let ld = combined_json_ld(&[organization_json_ld(&origin), ld]);
                    (body, Some(ld))
                }
                PublicPage::TokenMarket => (
                    render_static_body(meta.heading,&["Browse model prices and pay per request. Independent sellers process requests on their devices."]),None),
                PublicPage::Vouchers => (
                    render_static_body(
                        meta.heading,
                        &[
                            "TokenSwitch vouchers are prepaid balance card keys: redeem one to top up your router platform balance, or transfer balance to another user by email.",
                            "The platform balance is a closed loop — it can be spent on market rentals, transferred by email or issued as vouchers; external withdrawal is not supported.",
                        ],
                    ),
                    None,
                ),
                PublicPage::Providers => (
                    render_static_body(
                        meta.heading,
                        &[
                            "Run the free, open-source tokenswitch-client on a Linux machine, connect your Claude, Codex or Gemini subscription, and list seats or the whole client on the markets.",
                            "Your API keys stay on your own node: routers forward buyer traffic through reverse SSH tunnels that your client dials. Only confirmed delivery becomes earnings, which settle into your platform balance after a seven-day hold.",
                        ],
                    ),
                    None,
                ),
            };
            (meta.title.to_string(), meta.description.to_string(), body, ld)
        }
        RouteClass::Console => (
            "TokenSwitch Router".to_string(),
            "TokenSwitch router console. Sign in to manage clients, shares, markets and your platform balance.".to_string(),
            "<h1>TokenSwitch Router</h1><p>Sign in to manage clients, shares, markets and your platform balance. This part of the console requires an account.</p>".to_string(),
            None,
        ),
    };

    let head_extra = head_injection(&title, &description, &canonical, robots, json_ld.as_deref());
    let html = inject_shell(&shell, &title, &description, &head_extra, &body_html).unwrap_or(shell);
    Some(document_response(html, StatusCode::OK, &doc.method))
}

/// A document path that matches no static route: serve the shell so people
/// see the SPA not-found view, but answer 404 so crawlers drop the URL.
pub(super) fn not_found_document_response(method: &Method) -> Response {
    let shell = shell_html("_not-found/index.html")
        .or_else(|| shell_html("index.html"))
        .unwrap_or_else(|| "Not found".to_string());
    let head_extra = "<meta name=\"robots\" content=\"noindex\"/>".to_string();
    let html = if shell.contains("</head>") {
        shell.replacen("</head>", &format!("{head_extra}</head>"), 1)
    } else {
        shell
    };
    document_response(html, StatusCode::NOT_FOUND, method)
}

pub(super) fn robots_txt(state: &ServerState, host: &str) -> Response {
    let apex = host.split(':').next().unwrap_or_default();
    let body = if is_apex_host(state, host) {
        format!("User-agent: *\nAllow: /\n\nSitemap: https://{apex}/sitemap.xml\n")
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
    let origin = canonical_origin(state, host);
    let pages = [
        "/",
        "/token-market/",
        "/share-market/",
        "/client-market/",
        "/vouchers/",
        "/providers/",
    ];
    let mut xml = String::with_capacity(1024);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    for page in pages {
        xml.push_str(&format!(
            "  <url><loc>{}</loc><changefreq>hourly</changefreq></url>\n",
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
        assert_eq!(
            classify_route("/"),
            Some(RouteClass::Public(PublicPage::Home))
        );
        assert_eq!(
            classify_route("/share-market/"),
            Some(RouteClass::Public(PublicPage::ShareMarket))
        );
        assert_eq!(classify_route("/settings/"), Some(RouteClass::Console));
        assert_eq!(
            classify_route("/account/wallet/"),
            Some(RouteClass::Console)
        );
        assert_eq!(classify_route("/about/"), None);
        assert_eq!(classify_route("/login/"), None);
        assert_eq!(classify_route("/no-such-page/"), None);
    }

    #[test]
    fn activation_uses_the_private_client_document() {
        let path = "/client-activation/";
        let class = classify_route(path).expect("activation link must resolve");
        assert_eq!(class, RouteClass::Console);
        assert_eq!(robots_meta_for(true, class), Some("noindex"));
        assert_eq!(shell_asset_path(path), "client-activation/index.html");
        assert_eq!(classify_route("/client-activation/other/"), None);
        let path = "/client-login/";
        let class = classify_route(path).expect("Client login link must resolve");
        assert_eq!(class, RouteClass::Console);
        assert_eq!(robots_meta_for(true, class), Some("noindex"));
        assert_eq!(shell_asset_path(path), "client-login/index.html");
    }

    #[test]
    fn injection_rewrites_shell() {
        let shell = format!(
            "<html><head>{}{}</head><body><main><div>loading</div></main></body></html>",
            SHELL_TITLE, SHELL_DESCRIPTION
        );
        let out = inject_shell(
            &shell,
            "Test title",
            "Test description",
            "<link rel=\"canonical\" href=\"https://x/\"/>",
            "<h1>Hello</h1>",
        )
        .expect("shell matches markers");
        assert!(out.contains("<title>Test title</title>"));
        assert!(out.contains("content=\"Test description\""));
        assert!(out.contains("<link rel=\"canonical\""));
        // The loading view stays as the only visible content.
        assert!(out.contains("<main><div>loading</div></main>"));
        assert!(out.contains("<div hidden><h1>Hello</h1></div></body>"));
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
