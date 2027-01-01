//! Read-only discovery and spending reports for a single Token Market key.
use super::*;
use crate::store::AppStore;
use percent_encoding::percent_decode_str;

#[cfg(test)]
mod tests;

pub(super) enum Query {
    Models { gemini: bool, id: Option<String> },
    Balance(Format),
}

pub(super) enum Format {
    Balance,
    Usage,
    Subscription,
    BillingUsage,
    Credits,
}

impl Query {
    pub(super) fn parse(parts: &axum::http::request::Parts) -> Option<Self> {
        if parts.method != Method::GET {
            return None;
        }
        let path = api_path(parts.uri.path());
        let format = match path {
            "/user/balance" => Format::Balance,
            "/usage" => Format::Usage,
            "/dashboard/billing/subscription" => Format::Subscription,
            "/dashboard/billing/usage" => Format::BillingUsage,
            "/credits" => Format::Credits,
            _ => {
                let gemini = path.starts_with("/v1beta/");
                let path = path.strip_prefix("/v1beta").unwrap_or(path);
                let id = if path == "/models" {
                    None
                } else {
                    Some(path.strip_prefix("/models/")?.to_owned())
                };
                return Some(Self::Models { gemini, id });
            }
        };
        Some(Self::Balance(format))
    }

    pub(super) fn upgrades_legacy_key(&self) -> bool {
        matches!(
            self,
            Self::Models {
                gemini: false,
                id: None
            }
        )
    }

    pub(super) async fn respond(
        self,
        state: &ServerState,
        b: Buyer,
        path: &str,
    ) -> Result<Response> {
        let store = state.store.clone();
        let result = state
            .store
            .read(move |c| {
                let ts = now();
                verify(c, &b, ts)?;
                let rules = keys::usable_tx(c, &b.key, ts)?;
                match self {
                    Self::Models { gemini, id } => {
                        models(c, &store, &rules, ts, gemini, id.as_deref())
                    }
                    Self::Balance(format) => balance(c, &b, &rules, ts, format),
                }
            })
            .await;
        // Keep the purchase and order endpoints' existing key-status semantics.
        let reason = match result {
            Err(AppError::Coded {
                code: "token_market_key_expired",
                ..
            }) => KeyError::Expired,
            Err(AppError::Coded {
                code: "token_market_key_paused",
                ..
            }) => KeyError::Inactive,
            other => return other.map(|v| Json(v).into_response()),
        };
        Ok(reason.response(&state.config, KeySite::Market, path))
    }
}

fn models(
    c: &Connection,
    store: &AppStore,
    rules: &keys::Rules,
    ts: i64,
    gemini: bool,
    id: Option<&str>,
) -> Result<Value> {
    let missing = || AppError::Coded {
        status: StatusCode::NOT_FOUND,
        code: "model_not_found",
        message: "Model not found".into(),
        details: json!({}),
    };
    // Decode the whole tail once: a slash is part of the model ID.
    let id = id
        .map(|s| percent_decode_str(s).decode_utf8())
        .transpose()
        .map_err(|_| missing())?;
    let mut items = supply::products(c)?
        .into_iter()
        .filter(|p| p.enabled && id.as_deref().is_none_or(|name| p.model == name))
        .filter_map(|p| keys::Scope::narrow(rules.scope.as_ref(), p))
        .filter_map(|p| {
            let apis: Vec<_> = p
                .variants()
                .filter(|v| !gemini || v.api == Api::Gemini)
                .filter(|v| {
                    supply::quotes(c, store, v, ts).is_ok_and(|q| {
                        q.values()
                            .any(|t| rules.cap().is_none_or(|m| t.coefficient_ppm <= m))
                    })
                })
                .map(|v| v.api)
                .collect();
            if apis.is_empty() {
                None
            } else if gemini {
                Some(
                    json!({"name":format!("models/{}", p.model),"displayName":p.model,
                    "supportedGenerationMethods":["generateContent","streamGenerateContent"]}),
                )
            } else {
                Some(json!({"object":"model","id":p.model,"owned_by":"tokenswitch","apis":apis}))
            }
        })
        .collect::<Vec<_>>();
    if id.is_some() {
        items.pop().ok_or_else(missing)
    } else if gemini {
        Ok(json!({"models":items}))
    } else {
        Ok(json!({"object":"list","data":items}))
    }
}

fn micros(units: i64) -> i64 {
    const USD: i128 = 100 * crate::market_common::MONEY_UNITS_PER_MINOR as i128;
    (i128::from(units) * 1_000_000 / USD) as i64
}

fn balance(
    c: &Connection,
    b: &Buyer,
    rules: &keys::Rules,
    ts: i64,
    format: Format,
) -> Result<Value> {
    let (_, available) = spend::admission_level_tx(c, &b.uid)?;
    let period = rules
        .limit_units
        .map_or(keys::Period::Month, |_| rules.limit_period);
    let spent = keys::spent_tx(c, &b.key, period.window(ts).0)?;
    let left = rules.limit_units.map_or(available, |limit| {
        available.min(limit.saturating_sub(spent))
    });

    // Truncate separately, then add integer microdollars so that the two
    // dashboard responses agree even when ledger units are fractional micros.
    let used = micros(spent);
    let remaining = micros(left.max(0));
    let usd = |n: i64| n as f64 / 1_000_000.0;
    let total = usd(used + remaining);
    let valid = remaining > 0;
    let remaining = usd(remaining);
    Ok(match format {
        Format::Balance => json!({
            "is_available":valid,"is_active":valid,"balance":remaining,
            "balance_infos":[{"currency":"USD","total_balance":remaining.to_string(),
                "granted_balance":"0","topped_up_balance":remaining.to_string()}]
        }),
        Format::Usage => {
            let mut body = json!({"isValid":valid,"remaining":remaining,"unit":"USD","planName":"TokenSwitch"});
            if let Some(limit) = rules.limit_units {
                body["quota"] = json!({"limit":usd(micros(limit)),"used":usd(used),"remaining":remaining,"unit":"USD"});
            }
            body
        }
        Format::Subscription => json!({
            "object":"billing_subscription","has_payment_method":true,
            "soft_limit_usd":total,"hard_limit_usd":total,"system_hard_limit_usd":total,
            "access_until":rules.expires_ms.unwrap_or(0) / 1000
        }),
        Format::BillingUsage => json!({"object":"list","total_usage":used as f64 / 10_000.0}),
        Format::Credits => json!({"data":{"total_credits":total,"total_usage":usd(used)}}),
    })
}
