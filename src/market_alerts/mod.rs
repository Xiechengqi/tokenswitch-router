//! Stock alerts across the token, share, client and voucher markets.
//!
//! A buyer records one small condition at the exact place where the shop had
//! nothing for them. A scanner reuses the same catalog projections the pages
//! render, and only after two consecutive matching rounds — sixty seconds
//! apart — does it queue exactly one in-app and email notice. Nothing is
//! reserved, charged or queued for the buyer: the notice says first come,
//! first served. Sellers see demand as anonymous headcounts per condition.
use crate::{
    db::{Connection, OptionalExtension, Row, TransactionBehavior, params},
    error::AppError,
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) mod routes;
#[cfg(test)]
mod tests;
pub(crate) mod worker;

type Result<T> = std::result::Result<T, AppError>;

pub(crate) const LIMIT: i64 = 10;
pub(crate) const PERIOD_MS: i64 = 30 * 24 * 3_600_000;
pub(crate) const SCAN_BATCH: i64 = 200;

pub(crate) fn now() -> i64 {
    Utc::now().timestamp_millis()
}

pub(crate) fn time(ms: i64) -> Result<String> {
    DateTime::from_timestamp_millis(ms)
        .map(|at| at.to_rfc3339())
        .ok_or_else(|| AppError::Internal("invalid market alert timestamp".into()))
}

fn atomic<T>(c: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = f(&tx)?;
    tx.commit()?;
    Ok(value)
}

fn invalid(message: &str) -> AppError {
    AppError::Coded {
        status: StatusCode::BAD_REQUEST,
        code: "MARKET_ALERT_INVALID",
        message: message.into(),
        details: json!({}),
    }
}

fn id() -> String {
    format!("mal_{}", Uuid::new_v4().simple())
}

