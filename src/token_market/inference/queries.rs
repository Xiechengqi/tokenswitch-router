//! Read-only discovery and spending reports for a single Token Market key.
use super::*;
use crate::store::{AppStore, catalog::Capabilities};
use percent_encoding::percent_decode_str;

#[cfg(test)]
mod tests;

pub(super) enum Query {
    Models {
        gemini: bool,
        codex: bool,
        id: Option<String>,
    },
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
                let codex = !gemini
                    && !parts.headers.contains_key("anthropic-version")
                    && url::form_urlencoded::parse(
                        parts.uri.query().unwrap_or_default().as_bytes(),
                    )
                    .any(|(k, v)| k == "client_version" && !v.trim().is_empty());
                return Some(Self::Models { gemini, codex, id });
            }
        };
        Some(Self::Balance(format))
    }

    pub(super) fn upgrades_legacy_key(&self) -> bool {
        matches!(
            self,
            Self::Models {
                gemini: false,
                id: None,
                ..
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
                    Self::Models { gemini, codex, id } => {
                        models(c, &store, &rules, ts, gemini, codex, id.as_deref())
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

// Quotes are keyed by supplier, not Share. Index the signed declarations
// of current listings once per request, without running allocation or pricing.
fn listed_capabilities(
    c: &Connection,
    store: &AppStore,
    ts: i64,
) -> Result<HashMap<(Api, String, String), Capabilities>> {
    let mut result = HashMap::new();
    let market = store.market_email.as_str();
    let shares = crate::store::matching_shares(c, None, Some(market))?;
    supply::prepare(c, &shares)?;
    for (installation, share) in shares {
        let Some(grant) = admission::grant(&share, market) else {
            continue;
        };
        if admission::issue(&share, market, ts).is_some() {
            continue;
        }
        let source = admission::Source::load(c, &installation, &share, market)?;
        for api in Api::ALL {
            let app = api.app();
            let Some(provider) = api
                .provider(&share)
                .filter(|v| v.enabled && api.enabled(&share))
            else {
                continue;
            };
            if !grant.policy.allowed_apps.is_empty()
                && !grant.policy.allowed_apps.iter().any(|a| a == app)
            {
                continue;
            }
            let Some(facts) =
                store
                    .catalogs
                    .facts(&share.share_id, &installation, &provider.id, app)
            else {
                continue;
            };
            for (id, caps) in &facts.models {
                let Some(supplier) = source.route(&share, api, id, ts) else {
                    continue;
                };
                if source.listing.covers(&share, api, supplier, id)
                    && supply::allowed(id, provider)
                    && !store.is_requested_model_blocked(&share.share_id, app, id)
                {
                    result
                        .entry((api, supplier.to_owned(), id.clone()))
                        .or_insert_with(Capabilities::default)
                        .merge(caps);
                }
            }
        }
    }
    Ok(result)
}

fn models(
    c: &Connection,
    store: &AppStore,
    rules: &keys::Rules,
    ts: i64,
    gemini: bool,
    codex: bool,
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
    let facts = if gemini {
        HashMap::new()
    } else {
        // Discovery must still work when the optional catalog projection is unavailable.
        listed_capabilities(c, store, ts).unwrap_or_default()
    };
    let mut items = supply::products(c)?
        .into_iter()
        .filter(|p| p.enabled && id.as_deref().is_none_or(|name| p.model == name))
        .filter_map(|p| keys::Scope::narrow(rules.scope.as_ref(), p))
        .filter_map(|p| {
            let mut caps = Capabilities::default();
            let mut apis = Vec::new();
            for v in p.variants().filter(|v| {
                (!gemini || v.api == Api::Gemini) && (!codex || v.api == Api::Responses)
            }) {
                let Ok(quotes) = supply::quotes(c, store, &v, ts) else {
                    continue;
                };
                let mut quoted = false;
                for (supplier, terms) in quotes {
                    if rules.cap().is_some_and(|m| terms.coefficient_ppm > m) {
                        continue;
                    }
                    quoted = true;
                    if let Some(model) = facts.get(&(v.api, supplier, p.model.clone())) {
                        caps.merge(model);
                    }
                }
                if quoted {
                    apis.push(v.api);
                }
            }
            if apis.is_empty() {
                None
            } else if gemini {
                Some(
                    json!({"name":format!("models/{}", p.model),"displayName":p.model,
                    "supportedGenerationMethods":["generateContent","streamGenerateContent"]}),
                )
            } else {
                Some(if codex {
                    caps.codex(&p.model)
                } else {
                    caps.openai(
                        json!({"object":"model","id":p.model,"owned_by":"tokenswitch","apis":apis}),
                    )
                })
            }
        })
        .collect::<Vec<_>>();
    if id.is_some() {
        items.pop().ok_or_else(missing)
    } else if gemini || codex {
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
