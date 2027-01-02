//! Bilingual wallet receipts and market notices. The template admits structured facts,
//! never seller descriptions, notes, raw gateway errors or payment secrets.
//! Hallmark · component: financial receipt · genre: modern-minimal
//! theme: existing sign-in branding · hierarchy: outcome / amount / facts / link
//! pre-emit critique: P5 H5 E4 S5 R5 V4
use super::{AppError, Connection, OptionalExtension, db_error, params};
use super::{Claimed, client, escape_html, market_copy, updates};
use serde_json::Value;
use serde_json::json;

pub(super) fn enrich_service_tx(conn: &Connection, item: &mut Claimed) -> Result<(), AppError> {
    // Only this lookup can supply a destination for a bare contract ID.
    let Some(p) = item.payload.as_object_mut() else {
        return Ok(());
    };
    p.remove("rentalKind");
    p.remove("rentalId");
    p.remove("serviceName");
    let Some(id) = p.get("contractId").and_then(Value::as_str) else {
        return Ok(());
    };
    let row = conn
        .query_row(
            &format!(
                "SELECT c.product_kind,c.product_ref,c.service_name FROM ({}) c
         WHERE c.id=?1 AND c.buyer_user_id=?2 AND c.product_kind IN ('share','client_host')",
                crate::market_service_disputes::services_sql()
            ),
            params![id, item.recipient_user_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(db_error("describe service notification"))?;
    if let Some((kind, reference, name)) = row {
        p.insert("rentalKind".into(), json!(kind));
        p.insert("rentalId".into(), json!(reference));
        if let Some(name) = name.as_deref().and_then(market_copy::display_name) {
            p.insert("serviceName".into(), json!(name));
        }
    }
    Ok(())
}

pub(super) fn field<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key)?.as_str().and_then(clean_text)
}

/// Keep IDs, addresses, enums and URL parameters ASCII-only.
pub(super) fn clean_text(raw: &str) -> Option<&str> {
    (!raw.is_empty() && raw.len() <= 320 && raw.is_ascii() && !raw.chars().any(char::is_control))
        .then_some(raw)
}
pub(super) fn minor(amount: i64, currency: &str) -> String {
    let n = i128::from(amount);
    let sign = if n < 0 { "-" } else { "" };
    let n = n.abs();
    format!("{sign}{currency} {}.{:02}", n / 100, n % 100)
}

pub(super) fn payment_total(p: &Value, default_currency: Option<&str>) -> Option<String> {
    let currency = field(p, "currency")
        .filter(|c| matches!(*c, "USD" | "CNY"))
        .or(default_currency)?;
    Some(minor(p["payMinor"].as_i64()?, currency))
}

pub(super) fn voucher_order_action(p: &Value) -> Option<&str> {
    let action = field(p, "action")?;
    if action == "delivered"
        && p["role"] == "buyer"
        && p["creditedMinor"].as_i64().is_some_and(|v| v > 0)
    {
        Some("deposited")
    } else {
        Some(action)
    }
}

/// Look up only the clauses for this recipient. A seller receives a payment
/// confirmation only when they delivered the vouchers themselves.
pub(super) fn voucher_order_copy(
    p: &Value,
    lang: &str,
) -> Option<(&'static str, &'static [Value])> {
    static COPY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../frontend/lib/voucher-order-notices.json"
        ))
        .expect("voucher order notices")
    });
    let action = voucher_order_action(p).unwrap_or_default();
    let mut role = field(p, "role");
    if action == "delivered" && role == Some("seller") {
        role = field(p, "deliveredBy");
    }
    let copy = &COPY[action];
    let (title, clauses) = copy[role.unwrap_or_default()][lang]
        .as_array()
        .or_else(|| copy["default"][lang].as_array())
        .and_then(|lines| lines.split_first())?;
    Some((title.as_str()?, clauses))
}

pub(super) fn picos_usd(raw: &str) -> Option<String> {
    let picos = raw.parse::<i128>().ok().filter(|n| *n >= 0)?;
    let cents = picos / 10_000_000_000;
    Some(format!("USD {}.{:02}", cents / 100, cents % 100))
}