/// Rows of one query, read completely before the caller writes.
fn rows<T>(
    c: &Connection,
    sql: &str,
    args: impl crate::db::Params,
    map: impl FnMut(&Row<'_>) -> crate::db::Result<T>,
) -> Result<Vec<T>> {
    Ok(c.prepare(sql)?
        .query_map(args, map)?
        .collect::<crate::db::Result<Vec<_>>>()?)
}

/// One alert as the API and the scanner see it. `criteria` is already the
/// canonical form: meaningless differences never reach this struct.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Alert {
    pub id: String,
    pub user_id: String,
    pub market: String,
    pub criteria: Criteria,
    pub criteria_json: Value,
    pub criteria_key: String,
    pub status: String,
    pub matched_ms: Option<i64>,
    pub created_ms: i64,
    pub expires_ms: i64,
    pub notified_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Criteria {
    Token {
        model: Option<String>,
    },
    Share {
        whole: bool,
        daily_usd: Option<i64>,
        provider: Option<String>,
    },
    Client {
        continent: Option<String>,
        country: Option<String>,
    },
    Voucher {
        amount_usd: Option<i64>,
    },
}

const CONTINENTS: [&str; 7] = [
    "asia",
    "europe",
    "north_america",
    "south_america",
    "oceania",
    "africa",
    "other",
];

fn short_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// Validate one criteria object for its market and fold it into the canonical
/// form. What the canonical form drops never distinguishes two alerts: a
/// country already implies its continent.
pub(crate) fn validate(market: &str, input: &Value) -> Result<(Criteria, Value, String)> {
    let object = input
        .as_object()
        .ok_or_else(|| invalid("criteria must be a JSON object"))?;
    match market {
        "token" => {
            for key in object.keys() {
                if key != "model" {
                    return Err(invalid("token criteria only know \"model\""));
                }
            }
            let model = match object.get("model") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let model = value
                        .as_str()
                        .filter(|model| short_text(model, 200))
                        .ok_or_else(|| invalid("model must be a catalog model id"))?;
                    Some(model.to_owned())
                }
            };
            let canonical = match &model {
                Some(model) => json!({"model": model}),
                None => json!({}),
            };
            Ok((
                Criteria::Token { model },
                canonical.clone(),
                canonical.to_string(),
            ))
        }
        "share" => {
            for key in object.keys() {
                if !matches!(key.as_str(), "whole" | "dailyUsd" | "provider") {
                    return Err(invalid(
                        "share criteria only know \"whole\", \"dailyUsd\" and \"provider\"",
                    ));
                }
            }
            let whole = object
                .get("whole")
                .and_then(Value::as_bool)
                .ok_or_else(|| invalid("share criteria need \"whole\""))?;
            let daily = object.get("dailyUsd").and_then(Value::as_i64);
            if whole && object.contains_key("dailyUsd") {
                return Err(invalid("a whole Share has no dailyUsd"));
            }
            if !whole {
                let Some(daily) =
                    daily.filter(|daily| *daily >= 5 && *daily <= 100_000 && daily % 5 == 0)
                else {
                    return Err(invalid(
                        "dailyUsd must be a multiple of 5 between 5 and 100000",
                    ));
                };
                let provider = provider(object)?;
                let mut canonical = json!({"dailyUsd": daily, "whole": false});
                if let Some(provider) = &provider {
                    canonical["provider"] = json!(provider);
                }
                return Ok((
                    Criteria::Share {
                        whole,
                        daily_usd: Some(daily),
                        provider,
                    },
                    canonical.clone(),
                    canonical_key(&canonical),
                ));
            }
            let provider = provider(object)?;
            let mut canonical = json!({"whole": true});
            if let Some(provider) = &provider {
                canonical["provider"] = json!(provider);
            }
            Ok((
                Criteria::Share {
                    whole,
                    daily_usd: None,
                    provider,
                },
                canonical.clone(),
                canonical_key(&canonical),
            ))
        }
        "voucher" => {
            for key in object.keys() {
                if key != "amountUsd" {
                    return Err(invalid("voucher criteria only know \"amountUsd\""));
                }
            }
            let amount_usd = match object.get("amountUsd") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let amount = value
                        .as_i64()
                        .filter(|amount| (1..=1000).contains(amount))
                        .ok_or_else(|| {
                            invalid("amountUsd must be a whole dollar amount between 1 and 1000")
                        })?;
                    Some(amount)
                }
            };
            let canonical = match amount_usd {
                Some(amount) => json!({"amountUsd": amount}),
                None => json!({}),
            };
            Ok((
                Criteria::Voucher { amount_usd },
                canonical.clone(),
                canonical_key(&canonical),
            ))
        }
        "client" => {
            for key in object.keys() {
                if !matches!(key.as_str(), "continent" | "country") {
                    return Err(invalid(
                        "client criteria only know \"continent\" and \"country\"",
                    ));
                }
            }
            let country = match object.get("country") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let country = value
                        .as_str()
                        .map(str::trim)
                        .map(str::to_ascii_uppercase)
                        .filter(|country| {
                            country.len() == 2
                                && country.bytes().all(|byte| byte.is_ascii_uppercase())
                        })
                        .ok_or_else(|| invalid("country must be an ISO two-letter code"))?;
                    Some(country)
                }
            };
            let continent = match object.get("continent") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let continent = value
                        .as_str()
                        .filter(|continent| CONTINENTS.contains(continent))
                        .ok_or_else(|| invalid("unknown continent"))?;
                    Some(continent.to_owned())
                }
            };
            // A country already says where; keeping the continent too would
            // split one demand into two dedupe keys.
            let canonical = match &country {
                Some(country) => json!({"country": country}),
                None => match &continent {
                    Some(continent) => json!({"continent": continent}),
                    None => json!({}),
                },
            };
            Ok((
                Criteria::Client {
                    continent: continent.filter(|_| country.is_none()),
                    country,
                },
                canonical.clone(),
                canonical_key(&canonical),
            ))
        }
        _ => Err(invalid("unknown market")),
    }
}

/// The provider condition is the shop's family key, not a raw provider type:
/// one family can mix several provider types, and the shop groups by family.
fn provider(object: &serde_json::Map<String, Value>) -> Result<Option<String>> {
    match object.get("provider") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .filter(|provider| short_text(provider, 64))
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| invalid("provider must be a provider family key")),
    }
}

