//! English transactional receipts and bilingual Share alerts. The template admits structured facts,
//! never seller descriptions, notes, raw gateway errors or payment secrets.
//! Hallmark · component: financial receipt · genre: modern-minimal
//! theme: existing sign-in branding · hierarchy: outcome / amount / facts / link
//! pre-emit critique: P5 H5 E4 S5 R5 V4
use super::{AppError, Connection, OptionalExtension, db_error, params};
use super::{Claimed, client, escape_html, kind, listing_copy};
use chrono::{DateTime, Utc};
use serde_json::Value;
use serde_json::json;

pub(super) fn enrich_service_tx(conn: &Connection, item: &mut Claimed) -> Result<(), AppError> {
    let Some(id) = item.payload.get("contractId").and_then(Value::as_str) else {
        return Ok(());
    };
    let row: Option<(String,String,Option<String>)>=conn.query_row(
        "SELECT c.product_kind,COALESCE(c.service_ref,c.product_ref),COALESCE(s.share_name,j.host_label,j.alias)
         FROM market_platform_contracts c
         LEFT JOIN share_market_subscriptions rental ON c.product_kind='share' AND rental.id=c.product_ref
         LEFT JOIN shares s ON s.share_id=rental.share_id
         LEFT JOIN online_client_leases j ON c.product_kind='client_host' AND j.id=c.product_ref
         WHERE c.id=?1 AND c.buyer_user_id=?2",params![id,item.recipient_user_id],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_error("describe service notification"))?;
    if let Some((kind, reference, name)) = row {
        let name = name
            .filter(|s| s.is_ascii() && !s.chars().any(char::is_control) && !s.trim().is_empty());
        item.payload["serviceName"] = json!(name.unwrap_or_else(|| {
            format!(
                "{} {}",
                if kind == "share" {
                    "Share"
                } else {
                    "Client hosting"
                },
                reference
                    .chars()
                    .filter(|c| c.is_ascii() && !c.is_control())
                    .take(100)
                    .collect::<String>()
            )
        }));
    }
    Ok(())
}

fn field<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str).filter(|s| {
        !s.is_empty() && s.len() <= 320 && s.is_ascii() && !s.chars().any(char::is_control)
    })
}

/// The `field` rule for one string already in hand: user-influenced data that
/// is not clean ASCII never reaches the email.
pub(super) fn clean_text(raw: &str) -> Option<&str> {
    (!raw.is_empty() && raw.len() <= 320 && raw.is_ascii() && !raw.chars().any(char::is_control))
        .then_some(raw)
}
fn minor(amount: i64, currency: &str) -> String {
    let n = i128::from(amount);
    let sign = if n < 0 { "-" } else { "" };
    let n = n.abs();
    format!("{sign}{currency} {}.{:02}", n / 100, n % 100)
}

fn payment_total(p: &Value, default_currency: Option<&str>) -> Option<String> {
    let currency = field(p, "currency")
        .filter(|c| matches!(*c, "USD" | "CNY"))
        .or(default_currency)?;
    Some(minor(p["payMinor"].as_i64()?, currency))
}

/// The bell shares these titles and clauses. Omit clauses whose facts were
/// not recorded on older orders, especially unconfirmed seller receipts.
pub(super) fn voucher_order_copy(p: &Value, lang: &str) -> (String, String) {
    static COPY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../frontend/lib/voucher-order-notices.json"
        ))
        .expect("voucher order notices")
    });
    let zh = lang == "zh";
    let action = field(p, "action").unwrap_or_default();
    let mut role = field(p, "role");
    if action == "delivered" && role == Some("seller") {
        role = field(p, "deliveredBy");
    }
    let copy = &COPY[action];
    let Some((title, clauses)) = copy[role.unwrap_or_default()][lang]
        .as_array()
        .or_else(|| copy["default"][lang].as_array())
        .and_then(|lines| lines.split_first())
    else {
        let generic = kind("voucher_order_updated").unwrap();
        return (
            (if zh {
                generic.subject_zh
            } else {
                generic.subject_en
            })
            .into(),
            String::new(),
        );
    };
    let cards = p["quantity"]
        .as_u64()
        .zip(p["faceMinor"].as_u64())
        .map(|(n, face)| {
            let dollars = face / 100;
            if zh {
                format!("{n} 张 ${dollars} 卡密")
            } else {
                let noun = if n == 1 { "voucher" } else { "vouchers" };
                format!("{n} x ${dollars} {noun}")
            }
        });
    let due = field(p, "dueAt")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|at| {
            at.with_timezone(&Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string()
        });
    let title = title
        .as_str()
        .unwrap()
        .replace("{dueAt}", due.as_deref().unwrap_or("到期时"));
    let facts = [
        ("{cards}", cards),
        ("{pay}", payment_total(p, None)),
        ("{dueAt}", due),
    ];
    let detail = clauses
        .iter()
        .filter_map(|clause| {
            let mut line = clause.as_str()?.to_owned();
            for (token, value) in &facts {
                if line.contains(token) {
                    line = line.replace(token, value.as_ref()?);
                }
            }
            Some(line)
        })
        .collect::<Vec<_>>()
        .join(if zh { "，" } else { ". " });
    (title, detail)
}