pub(super) fn unit_amount(n: i128) -> String {
    let sign = if n < 0 { "-" } else { "" };
    let n = n.abs();
    let dollars = n / 8_640_000;
    let remainder = n % 8_640_000;
    let micros = remainder * 1_000_000 / 8_640_000;
    if dollars == 0 && remainder > 0 && micros == 0 {
        return format!("{sign}<USD 0.000001");
    }
    let fraction = format!("{micros:06}");
    let fraction = fraction.trim_end_matches('0');
    format!("{sign}USD {dollars}.{:0<2}", fraction)
}

pub(super) fn amount(payload: &Value) -> Option<String> {
    if let Some(n) = payload
        .get("amountUnits")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<i64>().ok())
    {
        return Some(unit_amount(i128::from(n)));
    }
    payload
        .get("amountMinor")
        .and_then(Value::as_i64)
        .map(|n| minor(n, "USD"))
}

fn review_receipt(item: &Claimed) -> bool {
    matches!(
        item.event_kind.as_str(),
        "topup_credited_received"
            | "topup_refunded"
            | "topup_duplicate_payment"
            | "topup_review_required"
            | "topup_payment_not_found"
    ) || (item.event_kind == "topup_closed_unpaid" && item.payload["channel"] == "perpay")
        || (item.event_kind == "topup_reversed" && item.payload["fromWalletMinor"].is_i64())
}

pub(super) fn account_share_url(p: &Value, dashboard: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(dashboard).ok()?;
    let id = field(&p["accounts"][0]["shares"][0], "id")?;
    url.set_path("/");
    url.set_query(Some("focusKind=share"));
    url.set_fragment(None);
    url.query_pairs_mut().append_pair("focusId", id);
    Some(url.into())
}

