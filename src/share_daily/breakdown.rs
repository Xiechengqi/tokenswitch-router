//! A buyer's explanation of one metered UTC day. Logs never replace the meter.
use super::*;
use crate::{
    model_price_catalog::execution_price,
    model_pricing::{ModelPrice, ServiceTier},
    share_value_pricing::{ExecutionModelPrice, PICOS_PER_USD, ValueTokens},
};
use std::collections::BTreeMap;

// The receipt writer and the buyer view must use the same model, tier and cache split.
pub(crate) const USAGE_COLUMNS: &str = concat!(
    "COALESCE(l.started_at_ms,l.created_at*1000) AS at_ms,
                lower(COALESCE(NULLIF(trim(actual_model),''),trim(model))),
                COALESCE(NULLIF(trim(request_model),''),''),
                ",
    crate::model_pricing::service_tier_sql!("l"),
    ",
                input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,
                COALESCE(cache_creation_5m_tokens,0),COALESCE(cache_creation_1h_tokens,0)"
);
pub(crate) fn usage(r: &Row<'_>) -> crate::db::Result<(ServiceTier, ValueTokens, u64)> {
    let tier = ServiceTier::parse(&r.get::<_, String>(3)?).unwrap_or(ServiceTier::Standard);
    let n = |i: usize| r.get::<_, u64>(i);
    let writes = n(7)?;
    let short = n(8)?.min(writes);
    let long = n(9)?.min(writes - short);
    let tokens = ValueTokens {
        fresh_input: n(4)?,
        output: n(5)?,
        cache_read: n(6)?,
        cache_write5m: short,
        cache_write1h: long,
        cache_write_unknown: writes - short - long,
    };

    Ok((tier, tokens, writes))
}

pub(crate) fn amount(
    price: Option<&ExecutionModelPrice>,
    tier: ServiceTier,
    tokens: &ValueTokens,
) -> Option<i128> {
    price?
        .price(tier.as_str(), tokens)
        .ok()
        .map(|p| p.usage_picos)
}

pub(super) struct Day {
    pub sub: Sub,
    pub expired: bool,
    start: i64,
    end: i64,
    used: i128,
}