pub(super) fn picos_usd(raw: &str) -> Option<String> {
    let picos = raw.parse::<i128>().ok().filter(|n| *n >= 0)?;
    let cents = picos / 10_000_000_000;
    Some(format!("USD {}.{:02}", cents / 100, cents % 100))
}

pub(super) fn amount(payload: &Value) -> Option<String> {
    if let Some(n) = payload
        .get("amountUnits")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<i64>().ok())
    {
        let n = i128::from(n);
        let sign = if n < 0 { "-" } else { "" };
        let n = n.abs();
        let dollars = n / 8_640_000;
        let remainder = n % 8_640_000;
        let micros = remainder * 1_000_000 / 8_640_000;
        if dollars == 0 && remainder > 0 && micros == 0 {
            return Some(format!("{sign}<USD 0.000001"));
        }
        let fraction = format!("{micros:06}");
        let fraction = fraction.trim_end_matches('0');
        return Some(format!("{sign}USD {dollars}.{:0<2}", fraction));
    }
    payload
        .get("amountMinor")
        .and_then(Value::as_i64)
        .map(|n| minor(n, "USD"))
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
    if item.event_kind.starts_with("token_listing_")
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
    let rental = client::action(item).is_some();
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
        } else if item.event_kind == "client_lease_expiring" {
            let renew = matches!(field(&item.payload, "term"), Some("monthly" | "trial"));
            url.query_pairs_mut()
                .append_pair("leaseAction", if renew { "renew" } else { "backup" });
        }
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("token_balance_") {
        url.set_path("/account/wallet/");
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
    if price && let Some(sub) = field(&item.payload, "subscriptionId") {
        url.set_path("/share-market/");
        url.query_pairs_mut()
            .append_pair("view", "mine")
            .append_pair("daily", sub)
            .append_pair("adjust", "overflow");
        return Some(url.to_string());
    }
    if price || item.event_kind.starts_with("token_key_limit_") {
        url.set_path("/token-market/");
        url.query_pairs_mut().append_pair("view", "keys");
        if let Some(id) = field(&item.payload, "keyId") {
            url.query_pairs_mut().append_pair("edit", id);
            if price {
                url.query_pairs_mut().append_pair("focus", "price");
            }
        }
        return Some(url.to_string());
    }
    if matches!(
        item.event_kind.as_str(),
        "share_daily_claim" | "token_claim"
    ) && field(&item.payload, "role") == Some("provider")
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
    // Stock alerts carry the server-built deep link for their condition.
    if item.event_kind == "market_alert_matched"
        && let Some(link) = field(&item.payload, "link")
    {
        match link.split_once('?') {
            Some((path, query)) => {
                url.set_path(path);
                url.set_query(Some(query));
            }
            None => url.set_path(link),
        }
        return Some(url.to_string());
    }
    if item.event_kind.starts_with("market_access_")
        && let Some(link) = field(&item.payload, "link")
    {
        match link.split_once('?') {
            Some((path, query)) => {
                url.set_path(path);
                url.set_query(Some(query));
            }
            None => url.set_path(link),
        }
        return Some(url.to_string());
    }
    // Daily quota: sellers land on their offers, buyers on the subscription itself.
    if item.event_kind.starts_with("share_daily_") {
        url.set_path("/share-market/");
        if field(&item.payload, "role") == Some("provider") {
            url.query_pairs_mut().append_pair("view", "selling");
            if let Some(share) = field(&item.payload, "shareId") {
                url.query_pairs_mut().append_pair("focus", share);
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
            ) && !item.payload["overflowLimitUsd"]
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
    if item.event_kind.starts_with("share_quota_") {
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

pub(super) fn render(item: &Claimed, dashboard: &str) -> (String, String, String) {
    let p = &item.payload;
    let role = field(p, "role").unwrap_or("");
    let action = field(p, "action").unwrap_or("");
    let client_action = client::action(item);
    let refund = item.event_kind == "share_daily_refunded" && p["items"].is_array();
    let daily;
    let voucher;
    let (title, intro) = match item.event_kind.as_str() {
        _ if client_action.is_some() || refund || item.event_kind == "market_maintenance" => {
            daily = super::bilingual(item).unwrap_or_default();
            (daily.0.as_str(), daily.1.as_str())
        }
        "market_sold" | "seller_income_week" => {
            let copy = super::seller::copy(&item.event_kind, p, true);
            daily = (copy.title_en, copy.en);
            (daily.0.as_str(), daily.1.as_str())
        }
        "token_listing_stopped" | "token_listing_resumed" => (
            kind(&item.event_kind).unwrap().subject_en,
            listing_copy(p, "en"),
        ),
        "client_ai_unreachable" => (
            "Your rented Client cannot reach an AI service",
            "The service rejected two consecutive checks from this Client. Open Manage rental to see the latest results. These checks do not use your account.",
        ),
        "client_termination_claim" => (
            "Client termination compensation claim",
            if action == "responded" {
                "The Provider has formally responded. Any remaining contested compensation stays held for an Owner decision, unless the buyer voluntarily ends the claim. Chat messages alone do not decide the financial outcome."
            } else if role == "provider" {
                "The buyer has requested a compensation waiver. Respond by reducing or waiving compensation, or formally request an Owner decision before the response deadline. If you do not respond within 72 hours, the remaining compensation is automatically waived. Open the Client chat from the termination record to discuss the issue."
            } else {
                "Your compensation claim is open. Only the contested compensation is held; other unused rent returns after verified cleanup. If the Provider does not formally respond within 72 hours, the remaining compensation is waived. You may discuss the issue in the Client chat or voluntarily end your claim from the termination record."
            },
        ),
        "client_termination_settled" => (
            "Client rental termination settlement",
            if field(p, "reason") == Some("trial_completed") && role != "provider" {
                "Your trial-only Client rental ended with its trial. You were not charged, and the tenant workspace was removed."
            } else if field(p, "reason") == Some("provider_reclaim") && role != "provider" {
                "The seller reclaimed this Client. All unused rent was returned as platform credit, with no early-termination charge."
            } else if role == "provider" {
                "The Client rental has ended. Any termination compensation is separate from service income, carries no service commission and moves to your wallet automatically after its seven-day settlement window. Disputed amounts remain held for review."
            } else {
                "The Client rental has ended. The amount shown is the total unused rent returned as platform credit for this termination, not a new top-up or an external cash refund. Open the termination record to review the settlement."
            },
        ),
        "token_source_verified" => (
            "Custom source verified",
            "The custom source for your Share has been verified. It can now be listed for Token Market orders.",
        ),
        "token_source_declined" => (
            "Custom source review declined",
            "The custom source for your Share was not approved. Review the reason in your selling view, correct the source or the request, and ask again when allowed.",
        ),
        "token_balance_low" => (
            "Token Market balance is running low",
            "At your highest recent daily Token Market usage, your available balance may run out in less than one day. Top up to keep requests running.",
        ),
        "token_balance_out" => (
            "Token Market requests stopped",
            "Your available balance is below the minimum needed to start a Token Market request, so new requests are being refused. Top up and retry; your API key stays the same.",
        ),
        "token_key_limit_low" => (
            "API key limit is almost reached",
            "One of your Token Market API keys has used at least 80% of its spending limit. Raise the limit if you want uninterrupted access.",
        ),
        "token_key_limit_used" => (
            "API key limit reached",
            "One of your Token Market API keys cannot accept new requests because its spending limit has been reached. Raise the limit to continue immediately; keys with a reset period also resume when that period resets.",
        ),
        "topup_credited" => (
            "Top-up credited",
            "Your top-up has been credited to your platform wallet and is ready to use.",
        ),
        "topup_closed_unpaid" => (
            "Top-up closed",
            "This order closed without a confirmed payment. No credit was added to your wallet.",
        ),
        "topup_review_required" => (
            "Payment needs review",
            "Payment evidence for this order needs checking. Do not pay for this order again. Review the order or contact your Router administrator.",
        ),
        "topup_reversed" => (
            "Wallet credit adjusted",
            "An externally confirmed payment reversal was recorded. The corresponding wallet credit has been adjusted. This is not a platform cash-refund service.",
        ),
        "wallet_transfer_return_requested" => (
            "Transfer return requested",
            "A return of a previous transfer was requested. Review the original transfer before deciding. Only the original recipient can consent; administrators cannot force a debit.",
        ),
        "wallet_transfer_return_resolved" => {
            if p.get("approved").and_then(Value::as_bool) == Some(true) {
                (
                    "Transfer returned",
                    "The original recipient approved the full return. A separate compensating entry was recorded; the original transfer remains in history.",
                )
            } else {
                (
                    "Return request declined",
                    "The original recipient declined the return. No money moved; the original transfer remains in history.",
                )
            }
        }
        "wallet_passkey_registered" => (
            "Wallet Passkey registered",
            "A wallet Passkey was registered with a 24-hour cooling period. If this was not you, secure your account and contact your deployment administrator immediately.",
        ),
        "wallet_passkey_recovery" => (
            "Wallet security recovery",
            "The deployment administrator approved wallet recovery. Existing Passkeys and other sessions were revoked. If this was not you, contact your deployment administrator immediately.",
        ),
        "wallet_transfer_sent" => (
            "Transfer sent",
            "Your platform credit was transferred to the recipient below. This transfer cannot be undone.",
        ),
        "wallet_transfer_received" => (
            "Transfer received",
            "Platform credit was transferred to your wallet and is ready to use.",
        ),
        "wallet_transfer_pending" => (
            "Transfer scheduled",
            "This is your first transfer to the recipient below, so it credits after 24 hours. Until then you can withdraw it from your wallet page. If you did not send it, sign in with an email code, withdraw it and reset your password.",
        ),
        "wallet_transfer_cancelled" => (
            "Transfer withdrawn",
            "The scheduled transfer to the recipient below did not credit. The amount is back in your available balance.",
        ),
        "voucher_order_updated" => {
            voucher = voucher_order_copy(p, "en");
            (voucher.0.as_str(), voucher.1.as_str())
        }
        "voucher_card_redeemed" => (
            "Voucher redeemed by another account",
            "Another account redeemed one of your vouchers with its code, and its value went to that account's wallet. If you did not share this code, review who could see your exported codes.",
        ),
        "voucher_seller_changed" => {
            if p.get("suspended").and_then(Value::as_bool) == Some(false) {
                (
                    "Voucher selling restored",
                    "Your voucher selling access is restored. You can list vouchers again.",
                )
            } else {
                (
                    "Voucher selling suspended",
                    "An administrator suspended your voucher selling. Your listings are hidden and new listings are blocked. Open orders still need handling. Contact your Router administrator for details.",
                )
            }
        }
        "commission_policy_changed" => (
            "Provider service fee updated",
            "The rate below applies to new service periods from the effective time. Committed periods stay unchanged. Automatic income credit has no additional service fee.",
        ),
        "earnings_converted" => ("Earnings credited to wallet", super::EARNINGS_USAGE_EN),
        "earnings_held" => (
            "Provider earnings on hold",
            "Affected earnings are held while the related issue is reviewed. Review your income records for details.",
        ),
        "token_restricted" => (
            "Token Market earnings on hold",
            "Open Token Market to review the current status.",
        ),
        "token_released" => (
            "Token Market earnings hold released",
            "Open Token Market to review the current status.",
        ),
        "token_dismissed" => (
            "Token Market claim dismissed",
            "Open Token Market to review the current status.",
        ),
        "token_refunded" => (
            "Token Market order refunded",
            "Open Token Market to review the current status.",
        ),
        "token_matured" => (
            "Token Market claim closed at payout without a ruling",
            "Open Token Market to review the current status.",
        ),
        "token_unlist_failed" => (
            "New orders stopped, authorization removal needs attention",
            "Open Token Market to review the current status.",
        ),
        "market_access_requested" => (
            "New market access request",
            if field(p, "productKind") == Some("client_host") {
                "A buyer asked to rent your Client. No payment has been taken; the buyer can pay only after you approve."
            } else {
                "A buyer asked for access to your Share. No payment has been taken; the buyer can pay only after you approve."
            },
        ),
        "market_access_approved" => (
            "Market access approved",
            if p.get("opened").and_then(Value::as_bool) == Some(true) {
                if field(p, "productKind") == Some("client_host") {
                    "The seller opened this Client to everyone. You can rent it now and pay up front."
                } else {
                    "The seller opened this Share to everyone. You can rent it now and pay up front."
                }
            } else if field(p, "productKind") == Some("client_host") {
                "The seller approved your request. You can now rent the Client and pay up front."
            } else {
                "The seller approved your request. You can now rent the Share and pay up front."
            },
        ),
        "market_access_rejected" => (
            "Market access rejected",
            if field(p, "productKind") == Some("client_host") {
                "The seller did not approve your request for this Client. You were not charged."
            } else {
                "The seller did not approve your request for this Share. You were not charged."
            },
        ),
        "market_alert_matched" if field(p, "market") == Some("voucher") => {
            voucher = super::voucher_alert_copy(p, "en");
            (voucher.0.as_str(), voucher.1.as_str())
        }
        "market_alert_matched" => (
            "Now available: what you were waiting for",
            "What you asked to be notified about is available now. Nothing is reserved for you: it is first come, first served. Follow the link below to buy it before it is gone.",
        ),
        "share_daily_started" => (
            "Daily quota is active",
            "Your daily quota is paid and active. Open the Share Market to see today's usage and the renewal date.",
        ),
        "share_daily_sold" => (
            "Daily quota sold",
            "A buyer paid for daily quota on your Share. Income is credited day by day, seven days after each day is settled.",
        ),
        "share_daily_failed" => (
            "Daily quota could not be activated",
            "Your access could not be set up, so the whole amount went back to your wallet. You can try again or choose another Share.",
        ),
        "token_claim"
        | "share_daily_claim"
        | "usage_high"
        | "secret_exposed"
        | "token_price_blocked"
        | "token_price_up"
        | "share_daily_changed"
        | "share_daily_listing_idle"
        | "share_daily_down"
        | "share_daily_back"
        | "share_daily_renewal"
        | "share_daily_renewal_short"
        | "share_daily_paused" => {
            daily = super::bilingual(item).unwrap();
            (daily.0.as_str(), daily.1.as_str())
        }
        "share_daily_ended" => (
            "Daily quota subscription ended",
            "The subscription ended. Days that were paid for but not delivered are refunded to the buyer's wallet.",
        ),
        "share_daily_declined" => (
            "Renewal decision changed by the seller",
            "The seller decided whether this subscription may continue after the current period. The current period is unaffected.",
        ),
        "share_daily_exit_available" if field(p, "reason") == Some("private_use") => (
            "You can leave this subscription with a refund",
            "The seller used the account you rented as a whole for themselves beyond what checking it needs. You may end the subscription now and get the remaining days back, or stay.",
        ),
        "share_daily_exit_available" if field(p, "reason") == Some("downgraded") => (
            "You can leave this subscription with a refund",
            "The account you rented as a whole now runs on a smaller plan. You may end the subscription now and get the remaining days back, or stay.",
        ),
        "share_daily_self_use" => (
            "Today's own use of a rented Share is nearly used up",
            "You may use up to $5 a day of a Share you rented out as a whole to check it. More than that is recorded as own use, and the buyer may then leave with a refund.",
        ),
        "share_daily_private_use" => (
            "Own use of a rented Share was recorded",
            "Your own use of a Share you rented out as a whole went beyond checking it. The buyer may leave with a refund, and buyers see the number of such days before they rent from you.",
        ),
        "share_daily_exit_available" => (
            "You can leave this subscription with a refund",
            "This Share was unavailable for a long time. You may end the subscription now and get the remaining days back.",
        ),
        "share_daily_refunded" => (
            "Unavailable daily quota refunded",
            "Quota you could not use because the Share was unavailable was refunded to your wallet.",
        ),
        "share_daily_quota_low" | "share_daily_quota_used"
            if p["overflowLimitUsd"].as_i64().is_some_and(|n| n > 0) =>
        {
            let copy = super::localized_copy(&item.event_kind, p).unwrap();
            daily = (copy.title_en, copy.en);
            (daily.0.as_str(), daily.1.as_str())
        }
        "share_daily_quota_low" => (
            "Daily quota is running low",
            "At least 80% of today's quota has been used. When it is gone, new requests are refused until the daily reset. You can add quota; after you confirm payment, the increase starts right away.",
        ),
        "share_daily_quota_used" => (
            "Daily quota is used up",
            "Today's quota is used up, so new requests are being refused until the daily reset. You can add quota; after you confirm payment, the increase starts right away. The Token Market is also available pay-as-you-go.",
        ),
        "share_pool_reached" => (
            "Group buying target met",
            "Enough buyers have joined. The seller now has 24 hours to bring the Share online; if that does not happen, all reserved money is released.",
        ),
        "share_pool_bound" => (
            "Your group buy is online",
            "The seller has brought the Share online. Your 30 days start at the next daily reset, and only then is the reserved money charged.",
        ),
        "share_pool_failed" => (
            "Group buy ended, money released",
            "This group buy did not go through. All money reserved for it is available again and nothing was charged.",
        ),
        "earnings_released" => (
            "Provider earnings hold released",
            "The related earnings hold was released. Eligible matured earnings are credited to your wallet automatically.",
        ),
        "wallet_low_runway" | "renewal_upcoming_shortfall" => (
            "Wallet funding needed",
            "Your available balance may not cover upcoming renewals or continued service. Review the current funding needs in your wallet.",
        ),
        "share_quota_low" => (
            "Share allowance running low",
            "Less than 20% of the current allowance is left on this Share rental. Open the rental to see the balance, the reset time and whether an extra pack is available.",
        ),
        "share_quota_exhausted" => (
            "Share allowance used up",
            "This Share rental has used its current allowance, so new requests are refused until it resets. Open the rental to see the reset time and whether an extra pack is available.",
        ),
        "contract_suspended" => (
            "Service paused",
            "A service was paused. Review the current status and funding requirements in your account.",
        ),
        "service_status_summary" => (
            "Service status summary",
            "Several service updates were combined to avoid repeated emails. The snapshot below is not a new charge. Sign in for the current status.",
        ),
        "contract_resumed" => (
            "Service resumed",
            "Your service is active again. Review your account for the latest service status.",
        ),
        "contract_terminating_soon" => (
            "Service ending soon",
            "A paused service is approaching termination. Review the service and resolve its funding requirements before the deadline.",
        ),
        "contract_terminated" if field(p, "reason") == Some("trial_completed") => (
            "Trial ended",
            "Your trial-only Share rental ended with its trial and the seat was released. Nothing was charged. You can rent it again from the Share Market.",
        ),
        "contract_terminated" => (
            "Service ended",
            "A service has ended. Review its final status and records in your account.",
        ),
        "dispute_resolved" => (
            "Service dispute resolved",
            "A decision was recorded for your service dispute. Review the decision and any platform-credit adjustment in your account.",
        ),
        // Read-only historical events never revive a retired cash-refund flow.
        "refund_status" => (
            "Historical wallet adjustment",
            "Review the historical adjustment in your wallet records. Platform cash refunds are not available.",
        ),
        _ => (
            "Wallet update",
            "Review the latest wallet activity after signing in.",
        ),
    };
    let plan = super::plan_advice(p, dashboard);
    let intro = match &plan {
        Some((zh, en, _)) => format!("{intro}\n\n{zh}\n\n{en}"),
        None => intro.to_owned(),
    };
    let mut rows: Vec<(&str, String)> = Vec::new();
    if item.event_kind.starts_with("token_listing_")
        && let Some(share) = field(p, "share").filter(|s| !s.contains('@'))
    {
        rows.push(("Share", share.into()));
    }
    if item.event_kind.starts_with("token_source_") {
        if let Some(share) = field(p, "share").filter(|s| !s.contains('@')) {
            rows.push(("Share", share.into()));
        }
        if item.event_kind == "token_source_declined"
            && let Some(reason) = field(p, "reason")
        {
            rows.push(("Reason", reason.into()));
        }
    }
    if item.event_kind == "client_ai_unreachable" {
        for (key, label) in [("clientLabel", "Client"), ("services", "Unavailable")] {
            if let Some(value) = field(p, key) {
                rows.push((label, value.into()));
            }
        }
    }
    if matches!(
        item.event_kind.as_str(),
        "share_daily_started" | "share_daily_sold"
    ) && let Some(days) = p["days"].as_i64()
    {
        rows.push(("Days paid", days.to_string()));
    }
    if (item.event_kind.starts_with("share_quota_")
        || matches!(
            item.event_kind.as_str(),
            "share_daily_quota_low" | "share_daily_quota_used"
        ))
        && let Some(share) = field(p, "share")
    {
        rows.push(("Share", share.into()));
    }
    if matches!(
        item.event_kind.as_str(),
        "share_daily_quota_low" | "share_daily_quota_used"
    ) {
        if let Some(daily) = p.get("dailyUsd").and_then(Value::as_i64) {
            rows.push(("Daily quota", format!("USD {daily}")));
        }
        if let Some(used) = field(p, "usedPicos").and_then(picos_usd) {
            rows.push(("Used today", used));
        }
        if let Some(ms) = p.get("resetsAtMs").and_then(Value::as_i64)
            && let Some(at) = DateTime::from_timestamp_millis(ms)
        {
            rows.push((
                if p["overflowLimitUsd"].as_i64().is_some_and(|n| n > 0) {
                    "Daily quota resets"
                } else {
                    "Requests resume"
                },
                at.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
            ));
        }
    }
    if item.event_kind.starts_with("token_key_limit_") {
        if let Some(label) = field(p, "label") {
            rows.push(("API key", label.into()));
        }
        for (key, label) in [("limitUnits", "Limit"), ("spentUnits", "Used")] {
            if let Some(value) = field(p, key).and_then(|raw| amount(&json!({"amountUnits":raw}))) {
                rows.push((label, value));
            }
        }
        if let Some(period) = field(p, "limitPeriod") {
            rows.push(("Limit period", period.into()));
        }
        if let Some(ms) = p.get("resetsAtMs").and_then(Value::as_i64)
            && let Some(at) = DateTime::from_timestamp_millis(ms)
        {
            rows.push((
                "Requests resume",
                at.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
            ));
        }
    }
    if item.event_kind.starts_with("token_balance_") {
        for (key, label) in [
            ("availableUnits", "Available balance"),
            ("perDayUnits", "Highest recent daily use"),
        ] {
            if let Some(value) = field(p, key).and_then(|raw| amount(&json!({"amountUnits":raw}))) {
                rows.push((label, value));
            }
        }
        if let Some(hours) = p.get("hoursLeft").and_then(Value::as_i64) {
            rows.push((
                "Estimated time left",
                if hours < 1 {
                    "Less than 1 hour".into()
                } else {
                    format!("About {hours} hours")
                },
            ));
        }
    }
    if let Some(name) = field(p, "serviceName") {
        rows.push(("Service name", name.chars().take(160).collect()));
    }
    if item.event_kind == "contract_suspended" {
        let reason = match field(p, "reason") {
            Some("insufficient_funds") => "Insufficient available wallet balance",
            Some("finance_hold") => "Service is on hold for financial review",
            _ => "Service is paused; check your account for details",
        };
        rows.push(("Reason", reason.into()));
    }
    for (key, label) in [
        ("suspensionStartedAt", "Pause started"),
        ("statusAsOf", "Status as of"),
    ] {
        if let Some(at) = field(p, key).and_then(|s| DateTime::parse_from_rfc3339(s).ok()) {
            rows.push((
                label,
                at.with_timezone(&Utc)
                    .format("%Y-%m-%d %H:%M:%S UTC")
                    .to_string(),
            ));
        }
    }
    if item.event_kind == "service_status_summary" {
        for (key, label) in [
            ("pausedCount", "Paused services"),
            ("activeCount", "Active services"),
        ] {
            if let Some(n) = p.get(key).and_then(Value::as_i64) {
                rows.push((label, n.to_string()));
            }
        }
    }
    if super::safety::is_service(super::delivery::purpose(item).unwrap_or("")) {
        rows.push(("Notification reference", item.id.clone()));
    }
    if let Some(n) = p.get("feeMinor").and_then(Value::as_i64) {
        rows.push(("Maintenance fee", minor(n, "USD")));
    }
    // A voucher order names its amount in the intro, unless its action is unknown.
    if (item.event_kind != "voucher_order_updated" || title == "Voucher order updated")
        && let Some(total) = payment_total(p, Some("USD"))
    {
        rows.push(("Payment total", total));
    }
    for (key, label) in [
        ("recipientEmail", "Recipient"),
        ("senderEmail", "Sender"),
        ("orderId", "Order"),
        ("transferId", "Transfer"),
        ("conversionId", "Reference"),
        ("contractId", "Service"),
    ] {
        if key == "senderEmail" && item.event_kind == "wallet_transfer_sent"
            || key == "recipientEmail" && item.event_kind == "wallet_transfer_received"
        {
            continue;
        }
        if let Some(value) = field(p, key) {
            rows.push((label, value.into()));
        }
    }
    if item.event_kind == "commission_policy_changed" {
        if let Some(bps) = p
            .get("rateBps")
            .and_then(Value::as_i64)
            .filter(|n| (0..=10000).contains(n))
        {
            rows.push(("Service fee", format!("{}.{:02}%", bps / 100, bps % 100)));
        }
        if let Some(time) = field(p, "effectiveAt") {
            if let Ok(at) = chrono::DateTime::parse_from_rfc3339(time) {
                rows.push((
                    "Effective",
                    at.with_timezone(&chrono::Utc)
                        .format("%Y-%m-%d %H:%M:%S UTC")
                        .to_string(),
                ));
            }
        }
    }
    if item.event_kind == "contract_terminating_soon" {
        if let Some(time) = field(p, "terminatesAt") {
            if let Ok(at) = chrono::DateTime::parse_from_rfc3339(time) {
                rows.push((
                    "Service deadline",
                    at.with_timezone(&chrono::Utc)
                        .format("%Y-%m-%d %H:%M:%S UTC")
                        .to_string(),
                ));
            }
        }
    }
    if let Some(count) = p
        .get("relatedCount")
        .and_then(Value::as_i64)
        .filter(|n| *n > 1)
    {
        rows.push(("Related services", count.to_string()));
    }
    if let Some(time) = field(p, "notificationTime") {
        if let Ok(at) = chrono::DateTime::parse_from_rfc3339(time) {
            rows.push((
                if super::safety::is_service(super::delivery::purpose(item).unwrap_or("")) {
                    "Event occurred"
                } else {
                    "Recorded"
                },
                at.with_timezone(&chrono::Utc)
                    .format("%Y-%m-%d %H:%M:%S UTC")
                    .to_string(),
            ));
        }
    }
    if client_action.is_none()
        && matches!(
            item.event_kind.as_str(),
            "client_termination_settled" | "client_termination_claim"
        )
    {
        if let Some(reference) = field(p, "clientReference") {
            rows.push(("Client", reference.into()));
        }
        if let Some(deadline) = field(p, "responseDeadline") {
            rows.push(("Provider response deadline (72 hours)", deadline.into()));
        }
        for (key, label) in [
            ("walletReturnUnits", "Total wallet return"),
            ("compensationUnits", "Total Provider compensation"),
        ] {
            if let Some(raw) = field(p, key)
                && let Some(value) = amount(&json!({"amountUnits":raw}))
            {
                rows.push((label, value));
            }
        }
    }
    if item.event_kind.starts_with("market_access_") {
        rows.push((
            "Market",
            if field(p, "productKind") == Some("client_host") {
                "Client".into()
            } else {
                "Share".into()
            },
        ));
        if item.event_kind == "market_access_requested" {
            if let Some(email) = field(p, "buyerEmail") {
                rows.push(("Buyer", email.into()));
            }
        } else if let Some(email) = field(p, "supplierEmail") {
            rows.push(("Seller", email.into()));
        }
        if let Some(price) = p.get("cyclePriceMinor").and_then(Value::as_i64) {
            rows.push(("Price per month", minor(price, "USD")));
        }
        if item.event_kind == "market_access_rejected"
            && let Some(reason) = field(p, "reason")
        {
            rows.push(("Reason", reason.into()));
        }
    }
    if item.event_kind == "market_alert_matched" {
        let criteria = &p["criteria"];
        // Criteria text is user-influenced data: like `field`, anything
        // non-ASCII or control-tainted is dropped so the email stays ASCII.
        let what = match field(p, "market") {
            Some("token") => match criteria["model"].as_str().and_then(clean_text) {
                Some(model) if model.len() <= 120 => format!("Model {model}"),
                _ => "Any model in the Token Market".to_owned(),
            },
            Some("share") => {
                let provider = criteria["provider"]
                    .as_str()
                    .and_then(clean_text)
                    .unwrap_or("");
                let base = if criteria["whole"].as_bool() == Some(true) {
                    "A whole Share".to_owned()
                } else {
                    format!(
                        "${} a day of Share quota",
                        criteria["dailyUsd"].as_i64().unwrap_or(0)
                    )
                };
                if provider.is_empty() {
                    base
                } else {
                    format!(
                        "{base} from {}",
                        crate::market_alerts::provider_family_name(provider)
                    )
                }
            }
            Some("voucher") => match criteria["amountUsd"].as_i64() {
                Some(amount) => format!("Vouchers for ${amount} or more"),
                None => "Any voucher card".to_owned(),
            },
            Some("client") => match criteria["country"].as_str().and_then(clean_text) {
                Some(country) => format!("A Client in {country}"),
                None => match criteria["continent"].as_str() {
                    // The stored key is internal; the email reads in English.
                    Some(continent) => format!(
                        "A Client in {}",
                        match continent {
                            "asia" => "Asia",
                            "europe" => "Europe",
                            "north_america" => "North America",
                            "south_america" => "South America",
                            "oceania" => "Oceania",
                            "africa" => "Africa",
                            "other" => "other regions",
                            _ => "other regions",
                        }
                    ),
                    None => "A Client anywhere".to_owned(),
                },
            },
            _ => "The item you were waiting for".to_owned(),
        };
        rows.push(("You were waiting for", what));
        if let Some(price) = field(p, "lowestPrice") {
            // Clients bill per calendar month; daily quota is quoted for 30 days.
            let label = if field(p, "market") == Some("client") {
                "Lowest price per month"
            } else {
                "Lowest price (30 days)"
            };
            rows.push((label, price.to_owned()));
        }
        if p.get("needsApproval").and_then(Value::as_bool) == Some(true) {
            rows.push(("Access", "Seller approval is required first.".into()));
        }
        rows.push(("Reservation", "None. First come, first served.".into()));
    }
    let amount = if client_action.is_some() || refund {
        None
    } else {
        amount(p)
    };
    let amount_html=amount.as_ref().map(|n|format!("<p style=\"margin:0 0 24px;font-size:32px;line-height:1.2;font-weight:700;font-variant-numeric:tabular-nums;color:#0f172a;overflow-wrap:anywhere\">{}</p>",escape_html(n))).unwrap_or_default();
    let facts=rows.iter().map(|(k,v)|format!("<tr><th align=\"left\" valign=\"top\" style=\"padding:8px 16px 8px 0;color:#475569;font-size:13px;font-weight:400\">{}</th><td align=\"right\" style=\"padding:8px 0;color:#0f172a;font-size:14px;word-break:break-all\">{}</td></tr>",escape_html(k),escape_html(v))).collect::<String>();
    let url = destination(item, dashboard);
    let cta = if let Some(action) = client_action.or_else(|| super::daily_action(item)) {
        action
    } else if item.event_kind == "market_alert_matched" {
        "See what is available"
    } else if item.event_kind.starts_with("market_access_") {
        "View request"
    } else if item.event_kind == "market_sold"
        || item.event_kind.starts_with("token_listing_")
        || item.event_kind.starts_with("token_source_")
    {
        "View listings"
    } else if item.event_kind == "usage_high" {
        if p["role"] == "buyer" {
            "Compare usage"
        } else {
            "View listings"
        }
    } else if matches!(
        item.event_kind.as_str(),
        "token_claim" | "share_daily_claim"
    ) {
        "View claim"
    } else if item.event_kind == "secret_exposed" {
        "Review keys"
    } else if item.event_kind.starts_with("token_price_") {
        if p["subscriptionId"].is_string() {
            "Review pay-as-you-go"
        } else {
            "Review price cap"
        }
    } else if item.event_kind.starts_with("token_key_limit_") {
        "Review key"
    } else if item.event_kind.starts_with("token_balance_") {
        "Top up"
    } else if item.event_kind == "market_maintenance" && url.is_some() {
        "查看详情 / View details"
    } else if item.event_kind == "client_ai_unreachable" {
        "Manage rental"
    } else if item.event_kind.starts_with("share_quota_") {
        "View rental"
    } else if refund
        || matches!(
            item.event_kind.as_str(),
            "share_daily_down"
                | "share_daily_changed"
                | "share_daily_back"
                | "share_daily_renewal"
                | "share_daily_renewal_short"
                | "share_daily_paused"
        )
    {
        if role == "provider" {
            "查看挂售 / View listings"
        } else if p["items"].is_array() {
            "查看订阅 / View subscriptions"
        } else {
            "查看订阅 / View subscription"
        }
    } else if matches!(
        item.event_kind.as_str(),
        "share_daily_quota_low" | "share_daily_quota_used"
    ) {
        "Review quota"
    } else if item.event_kind.starts_with("client_termination_") {
        "View termination"
    } else if item.event_kind == "voucher_order_updated" {
        match (action, role) {
            ("paid" | "reminder", "seller") => "Check the payment",
            ("delivered", "buyer") => "Redeem now",
            _ => "View order",
        }
    } else if item.event_kind.starts_with("topup_") {
        "View top-up"
    } else if item.event_kind == "earnings_converted" {
        "How to sell your balance"
    } else if item.event_kind.starts_with("earnings_")
        || item.event_kind == "seller_income_week"
        || item.event_kind == "commission_policy_changed"
        || matches!(
            item.event_kind.as_str(),
            "client_termination_settled" | "client_termination_claim"
        ) && role == "provider"
    {
        "View provider income"
    } else {
        "View wallet"
    };
    let link_html=url.as_ref().map(|url|format!("<a href=\"{}\" style=\"display:inline-block;margin-top:24px;padding:12px 20px;border-radius:8px;background:#2563eb;color:#ffffff;text-decoration:none;font-size:14px;font-weight:600;white-space:nowrap\">{cta}</a>",escape_html(url))).unwrap_or_default();
    let extra = url.as_deref().and_then(|url| {
        if client_action.is_some() {
            return client::extra(item, url);
        }
        super::renewal::topup(item, url)
            .map(|u| ("去充值 / Top up", u))
            .or_else(|| {
                super::overflow_link(item, url).map(|u| ("Set up automatic pay-as-you-go", u))
            })
            .or_else(|| plan.map(|(_, _, link)| ("看这份包月 / View plan", link)))
    });
    let extra_html = extra.as_ref().map(|(label,u)| format!("<a href=\"{}\" style=\"display:inline-block;margin:24px 8px 0;padding:11px 18px;border:1px solid #cbd5e1;border-radius:8px;color:#0f172a;font-weight:600\">{label}</a>", escape_html(u))).unwrap_or_default();
    let body = format!(
        "{amount_html}<p style=\"margin:0 0 24px;color:#475569;font-size:15px;line-height:1.6;overflow-wrap:anywhere\">{}</p><table role=\"presentation\" width=\"100%\" cellspacing=\"0\" cellpadding=\"0\">{facts}</table>{link_html}{extra_html}",
        escape_html(&intro).replace("\n\n", "<br><br>")
    );
    let outgoing = item.event_kind == "wallet_transfer_sent";
    let footer = if outgoing {
        "If you did not authorize this transfer, secure your account and contact your Router administrator immediately."
    } else {
        "TokenSwitch account notification. Sign in to review the latest details. Never share your sign-in codes or payment credentials."
    };
    let html = crate::store::render_email_layout_with_footer(title, &intro, &body, footer);
    let facts = rows
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let text = format!(
        "TokenSwitch\n\n{title}\n\n{}\n\n{intro}\n\n{facts}\n\n{cta}: {}{}\n\n{footer}",
        amount.unwrap_or_default(),
        url.as_deref().unwrap_or("Sign in to your Router account"),
        extra
            .map(|(label, u)| format!("\n\n{label}\n{u}"))
            .unwrap_or_default()
    );
    (format!("TokenSwitch: {title}"), html, text)
}