/// Display names for the known provider families, mirroring `PRODUCT` in
/// `frontend/components/market/daily/model.ts`; anything else shows its key.
pub(crate) fn provider_family_name(key: &str) -> String {
    match key {
        "anthropic" => "Claude".into(),
        "openai" => "ChatGPT".into(),
        "xai" => "Grok".into(),
        "google" => "Gemini".into(),
        other => other.to_owned(),
    }
}

/// Keys in one fixed order, so byte equality is criteria equality regardless
/// of how serde_json happens to order its maps.
fn canonical_key(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                out.push('{');
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for (at, key) in keys.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String((*key).clone()).to_string());
                    out.push(':');
                    write(&map[*key], out);
                }
                out.push('}');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

fn parse_criteria(market: &str, canonical: &Value) -> Criteria {
    validate(market, canonical)
        .map(|(criteria, _, _)| criteria)
        .unwrap_or_else(|_| match market {
            "share" => Criteria::Share {
                whole: false,
                daily_usd: None,
                provider: None,
            },
            "client" => Criteria::Client {
                continent: None,
                country: None,
            },
            "voucher" => Criteria::Voucher { amount_usd: None },
            _ => Criteria::Token { model: None },
        })
}

pub(crate) fn alert_row(r: &Row<'_>) -> crate::db::Result<Alert> {
    let market: String = r.get(2)?;
    let criteria_json: String = r.get(3)?;
    let criteria_value = serde_json::from_str(&criteria_json).unwrap_or(json!({}));
    Ok(Alert {
        id: r.get(0)?,
        user_id: r.get(1)?,
        criteria: parse_criteria(&market, &criteria_value),
        criteria_json: criteria_value,
        market,
        criteria_key: r.get(4)?,
        status: r.get(5)?,
        matched_ms: r.get(6)?,
        created_ms: r.get(7)?,
        expires_ms: r.get(8)?,
        notified_ms: r.get(9)?,
    })
}

pub(crate) const ALERT_ROW: &str = "id,user_id,market,criteria_json,criteria_key,status,matched_ms,created_ms,expires_ms,notified_ms";

/// The same columns qualified for the scan query's users join, in the same
/// order so `alert_row` reads them identically.
pub(crate) const ALERT_ROW_JOINED: &str = "market_alerts.id,market_alerts.user_id,market_alerts.market,market_alerts.criteria_json,market_alerts.criteria_key,market_alerts.status,market_alerts.matched_ms,market_alerts.created_ms,market_alerts.expires_ms,market_alerts.notified_ms";

/// The deep link one notification carries, relative to the dashboard origin.
/// The same shapes are built for browser clicks in `frontend/lib/dashboard-nav.ts`.
pub(crate) fn deep_link(market: &str, criteria: &Criteria) -> String {
    let encode = |raw: &str| {
        let mut out = String::new();
        for byte in raw.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    };
    match (market, criteria) {
        ("token", Criteria::Token { model: Some(model) }) => {
            format!("/token-market/?model={}", encode(model))
        }
        ("token", _) => "/token-market/".to_owned(),
        (
            "share",
            Criteria::Share {
                whole,
                daily_usd,
                provider,
            },
        ) => {
            let mut link = "/share-market/?view=shop".to_owned();
            if *whole {
                link.push_str("&whole=1");
            } else if let Some(daily) = daily_usd {
                link.push_str(&format!("&dailyUsd={daily}"));
            }
            if let Some(provider) = provider {
                link.push_str(&format!("&family={}", encode(provider)));
            }
            link
        }
        (
            "client",
            Criteria::Client {
                country: Some(country),
                ..
            },
        ) => {
            format!("/client-market/?country={}", encode(country))
        }
        (
            "client",
            Criteria::Client {
                continent: Some(continent),
                ..
            },
        ) => {
            format!("/client-market/?continent={}", encode(continent))
        }
        ("client", _) => "/client-market/".to_owned(),
        ("voucher", _) => "/vouchers/?view=shop".to_owned(),
        _ => "/".to_owned(),
    }
}