#[derive(Default)]
struct Switched {
    requests: u64,
    extra: Option<i128>,
    names: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Model {
    amount: Option<i128>,
    requests: u64,
    input: u64,
    cached: u64,
    output: u64,
    switched: Switched,
}

// Keep only the two short lists, even on a busy day.
fn keep<K: Ord>(list: &mut Vec<(K, Value)>, key: K, row: impl FnOnce() -> Value) {
    let i = list.partition_point(|(k, _)| *k >= key);
    if i < 20 {
        list.insert(i, (key, row()));
        list.truncate(20);
    }
}

fn requests<K>(list: Vec<(K, Value)>) -> Vec<Value> {
    list.into_iter().map(|(_, row)| row).collect()
}

impl Day {
    pub fn read(
        c: &Connection,
        user: Option<&str>,
        id: &str,
        day: i64,
        ts: i64,
        retention: i64,
    ) -> Result<Self> {
        let sub = views::buyer_sub(c, user.ok_or_else(|| missing("subscription"))?, id)?;
        if !(0..=day_of(ts)).contains(&day) {
            return Err(missing("subscription day"));
        }
        let (start, end) = Self::window(c, &sub, day, ts)?;
        let used = if sub.whole {
            c.query_row(
                "SELECT renter_picos FROM share_daily_self_use WHERE subscription_id=?1 AND day=?2",
                params![id, day],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
        } else {
            usage::on(c, id, day)?.map_or(0, |(n, _)| n)
        };
        Ok(Self {
            sub,
            start,
            end,
            used,
            expired: end <= ts - retention * DAY_MS,
        })
    }

    pub(super) fn window(c: &Connection, sub: &Sub, day: i64, ts: i64) -> Result<(i64, i64)> {
        // An expansion adds quota, not service time. Closing stops service
        // even if the Client acknowledges revocation later.
        let (applied, stop): (i64, i64) = c.query_row(
            "SELECT l.applied_ms, COALESCE(
                (SELECT MIN(created_ms) FROM share_daily_events WHERE subject=?1 AND kind='closing'),
                s.ended_ms, ?3)
             FROM share_daily_lots l JOIN share_daily_subscriptions s ON s.id=l.subscription_id
             WHERE l.subscription_id=?1 AND l.kind='base' AND l.status!='failed' AND l.applied_ms IS NOT NULL
               AND l.first_day<=?2 AND l.first_day+l.days>?2",
            params![sub.id, day, ts+1], |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?.ok_or_else(|| missing("subscription day"))?;
        let start = (day * DAY_MS).max(applied).max(sub.created);
        let end = ((day + 1) * DAY_MS).min(stop).min(ts + 1);
        if start >= end {
            return Err(missing("subscription day"));
        }
        Ok((start, end))
    }

    pub fn expired_view(&self) -> Value {
        json!({"expired": true, "usedPicos": self.used.to_string()})
    }

    #[cfg(test)]
    pub fn view<'a>(
        &self,
        c: &Connection,
        price: impl Fn(&str, i64) -> Option<&'a ModelPrice>,
    ) -> Result<Value> {
        self.view_for(c, |_, model, at| price(model, at))
    }
    pub fn view_for<'a>(
        &self,
        c: &Connection,
        price_at: impl Fn(Option<&str>, &str, i64) -> Option<&'a ModelPrice>,
    ) -> Result<Value> {
        let bindings = crate::supplier_prices::Bindings::share(c, &self.sub.share)?;
        let mut models = BTreeMap::<String, Model>::new();
        let (mut latest, mut expensive) = (Vec::new(), Vec::new());
        let mut explained = 0;
        let mut by_key = BTreeMap::<(Option<String>, Option<String>), (i128, u64)>::new();
        let mut logs = c.prepare(&format!(
            "SELECT {USAGE_COLUMNS},client_family,status_code,t.id,t.name,k.usage_picos,
                    x.input_count,x.output_count,x.thinking_off,l.price_supplier,l.app_type,a.reported_model
             FROM share_request_logs l INDEXED BY idx_share_request_logs_user_email_created
             LEFT JOIN share_daily_answers a ON a.request_id=l.request_id AND a.subscription_id=?8
                  AND a.usage_revision=l.usage_revision AND a.started_ms=coalesce(l.started_at_ms,l.created_at*1000)
             LEFT JOIN usage_observations x ON x.market='share' AND x.request_id=l.request_id
                  AND x.buyer=?7 AND x.share_id=l.share_id AND x.installation=l.installation_id
             LEFT JOIN share_key_requests k ON k.request_id=l.request_id AND k.share_id=l.share_id AND k.installation_id=l.installation_id
             LEFT JOIN user_api_tokens t ON t.id=k.key_id AND t.user_id=?7
             WHERE user_email=?1 AND is_health_check=0 AND l.created_at BETWEEN ?2 AND ?3
               AND l.share_id=?4 AND at_ms>=?5 AND at_ms<?6
               AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
               AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)
             ORDER BY l.created_at DESC"),
        )?;
        let rows = logs.query_map(
            params![
                self.sub.email,
                self.start / 1000,
                (self.end - 1) / 1000,
                self.sub.share,
                self.start,
                self.end,
                &self.sub.buyer,
                &self.sub.id
            ],
            |r| {
                let (tier, tokens, writes) = usage(r)?;
                let tool = views::tool(r.get::<_, Option<String>>(10)?.as_deref());
                let status: i64 = r.get(11)?;
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    tier,
                    tokens,
                    writes,
                    tool,
                    status,
                    (
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                    ),
                    r.get::<_, Option<String>>(14)?,
                    r.get::<_, Option<u64>>(15)?
                        .zip(r.get::<_, Option<u64>>(16)?)
                        .zip(r.get::<_, Option<bool>>(17)?),
                    r.get::<_, Option<String>>(18)?,
                    r.get::<_, String>(19)?,
                    r.get::<_, Option<String>>(20)?,
                ))
            },
        )?;
        let price_end = (self.end - 1) / 1000;
        let canonical = |supplier: Option<&str>, model: &str| {
            let clean = model.trim().to_ascii_lowercase();
            if clean.is_empty() {
                return clean;
            }
            price_at(supplier, &clean, price_end)
                .map(|price| price.price_key.clone())
                .unwrap_or(clean)
        };
        for row in rows {
            let (
                at,
                key,
                requested,
                tier,
                tokens,
                writes,
                tool,
                status,
                credential,
                priced,
                estimate,
                stored,
                app,
                reported,
            ) = row?;
            let supplier = stored.as_deref().or_else(|| bindings.get(&app));
            let cached = tokens.cache_read + writes;
            let model = models.entry(key.clone()).or_default();
            let price = price_at(supplier, &key, price_end).and_then(execution_price);
            let amount = priced
                .and_then(|s| s.parse::<i128>().ok())
                .or_else(|| amount(price.as_ref(), tier, &tokens));
            let totals = by_key.entry(credential).or_default();
            totals.0 += amount.unwrap_or_default();
            totals.1 += 1;
            if let Some(n) = amount {
                *model.amount.get_or_insert(0) += n;
                explained += n;
            }
            model.input += tokens.fresh_input;
            model.cached += cached;
            model.output += tokens.output;
            model.requests += 1;
            let switched = !key.is_empty()
                && !requested.is_empty()
                && canonical(supplier, &requested) != canonical(supplier, &key);
            if switched {
                model.switched.requests += 1;
                *model.switched.names.entry(requested.clone()).or_default() += 1;
                let requested_amount = price_at(supplier, &requested, price_end)
                    .and_then(execution_price)
                    .and_then(|price| price.price(tier.as_str(), &tokens).ok())
                    .map(|price| price.usage_picos);
                if let (Some(actual), Some(asked)) = (amount, requested_amount) {
                    *model.switched.extra.get_or_insert(0) += actual - asked;
                }
            }
            let row = || {
                let mut row = json!({"atMs":at,"model":key,"tool":tool,"status":status,
                "input":tokens.fresh_input,"cached":cached,"output":tokens.output,"amount":amount.map(|n|n.to_string())});
                if let Some(((input, output), off)) = estimate {
                    row["routerEstimate"] =
                        json!({"input":input,"output":output,"thinkingOff":off});
                }
                if let Some(name) = &reported {
                    row["reportedModel"] = json!(name);
                }
                if switched {
                    row["requested"] = json!(requested);
                }
                row
            };
            keep(&mut latest, at, row);
            keep(&mut expensive, (amount, at), row);
        }
        // A request refused before it reached a model used nothing: list only.
        models.remove("");
        let mut models: Vec<_> = models.into_iter().collect();
        models.sort_by_key(|(_, m)| std::cmp::Reverse(m.amount));
        let models: Vec<_> = models
            .into_iter()
            .map(|(name, m)| {
                let mut names: Vec<_> = m.switched.names.iter().collect();
                names.sort_by(|(a, a_count), (b, b_count)| {
                    b_count.cmp(a_count).then_with(|| a.cmp(b))
                });
                let names: Vec<_> = names.into_iter().take(3).map(|(name, _)| name).collect();
                json!({
                    "model": name, "amount": m.amount.map(|n|n.to_string()), "requests":m.requests,
                    "input":m.input, "cached":m.cached, "output":m.output,
                    "switched": {
                        "requests": m.switched.requests,
                        "extra": m.switched.extra.map(|n|n.to_string()),
                        "names": names,
                    }
                })
            })
            .collect();
        let keys:Vec<_>=by_key.into_iter().map(|((id,name),(amount,requests))|
            json!({"id":id,"name":name,"amount":amount.to_string(),"requests":requests})).collect();
        let other = self.used - explained;
        let other = if other > PICOS_PER_USD / 100 {
            other
        } else {
            0
        };
        let day = day_of(self.start);
        let spent = crate::token_market::overflow::spent_tx(c, &self.sub.id, day, Some(day + 1))?;
        Ok(json!({
            "overflowUnits": spent.to_string(),
            "expired": false, "usedPicos": self.used.to_string(),
            "otherPicos": other.to_string(),
            "keys":keys,"models": models, "requests": {"latest": requests(latest), "expensive": requests(expensive)}
        }))
    }
}
