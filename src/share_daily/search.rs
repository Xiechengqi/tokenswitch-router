//! The Client attests the implementation, the active tariff supplies the price.
//! A single advertised amount must cover every advertised model and transport.
use super::*;
use crate::share_market::daily::{self, DailyShare};
use crate::share_value_pricing::PricingSnapshot;
use sha2::{Digest, Sha256};

pub(crate) const CAPABILITY: &str = "dailyWebSearchV1";

#[derive(serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Runtime {
    app: String,
    provider_id: String,
    model: Option<String>,
    codex_binding: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Support {
    pub price_picos: Option<String>,
    pub reason: Option<&'static str>,
}

pub(crate) fn negotiated(c: &Connection, installation: &str) -> Result<bool> {
    Ok(c.batch_scalar(crate::db::By::Client,
        "SELECT EXISTS(SELECT 1 FROM share_daily_clients WHERE installation_id=?1 AND web_search_json IS NOT NULL)",
        params![installation],
    )?)
}

pub(super) fn support(c: &Connection, id: &str, share: Option<&DailyShare>) -> Result<Support> {
    let no = |reason| Support {
        price_picos: None,
        reason: Some(reason),
    };
    let Some(share) = share else {
        return Ok(no("unsupported"));
    };
    if !negotiated(c, &share.installation)? {
        return Ok(no("client_upgrade_required"));
    }
    let Some(provider) = &share.bound_provider else {
        return Ok(no("unsupported"));
    };
    let runtime = c.batch_rows(By::Share,
        "SELECT j.value, json_extract(j.value,'$.app'), json_extract(j.value,'$.providerId'),j.key
         FROM share_daily_clients d, json_each(d.web_search_json) j JOIN shares s ON s.share_id=j.key
         WHERE d.installation_id IN (SELECT installation_id FROM shares WHERE share_id IN (SELECT value FROM json_each(?1)))
           AND d.installation_id=s.installation_id AND j.value IS NOT NULL AND j.key IN (SELECT value FROM json_each(?1))",
        params![id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?)))?
        .into_iter().find_map(|(raw,app,bound)| (app.as_ref()==Some(&share.app) && bound.as_ref()==Some(provider)).then_some(raw));
    let (Some(runtime), Some(cap)) = (runtime, share.capability.as_ref().filter(|_| share.adopted))
    else {
        return Ok(no("unsupported"));
    };
    let runtime: Runtime =
        serde_json::from_str(&runtime).map_err(|e| AppError::Internal(e.to_string()))?;
    let Some(snapshot) =
        crate::store::share_value_quotas::owner_prices::active_resources(c, &share.installation)?
    else {
        return Ok(no("unsupported"));
    };
    let mut models = if let Some(fixed) = views::fixed_model(cap) {
        vec![fixed]
    } else {
        cap.models
            .iter()
            .map(String::as_str)
            .filter(|m| cap.request_filter.as_ref().is_none_or(|f| f.allows(m)))
            .collect()
    };
    if models.is_empty()
        && let Some(probe) = runtime.model.as_deref()
        && cap.request_filter.as_ref().is_none_or(|f| f.allows(probe))
    {
        models.push(probe);
    }
    let rate = |m: &str| price(&snapshot, m, runtime.codex_binding.as_deref());
    let Some(amount) = models.first().and_then(|m| rate(m)) else {
        return Ok(no("unsupported"));
    };
    if !models.iter().skip(1).all(|m| rate(m) == Some(amount)) {
        return Ok(no("unsupported"));
    }
    Ok(Support {
        price_picos: Some(amount.to_owned()),
        reason: None,
    })
}

fn price<'a>(snapshot: &'a PricingSnapshot, model: &str, codex: Option<&str>) -> Option<&'a str> {
    let Some(binding) = codex else {
        return snapshot
            .model(model)
            .ok()?
            .resources
            .get("tool.web_search")
            .map(String::as_str)
            .filter(|v| *v != "0");
    };
    let exact = snapshot
        .exact_aliases
        .get(model)
        .map_or(model, String::as_str);
    let rates = &snapshot.models.get(exact)?.resources;
    let marked = |key: &str| rates.get(key).is_some_and(|v| v == "0");
    let transport = |surface| {
        let path = format!("{surface}/web_search");
        let key = format!("tool.web_search/codex-v1/{path}");
        let rate = rates.get(&key).filter(|v| *v != "0")?;
        let bounded = format!("tool.web_search/codex-bounded-v1/{path}");
        let digest = hex::encode(Sha256::digest(format!("{binding}\n{key}")));
        (marked(&bounded) || marked(&format!("tool.web_search/codex-verified-v1/{digest}")))
            .then_some(rate.as_str())
    };
    let http = transport("http")?;
    (transport("ws")? == http).then_some(http)
}

pub(super) fn offer_price(c: &Connection, o: &Offer) -> Result<Option<String>> {
    if !o.allow_web_search {
        return Ok(None);
    }
    Ok(support(c, &o.share, daily::share_tx(c, &o.share)?.as_ref())?.price_picos)
}

/// Whether this buyer can search now: sold to them and still supported.
pub(crate) fn usable(c: &Connection, subscription: &str) -> Result<bool> {
    let s = super::sub(c, subscription)?;
    Ok(s.allow_web_search
        && support(c, &s.share, daily::share_tx(c, &s.share)?.as_ref())?
            .price_picos
            .is_some())
}

pub(super) fn included(c: &Connection, o: &Offer) -> Result<bool> {
    Ok(offer_price(c, o)?.is_some())
}

pub(super) fn setting(
    c: &Connection,
    id: &str,
    share: &DailyShare,
    requested: Option<bool>,
) -> Result<bool> {
    let status = support(c, id, Some(share))?;
    if requested == Some(true)
        && let Some(reason) = status.reason
    {
        return Err(conflict(
            "DAILY_SEARCH_UNAVAILABLE",
            "Web search is unavailable",
            json!({"reason":reason}),
        ));
    }
    Ok(requested.unwrap_or(status.reason.is_none()))
}