// The shop groups countries exactly like `shopContinentForCountry` in
// `frontend/components/dashboard/client-market/host-utils.ts`. The arrays are
// copied verbatim; `tests.rs` re-reads the frontend source country by country
// so the two cannot drift apart silently.
const AFRICA: &[&str] = &[
    "DZ", "AO", "BJ", "BW", "BF", "BI", "CV", "CM", "CF", "TD", "KM", "CG", "CD", "CI", "DJ", "EG",
    "GQ", "ER", "SZ", "ET", "GA", "GM", "GH", "GN", "GW", "KE", "LS", "LR", "LY", "MG", "MW", "ML",
    "MR", "MU", "MA", "MZ", "NA", "NE", "NG", "RW", "ST", "SN", "SC", "SL", "SO", "ZA", "SS", "SD",
    "TZ", "TG", "TN", "UG", "ZM", "ZW", "EH", "RE", "YT", "SH",
];
const ASIA: &[&str] = &[
    "AF", "AM", "AZ", "BH", "BD", "BT", "BN", "KH", "CN", "CY", "GE", "HK", "IN", "ID", "IR", "IQ",
    "IL", "JP", "JO", "KZ", "KW", "KG", "LA", "LB", "MO", "MY", "MV", "MN", "MM", "NP", "KP", "OM",
    "PK", "PS", "PH", "QA", "SA", "SG", "KR", "LK", "SY", "TW", "TJ", "TH", "TL", "TR", "TM", "AE",
    "UZ", "VN", "YE", "IO",
];
const EUROPE: &[&str] = &[
    "AX", "AL", "AD", "AT", "BY", "BE", "BA", "BG", "HR", "CZ", "DK", "EE", "FO", "FI", "FR", "DE",
    "GI", "GR", "GG", "VA", "HU", "IS", "IE", "IM", "IT", "JE", "LV", "LI", "LT", "LU", "MT", "MD",
    "MC", "ME", "NL", "MK", "NO", "PL", "PT", "RO", "RU", "SM", "RS", "SK", "SI", "ES", "SJ", "SE",
    "CH", "UA", "GB", "XK",
];
const NORTH_AMERICA: &[&str] = &[
    "AI", "AG", "AW", "BS", "BB", "BZ", "BM", "BQ", "VG", "CA", "KY", "CR", "CU", "CW", "DM", "DO",
    "SV", "GL", "GD", "GP", "GT", "HT", "HN", "JM", "MQ", "MX", "MS", "NI", "PA", "PR", "BL", "KN",
    "LC", "MF", "PM", "VC", "SX", "TT", "TC", "US", "VI",
];
const SOUTH_AMERICA: &[&str] = &[
    "AR", "BO", "BR", "CL", "CO", "EC", "FK", "GF", "GY", "PY", "PE", "SR", "UY", "VE",
];
const OCEANIA: &[&str] = &[
    "AS", "AU", "CX", "CC", "CK", "FJ", "PF", "GU", "HM", "KI", "MH", "FM", "NR", "NC", "NZ", "NU",
    "NF", "MP", "PW", "PG", "PN", "WS", "SB", "TK", "TO", "TV", "VU", "WF",
];

/// The continent of one ISO country code, byte-identical in behaviour to the
/// shop's `shopContinentForCountry`: anything that is not a known two-letter
/// code is "other".
pub(crate) fn continent_for_country(code: &str) -> &'static str {
    let normalized = code.trim().to_ascii_uppercase();
    if normalized.len() != 2 || !normalized.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return "other";
    }
    let code = normalized.as_str();
    if AFRICA.contains(&code) {
        "africa"
    } else if ASIA.contains(&code) {
        "asia"
    } else if EUROPE.contains(&code) {
        "europe"
    } else if NORTH_AMERICA.contains(&code) {
        "north_america"
    } else if SOUTH_AMERICA.contains(&code) {
        "south_america"
    } else if OCEANIA.contains(&code) {
        "oceania"
    } else {
        "other"
    }
}