pub(super) fn destination(item: &Claimed, dashboard: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(dashboard).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    if item.event_kind == "email_check" {
        return None;
    }
    if item.event_kind == "chat_reply" {
        let installation = field(&item.payload, "installationId")
            .filter(|id| super::share_account::safe_id(id))?;
        url.set_path("/");
        url.query_pairs_mut().append_pair("chat", installation);
        return Some(url.into());
    }
    if super::share_access::is_notice(item) {
        url.domain()?;
        if matches!(
            item.event_kind.as_str(),
            "share_free_ended" | "share_free_listed"
        ) {
            url.set_path("/share-market/");
            if let [one] = item.payload["shares"].as_array()?.as_slice()
                && item.event_kind == "share_free_listed"
                && let Some(id) =
                    field(one, "offerId").filter(|id| super::share_access::safe_id(id))
            {
                url.query_pairs_mut().append_pair("offer", id);
            }
            return Some(url.into());
        }
        url.set_path("/");
        match item.payload["shares"].as_array()?.as_slice() {
            [] => return None,
            [one] if super::share_access::is_own(item) => {
                if let Some(id) = field(one, "id")
                    .filter(|id| super::share_access::safe_id(id) && !id.contains(' '))
                {
                    url.query_pairs_mut().append_pair("limits", id);
                } else {
                    url.set_query(Some("tab=mine"));
                }
            }
            [one] if item.event_kind != "share_access_ended" => {
                let id = field(one, "id").filter(|id| super::share_access::safe_id(id))?;
                url.query_pairs_mut()
                    .append_pair("focusKind", "share")
                    .append_pair("focusId", id);
            }
            _ => url.set_query(Some("tab=mine")),
        }
        return Some(url.into());
    }
    if item.event_kind == "client_console_down" {
        url.domain()?;
        url.set_path("/");
        match item.payload["clients"].as_array()?.as_slice() {
            [] => return None,
            [one] => {
                let id = field(one, "installationId")?;
                url.query_pairs_mut()
                    .append_pair("focusKind", "client")
                    .append_pair("focusId", id)
                    .append_pair("drawerKind", "client")
                    .append_pair("drawerId", id);
            }
            _ => url.set_query(Some("tab=mine&view=client")),
        }
        return Some(url.into());
    }
    if item.event_kind == "share_account_failed" {
        let subdomain = field(&item.payload, "clientSubdomain")
            .filter(|s| super::share_account::valid_subdomain(s));
        return crate::store::notification_client_url(dashboard, subdomain)
            .or_else(|| account_share_url(&item.payload, dashboard));
    }
    // Receipts open the order directly, including older snapshots.
    if review_receipt(item)
        || matches!(
            item.event_kind.as_str(),
            "topup_credited" | "topup_reversed"
        )
    {
        url.set_path("/wallet-checkout/");
        url.query_pairs_mut()
            .append_pair("topup", field(&item.payload, "orderId")?);
        return Some(url.to_string());
    }
    if item.event_kind == "contract_terminated" && item.payload["reason"] == "trial_completed" {
        url.set_path("/share-market/");
        return Some(url.into());
    }
    if matches!(
        item.event_kind.as_str(),
        "contract_suspended"
            | "contract_terminating_soon"
            | "contract_resumed"
            | "contract_terminated"
            | "dispute_resolved"
    ) && client::action(item).is_none()
    {
        match (
            field(&item.payload, "rentalKind"),
            field(&item.payload, "rentalId"),
        ) {
            (Some("share"), Some(id)) => {
                url.set_path("/share-market/");
                url.set_query(Some("scope=mine"));
                url.query_pairs_mut().append_pair("subscriptionId", id);
            }
            (Some("client_host"), Some(id)) => {
                url.set_path("/client-market/");
                url.set_query(Some("view=catalog&scope=mine"));
                url.query_pairs_mut()
                    .append_pair("recordId", &format!("lease:{id}"));
            }
            _ => url.set_path("/account/wallet/"),
        }
        return Some(url.into());
    }
    if item.event_kind == "wallet_low_runway"
        || (item.event_kind == "renewal_upcoming_shortfall" && client::action(item).is_none())
    {
        url.set_path("/account/wallet/");
        url.set_fragment(Some("wallet-actions"));
        return Some(url.into());
    }
    if item.event_kind == "market_maintenance" {
        let product = &item.payload["items"][0];
        let id = field(product, "id")?;
        match field(product, "kind")? {
            "lease" => {
                url.set_path("/client-market/");
                url.set_query(Some("view=catalog&scope=mine"));
                url.query_pairs_mut()
                    .append_pair("recordId", &format!("lease:{id}"));
            }
            "seat" => {
                url.set_path("/share-market/");
                url.set_query(Some("scope=mine"));
                url.query_pairs_mut().append_pair("subscriptionId", id);
            }
            _ => {
                url.set_path("/share-market/");
                url.set_query(Some("view=mine"));
                url.query_pairs_mut().append_pair("daily", id);
            }
        }
        return Some(url.to_string());
    }
    if item.event_kind == "usage_high" {
        if item.payload["tokenMarket"] == true {
            url.set_path("/token-market/");
            url.set_query(Some("view=selling"));
        } else {
            url.set_path("/share-market/");
            if item.payload["role"] == "buyer" {
                url.query_pairs_mut()
                    .append_pair("view", "mine")
                    .append_pair("daily", field(&item.payload, "subscriptionId")?)
                    .append_pair("adjust", "usage");
            } else {
                url.query_pairs_mut()
                    .append_pair("view", "selling")
                    .append_pair("focus", field(&item.payload, "shareId")?);
            }
        }
        return Some(url.to_string());
    }
    if item.event_kind == "login_password_changed" {
        url.set_path("/account/security/");
        return Some(url.to_string());
    }
    if item.event_kind == "login_new_device" {
        url.set_path("/account/security/");
        url.set_fragment(Some("devices"));
        return Some(url.to_string());
    }
    if item.event_kind == "secret_exposed" {
        if item.payload["tokenMarket"] == true {
            url.set_path("/token-market/");
            url.set_query(Some("view=keys"));
        } else {
            url.set_path("/account/security/");
            url.set_fragment(Some(if item.payload["shareKey"] == true {
                "api-token-title"
            } else {
                "secret-protection"
            }));
        }
        return Some(url.to_string());
    }
    if item.event_kind == "market_sold" && field(&item.payload, "market") == Some("client") {
        url.set_path("/client-market/");
        url.query_pairs_mut()
            .append_pair("view", "selling")
            .append_pair("focus", field(&item.payload, "installationId")?);
        return Some(url.to_string());
    }
    if matches!(
        item.event_kind.as_str(),
        "token_offer_changed" | "token_source_expiring"
    ) {
        url.set_path("/token-market/");
        url.set_query(Some("view=selling"));
        return Some(url.to_string());
    }
    if item.event_kind == "share_daily_ended" && item.payload["items"].is_array() {
        url.set_path("/share-market/");
        url.set_query(Some(if item.payload["role"] == "provider" {
            "view=selling"
        } else {
            "view=mine"
        }));
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("token_listing_")
        || item.payload["notificationObjectKind"] == "token_listing"
        || item.event_kind.starts_with("token_source_")
        || item.event_kind == "market_sold"
    {
        let share = if item.event_kind.starts_with("token_source_") {
            field(&item.payload, "shareId").or(field(&item.payload, "notificationObjectId"))?
        } else {
            field(&item.payload, "notificationObjectId")?
        };
        url.set_path("/token-market/");
        url.query_pairs_mut()
            .append_pair("view", "selling")
            .append_pair("share", share);
        return Some(url.to_string());
    }
    if item.event_kind == "client_lease_changed" && item.payload["role"] == "provider" {
        url.set_path("/client-market/");
        url.query_pairs_mut()
            .append_pair("view", "selling")
            .append_pair("focus", field(&item.payload, "listingId")?);
        return Some(url.to_string());
    }
    let rental = client::action(item).is_some()
        && (item.event_kind != "client_termination_settled" || item.payload["role"] == "buyer");
    if rental || item.event_kind == "client_ai_unreachable" {
        let record = if rental {
            format!("lease:{}", field(&item.payload, "leaseId")?)
        } else {
            field(&item.payload, "notificationObjectId")?.to_owned()
        };
        url.set_path("/client-market/");
        url.query_pairs_mut()
            .append_pair("view", "catalog")
            .append_pair("scope", "mine")
            .append_pair("recordId", &record);
        if matches!(
            item.event_kind.as_str(),
            "client_lease_exit_free" | "client_lease_changed"
        ) {
            url.query_pairs_mut().append_pair("leaseAction", "end");
        } else if item.payload["term"] != "idle"
            && matches!(
                item.event_kind.as_str(),
                "client_lease_expiring" | "client_price_increase"
            )
        {
            let renew = item.event_kind == "client_price_increase"
                || matches!(
                    field(&item.payload, "term"),
                    Some("monthly" | "trial" | "price")
                );
            url.query_pairs_mut()
                .append_pair("leaseAction", if renew { "renew" } else { "backup" });
        }
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("token_balance_") {
        url.set_path("/account/wallet/");
        if item.payload["tokenActions"] == false {
            return Some(url.into());
        }
        let available = field(&item.payload, "availableUnits")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let per_day = field(&item.payload, "perDayUnits")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let dollars = crate::token_market::spend::suggested_topup_dollars(available, per_day);
        url.query_pairs_mut()
            .append_pair("amount", &format!("{dollars}.00"))
            .append_pair("returnTo", "/token-market/?view=keys");
        return Some(url.to_string());
    }
    let price = item.event_kind.starts_with("token_price_");
    if price && item.payload.get("official").is_some() {
        url.set_path("/token-market/");
        return Some(url.to_string());
    }
    if price || item.event_kind.starts_with("token_key_limit_") {
        if let Some(sub) = field(&item.payload, "subscriptionId") {
            url.set_path("/share-market/");
            url.query_pairs_mut()
                .append_pair("view", "mine")
                .append_pair("daily", sub);
            if item.payload["tokenActions"] != false {
                url.query_pairs_mut().append_pair("adjust", "overflow");
            }
            return Some(url.to_string());
        }
        url.set_path("/token-market/");
        url.query_pairs_mut().append_pair("view", "keys");
        if item.payload["tokenActions"] != false
            && let Some(id) = field(&item.payload, "keyId")
        {
            url.query_pairs_mut().append_pair("edit", id);
            if price {
                url.query_pairs_mut().append_pair("focus", "price");
            }
        }
        return Some(url.to_string());
    }
    let seller_claim = matches!(
        item.event_kind.as_str(),
        "share_daily_claim" | "token_claim"
    ) && field(&item.payload, "role") == Some("provider");
    if seller_claim && item.payload["stage"] == "manual" {
        url.set_path("/account/provider-settings/");
        url.query_pairs_mut().append_pair("tab", "income");
        return Some(url.to_string());
    }
    if seller_claim
        && matches!(field(&item.payload, "stage"), Some("opened" | "reminder"))
        && let Some(id) = field(&item.payload, "claimId")
    {
        url.set_path(if item.event_kind == "token_claim" {
            "/token-market/"
        } else {
            "/share-market/"
        });
        url.query_pairs_mut()
            .append_pair("view", "selling")
            .append_pair("claim", id);
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("token_") {
        url.set_path("/token-market/");
        url.query_pairs_mut().append_pair(
            "view",
            if field(&item.payload, "role") == Some("provider") {
                "selling"
            } else {
                "usage"
            },
        );
        if let Some(id) = field(&item.payload, "orderId") {
            url.query_pairs_mut().append_pair("order", id);
        }
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("client_termination_")
        && let Some(id) = field(&item.payload, "terminationId")
    {
        url.set_path("/client-market/");
        url.query_pairs_mut().append_pair("terminationId", id);
        return Some(url.to_string());
    }
    // Old notifications without a case ID still open the appropriate role.
    if item.event_kind.starts_with("client_termination_") {
        let role = field(&item.payload, "role");
        if role == Some("handler") {
            url.set_path("/client-market/");
        } else if role == Some("provider") {
            url.set_path("/account/provider-settings/");
            url.query_pairs_mut()
                .append_pair("tab", "listings")
                .append_pair("market", "client");
        } else {
            url.set_path("/client-market/");
            url.query_pairs_mut()
                .append_pair("view", "catalog")
                .append_pair("scope", "mine");
        }
        if role != Some("handler")
            && let Some(id) = field(&item.payload, "installationId")
        {
            let key = if role == Some("provider") {
                "focus"
            } else {
                "recordId"
            };
            url.query_pairs_mut().append_pair(key, id);
        }
        return Some(url.to_string());
    }
    // Only use market paths on this dashboard. Older snapshots may lack a deep link.
    if item.event_kind == "market_alert_matched" || item.event_kind.starts_with("market_access_") {
        let p = &item.payload;
        let link = field(p, "link").filter(|link| {
            matches!(
                link.split(['?', '#']).next(),
                Some(
                    "/share-market/"
                        | "/client-market/"
                        | "/token-market/"
                        | "/vouchers/"
                        | "/account/provider-settings/"
                )
            )
        });
        let link = match link {
            Some(link) => link,
            None if item.event_kind == "market_alert_matched" => match field(p, "market")? {
                "share" => "/share-market/",
                "client" => "/client-market/",
                "token" => "/token-market/",
                "voucher" => "/vouchers/?view=shop",
                _ => return None,
            },
            None => match (field(p, "productKind")?, item.event_kind.as_str()) {
                ("client_host", "market_access_requested") => "/client-market/?view=selling",
                ("client_host", _) => "/client-market/",
                ("share", "market_access_requested") => "/account/provider-settings/?tab=access",
                ("share", _) => "/share-market/",
                _ => return None,
            },
        };
        return url.join(link).ok().map(Into::into);
    }
    if item.event_kind == "share_listing_expiring" {
        url.set_path("/share-market/");
        url.query_pairs_mut().append_pair("view", "selling");
        if let Some([one]) = item.payload["items"].as_array().map(Vec::as_slice)
            && one["listings"] == 1
            && let Some(id) = field(one, "shareId")
        {
            url.query_pairs_mut().append_pair("focus", id);
        }
        return Some(url.to_string());
    }
    // Daily quota: sellers land on their offers, buyers on the subscription itself.
    if item.event_kind.starts_with("share_daily_") {
        url.set_path("/share-market/");
        if item.event_kind == "share_daily_ended" && item.payload["trial"] == true {
            if let Some((offer, daily)) = updates::trial_offer(&item.payload) {
                url.query_pairs_mut()
                    .append_pair("offer", offer)
                    .append_pair("dailyUsd", &daily.to_string());
            }
        } else if field(&item.payload, "role") == Some("provider") {
            url.query_pairs_mut().append_pair("view", "selling");
            if let Some(share) = field(&item.payload, "shareId") {
                url.query_pairs_mut().append_pair("focus", share);
                if matches!(
                    item.event_kind.as_str(),
                    "share_daily_sold" | "share_daily_ended" | "share_daily_claim"
                ) && let Some(id) = field(&item.payload, "subscriptionId")
                {
                    url.query_pairs_mut().append_pair("buyer", id);
                }
            }
        } else {
            url.query_pairs_mut().append_pair("view", "mine");
            if let Some(id) = field(&item.payload, "subscriptionId") {
                url.query_pairs_mut().append_pair("daily", id);
            }
            if super::daily_action(item).is_some() {
                url.query_pairs_mut().append_pair("adjust", "fit");
            } else if item.event_kind == "share_daily_down"
                && item.payload["overflowLimitUsd"].is_number()
            {
                url.query_pairs_mut().append_pair("adjust", "overflow");
            } else if matches!(
                item.event_kind.as_str(),
                "share_daily_quota_low" | "share_daily_quota_used"
            ) && item.payload["canAdd"] == true
                && !item.payload["overflowLimitUsd"]
                    .as_i64()
                    .is_some_and(|n| n > 0)
            {
                url.query_pairs_mut().append_pair("adjust", "1");
            }
        }
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("share_pool_") {
        url.set_path("/share-market/");
        url.query_pairs_mut().append_pair("view", "pools");
        return Some(url.to_string());
    }
    if item.event_kind == "share_termination_updated" {
        url.set_path("/share-market/");
        url.query_pairs_mut()
            .append_pair("terminationId", field(&item.payload, "terminationId")?);
        return Some(url.to_string());
    }
    if super::share_access::is_rental_quota(item) {
        url.set_path("/share-market/");
        url.query_pairs_mut().append_pair("scope", "mine");
        if let Some(id) = field(&item.payload, "subscriptionId") {
            url.query_pairs_mut().append_pair("subscriptionId", id);
        }
        return Some(url.to_string());
    }
    // The voucher market has its own page; handlers review on the finance desk below.
    let handler = field(&item.payload, "role") == Some("handler");
    if !handler && item.event_kind.starts_with("voucher_") {
        url.set_path("/vouchers/");
        // Sellers work under "Selling"; buyers find their orders under the shop's "Mine".
        if item.event_kind == "voucher_seller_changed" {
            url.query_pairs_mut().append_pair("view", "selling");
        } else if item.event_kind == "voucher_card_redeemed" {
            url.query_pairs_mut().append_pair("view", "mine");
        } else if let Some(id) = field(&item.payload, "orderId") {
            let view = if field(&item.payload, "role") == Some("seller") {
                "selling"
            } else {
                "mine"
            };
            url.query_pairs_mut()
                .append_pair("view", view)
                .append_pair("order", id);
        }
        return Some(url.to_string());
    }
    if item.event_kind == "earnings_converted" {
        url.set_path("/account/wallet/");
        url.query_pairs_mut().append_pair("task", "sell");
        return Some(url.to_string());
    }
    if super::account_quota::is_notice(&item.event_kind) {
        let id = field(&item.payload["shares"][0], "id")
            .filter(|id| super::share_access::safe_id(id))?;
        url.set_path("/");
        url.query_pairs_mut()
            .append_pair("focusKind", "share")
            .append_pair("focusId", id);
        return Some(url.into());
    }
    let provider = matches!(
        item.event_kind.as_str(),
        "earnings_held" | "earnings_released" | "commission_policy_changed" | "seller_income_week"
    );
    url.set_path(if provider {
        "/account/provider-settings/"
    } else if handler {
        "/operations/"
    } else {
        "/account/wallet/"
    });
    if provider {
        url.query_pairs_mut().append_pair("tab", "income");
    }
    if handler {
        url.query_pairs_mut()
            .append_pair("section", "finance")
            .append_pair(
                "view",
                if item.event_kind == "voucher_order_updated" {
                    "vouchers"
                } else {
                    "cases"
                },
            );
    }
    if let Some(id) = field(&item.payload, "orderId") {
        let key = if item.event_kind == "voucher_order_updated" {
            "voucherOrder"
        } else {
            "topup"
        };
        url.query_pairs_mut().append_pair(key, id);
    }
    Some(url.to_string())
}

pub(super) fn chat_email(notice: market_copy::Notice) -> (String, String, String) {
    let footer = "聊天室是公开的，不要发密码、Key 或付款信息。 / This chat is public. Do not send passwords, keys or payment details.";
    let text = format!("TokenSwitch\n\n{}\n\n{footer}", notice.text(false));
    (
        format!("TokenSwitch: {}", notice.title),
        layout(&notice, footer),
        text,
    )
}

pub(super) fn render(item: &Claimed, dashboard: &str) -> (String, String, String) {
    if item.event_kind == "owner_alert" {
        return super::owner_alert::render(item, dashboard);
    }
    let notice = market_copy::outgoing(item, dashboard);
    if item.event_kind == "chat_reply" {
        return chat_email(notice);
    }
    let footer = match item.event_kind.as_str() {
        "login_password_changed" | "login_new_device" => {
            "不要把验证码或密码告诉任何人。 / Never share your sign-in codes or password."
        }
        _ => {
            "请登录 TokenSwitch 查看最新详情。请勿分享登录验证码或付款凭证。 / Sign in to TokenSwitch for the latest details. Never share sign-in codes or payment credentials."
        }
    };
    let text = format!("TokenSwitch\n\n{}\n\n{footer}", notice.text(false));
    (
        format!("TokenSwitch: {}", notice.title),
        layout(&notice, footer),
        text,
    )
}

fn layout(notice: &market_copy::Notice, footer: &str) -> String {
    let market_copy::Notice {
        title,
        intro,
        amount,
        rows,
        cta,
        url,
        extra,
    } = notice;
    let amount_html=amount.as_ref().map(|n|format!("<p style=\"margin:0 0 24px;font-size:32px;line-height:1.2;font-weight:700;font-variant-numeric:tabular-nums;color:#0f172a;overflow-wrap:anywhere\">{}</p>",escape_html(n))).unwrap_or_default();
    let facts=rows.iter().map(|(k,v)|format!("<tr><th align=\"left\" valign=\"top\" style=\"padding:8px 16px 8px 0;color:#475569;font-size:13px;font-weight:400\">{}</th><td align=\"right\" style=\"padding:8px 0;color:#0f172a;font-size:14px;overflow-wrap:anywhere;word-break:break-word\">{}</td></tr>",escape_html(k),escape_html(v))).collect::<String>();
    let link_html=url.as_ref().map(|url|format!("<a href=\"{}\" style=\"display:inline-block;margin-top:24px;padding:12px 20px;border-radius:8px;background:#2563eb;color:#ffffff;text-decoration:none;font-size:14px;font-weight:600;overflow-wrap:anywhere;max-width:100%;box-sizing:border-box\">{}</a>",escape_html(url),escape_html(cta))).unwrap_or_default();
    let extra_html = extra.as_ref().map(|(label,u)| format!("<a href=\"{}\" style=\"display:inline-block;margin:24px 8px 0;padding:11px 18px;border:1px solid #cbd5e1;border-radius:8px;color:#0f172a;font-weight:600;overflow-wrap:anywhere;max-width:calc(100% - 16px);box-sizing:border-box\">{}</a>", escape_html(u), escape_html(label))).unwrap_or_default();
    let body = format!(
        "{amount_html}<p style=\"margin:0 0 24px;color:#475569;font-size:15px;line-height:1.6;overflow-wrap:anywhere\">{}</p><table role=\"presentation\" width=\"100%\" cellspacing=\"0\" cellpadding=\"0\">{facts}</table>{link_html}{extra_html}",
        escape_html(intro).replace("\n\n", "<br><br>")
    );
    crate::store::render_email_layout_with_footer(title, intro, &body, footer)
}
