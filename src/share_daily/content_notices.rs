//! One observation per Share per worker pass. Changes and their notices commit together.
use super::*;
use crate::{
    request_model_filter::RequestModelFilter,
    share_market::daily::{self, DailyShare},
};
use content::{Change, Sold, State};

const NOTICE: &str = "share_daily_changed";

// A derived channel is a price source, not the fixed model being sold.
// Keep unpriced names distinct, except for case and release dates.
pub(super) fn undated(name: &str) -> &str {
    for (size, format) in [(9, "-%Y%m%d"), (11, "-%Y-%m-%d")] {
        if let Some((base, stamp)) = name.split_at_checked(name.len().saturating_sub(size))
            && !base.is_empty()
            && chrono::NaiveDate::parse_from_str(stamp, format).is_ok()
        {
            return base;
        }
    }
    name
}

pub(super) fn known_model(c: &Connection, raw: &str) -> Result<Option<String>> {
    for candidate in crate::model_price_catalog::identity_candidates(raw) {
        if let Some(key) = c
            .cached_row(
                "SELECT CASE source WHEN 'derived' THEN pattern ELSE price_key END
                 FROM model_price_aliases WHERE match_kind='exact' AND pattern=?1
             UNION ALL SELECT price_key FROM model_price_catalog WHERE price_key=?1 LIMIT 1",
                params![candidate],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(Some(undated(&key).to_owned()));
        }
    }
    Ok(None)
}

fn model_key(c: &Connection, raw: &str) -> Result<String> {
    let raw = raw.trim().to_ascii_lowercase();
    Ok(known_model(c, &raw)?.unwrap_or_else(|| undated(&raw).to_owned()))
}

/// What the Client reports, not what pages make of it: new wording on a page
/// must never look like a change of the service somebody bought.
pub(super) fn snapshot(c: &Connection, share: &DailyShare) -> Result<Sold> {
    let cap = share.capability.as_ref();
    let family = share.reported.family_id.as_deref();
    let category = family.map(|_| share.reported.category.clone());
    // A key or a custom URL alone says nothing about who runs it.
    let relay = match (family, cap.and_then(|v| v.provider_type.as_deref())) {
        (Some("family.openrouter"), _) | (_, Some("openrouter" | "third_party_relay")) => {
            Some(true)
        }
        (Some(id), _) if id.ends_with("_oauth") => Some(false),
        _ => None,
    };
    let model = match cap.map(|v| v.model_mode.as_str()) {
        Some("passthrough") => Some(String::new()),
        Some("fixed") => cap
            .and_then(views::fixed_model)
            .filter(|name| !name.trim().is_empty())
            .map(|name| model_key(c, name))
            .transpose()?,
        _ => None,
    };
    let plan = pools::plan_of(share).map(str::to_owned);
    let level = cap.and_then(|v| v.subscription_level.clone());
    Ok(Sold {
        category,
        relay,
        plan,
        level,
        model,
        custom: share.custom_profile,
    })
}

pub(super) fn snapshot_json(c: &Connection, share: &str) -> Result<Option<String>> {
    daily::share_tx(c, share)?
        .map(|s| Ok(json!(snapshot(c, &s)?).to_string()))
        .transpose()
}

struct Live {
    sold: Sold,
    fixed_model: Option<String>,
    filter: Option<RequestModelFilter>,
}

fn live(c: &Connection, id: &str, ts: i64) -> Result<Option<Live>> {
    let Some(share) = daily::share_tx(c, id)? else {
        return Ok(None);
    };
    let Some(at) = DateTime::from_timestamp_millis(ts) else {
        return Ok(None);
    };
    if matches!(
        daily::blocking_reason_tx(c, id, &share.app, at)?.as_deref(),
        Some(
            "share_offline"
                | outage::ROUTER_ENTRY
                | "share_missing"
                | "share_inactive"
                | "share_expired"
                | "share_tokens_exhausted"
                | "runtime_stale"
                | "required_app_disabled"
        )
    ) {
        return Ok(None);
    }
    let sold = snapshot(c, &share)?;
    if sold.category.is_none() && sold.model.is_none() && sold.plan.is_none() {
        return Ok(None);
    }
    Ok(Some(Live {
        sold,
        fixed_model: share
            .capability
            .as_ref()
            .and_then(views::fixed_model)
            .map(|s| undated(s.trim()).to_ascii_lowercase()),
        filter: share.capability.and_then(|v| v.request_filter),
    }))
}

fn decode<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|e| AppError::Internal(format!("daily content: {e}")))
}

pub(super) fn stored(s: &Sub) -> Result<State> {
    Ok(s.content_state
        .as_deref()
        .map(decode)
        .transpose()?
        .unwrap_or_default())
}

fn window(s: &Sub, state: &State, ts: i64) -> (i64, i64) {
    (
        state
            .since
            .max(s.created)
            .max(s.first_day.unwrap_or(0) * DAY_MS),
        ts.min(renewal::end_ms(s) - 1),
    )
}

fn observation(s: &Sub, start: i64, end: i64) -> String {
    json!([s.email, s.share, start, end, s.id, s.seq]).to_string()
}

pub(super) fn prepare<'a>(
    c: &Connection,
    subs: impl Iterator<Item = &'a Sub>,
    ts: i64,
) -> Result<()> {
    if c.is_page() {
        let mut windows = Vec::new();
        for s in subs.filter(|s| {
            !s.trial && matches!(s.status.as_str(), "active" | "renewing") && s.sold.is_some()
        }) {
            let (start, end) = window(s, &stored(s)?, ts);
            windows.push(observation(s, start, end));
        }
        c.page_keys(By::Observation, windows.iter().map(String::as_str));
    }
    Ok(())
}

pub(super) fn prepare_impact(c: &Connection, offers: &[Offer], ts: i64) -> Result<()> {
    if c.is_page() {
        let mut subs = Vec::new();
        for o in offers {
            subs.extend(
                active(c, &o.share, ts)?
                    .into_iter()
                    .filter(|s| s.offer == o.id && s.content_state.is_some()),
            );
        }
        c.page_keys(By::Subscription, subs.iter().map(|s| s.id.as_str()));
        prepare(c, subs.iter(), ts)?;
    }
    Ok(())
}

// The filter applies to the exact requested ID. Keep successful IDs across
// log retention, reading completed days once and the open day only as needed.
fn observe(
    c: &Connection,
    s: &Sub,
    state: &mut State,
    live: Option<&Live>,
    answers: &[(String, Change)],
    ts: i64,
) -> Result<()> {
    let Some(sold) = &s.sold else { return Ok(()) };
    let (start, end) = window(s, state, ts);
    let filter = live.and_then(|v| v.filter.as_ref());
    if filter.is_some() || day_of(start) < day_of(end) {
        let models = c.batch_rows(By::Observation,
            "WITH input AS (SELECT value AS key, value->>0 AS email,value->>1 AS share,value->>2 AS start,
              value->>3 AS end_ms,value->>4 AS sub,value->>5 AS seq FROM json_each(?1))
             SELECT DISTINCT trim(request_model),w.key FROM input w
             CROSS JOIN share_request_logs l INDEXED BY idx_share_request_logs_user_email_created
             WHERE user_email=w.email AND share_id=w.share AND created_at BETWEEN w.start/1000 AND w.end_ms/1000
               AND COALESCE(started_at_ms,created_at*1000) BETWEEN max(w.start,(SELECT applied_ms FROM share_daily_lots
                 WHERE subscription_id=w.sub AND period_seq=w.seq AND kind='base' AND status IN ('active','closed'))) AND w.end_ms
               AND is_health_check=0
               AND status_code BETWEEN 200 AND 299 AND usage_state!='pending' AND trim(request_model)!=''
               AND COALESCE(stream_status,'') IN ('','completed','success','response.completed')
               AND NOT EXISTS(SELECT 1 FROM token_market_attempts WHERE id=l.request_id)
               AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE id=l.request_id)",
            params![observation(s,start,end)], |r|r.get::<_,String>(0))?;
        state.used.extend(models);
        state.since = start.max(day_of(end) * DAY_MS);
    }
    let removed: Vec<_> = state
        .used
        .iter()
        .filter(|name| filter.is_some_and(|f| !f.allows(name)))
        .cloned()
        .collect();
    let mut sold: Sold = decode(sold)?;
    // Older subscriptions stored the chosen channel/model. Compare that
    // legacy value to the same derived alias without rewriting the sale.
    if let Some(live) = live
        && let Some((_, name)) = sold.model.as_deref().and_then(|key| key.rsplit_once('/'))
        && live.fixed_model.as_deref() == Some(name)
    {
        sold.model.clone_from(&live.sold.model);
    }
    state.observe(&sold, live.map(|v| &v.sold), &removed, s.whole, ts);
    let mine: Vec<_> = answers
        .iter()
        .filter(|(id, _)| *id == s.id)
        .map(|(_, d)| d.clone())
        .collect();
    state.observe_answers(&mine, ts);
    Ok(())
}

pub(super) fn current(c: &Connection, s: &Sub, ts: i64) -> Result<State> {
    if s.trial || !matches!(s.status.as_str(), "active" | "renewing") || s.sold.is_none() {
        return Ok(State::default());
    }
    let mut state = stored(s)?;
    observe(
        c,
        s,
        &mut state,
        live(c, &s.share, ts)?.as_ref(),
        &answered::changes(c, &s.share, ts)?,
        ts,
    )?;
    Ok(state)
}

fn active(c: &Connection, share: &str, ts: i64) -> Result<Vec<Sub>> {
    Ok(c.batch_rows(By::Share,
        &format!(
            "SELECT {SUB},share_id FROM share_daily_subscriptions WHERE share_id IN (SELECT value FROM json_each(?1)) AND kind='paid'
        AND status='active' AND period_first_day+period_days>?2 ORDER BY id"
        ),
        params![share, day_of(ts)],
        sub_row,
    )?)
}

/// A period sold before this was recorded takes what runs now as what was
/// bought. Only a change after that is one.
fn remember_profile(c: &Connection, s: &Sub, live: &Sold) -> Result<()> {
    let (Some(raw), Some(custom)) = (&s.sold, live.custom) else {
        return Ok(());
    };
    if decode::<Sold>(raw)?.custom.is_none() {
        c.execute(
            "UPDATE share_daily_subscriptions SET sold_json=json_set(sold_json,'$.custom',json(?2)) WHERE id=?1",
            params![s.id, json!(custom).to_string()],
        )?;
    }
    Ok(())
}

pub(super) fn scan(c: &Connection, share: &str, ts: i64) -> Result<()> {
    let live = live(c, share, ts)?;
    let answers = answered::changes(c, share, ts)?;
    let mut warnings = vec![];
    for s in active(c, share, ts)? {
        if s.sold.is_none() {
            if let Some(live) = &live {
                c.execute("UPDATE share_daily_subscriptions SET sold_json=?2,content_state_json=?3 WHERE id=?1",
                    params![s.id,json!(live.sold).to_string(),json!(State::legacy(ts)).to_string()])?;
            }
            continue;
        }
        if let Some(live) = &live {
            remember_profile(c, &s, &live.sold)?;
        }
        let old = stored(&s)?;
        let mut state = old.clone();
        observe(c, &s, &mut state, live.as_ref(), &answers, ts)?;
        if state == old {
            continue;
        }
        c.execute(
            "UPDATE share_daily_subscriptions SET content_state_json=?2 WHERE id=?1",
            params![s.id, json!(state).to_string()],
        )?;
        let fresh = |eligible| {
            let past = old.changes(eligible);
            state
                .changes(eligible)
                .into_iter()
                .filter(|change| !past.iter().any(|p| p.kind == change.kind))
                .collect::<Vec<_>>()
        };
        let seller = fresh(false);
        if !seller.is_empty() {
            warnings.push((s.seller.clone(), seller, state.deadline(ts)));
        }
        let buyer = fresh(true);
        if buyer.is_empty() && !(old.pending() && !state.pending() && s.renewal_rate.is_some()) {
            continue;
        }
        let due = s.next() > 0
            && !s.declined
            && renewal::end_ms(&s) - ts <= renewal::LOCK_MS
            && offer(c, &s.offer)?.status != "closed";
        // Locking the price during a grace period defers just the reminder.
        // Send one message including the funding preview when the result is known.
        if due && !state.pending() && !exists(c,"SELECT EXISTS(SELECT 1 FROM market_notification_outbox
            WHERE recipient_user_id=?1 AND event_kind='share_daily_renewal' AND object_id=?2 AND payload_json->>'periodSeq'=?3)",
            params![s.buyer,s.id,s.seq])? {
            if s.renewal_rate.is_some() {
                renewal::remind(c,&s,&offer(c,&s.offer)?,&state,ts)?;
            } // Otherwise the price job follows in this pass.
        } else if !buyer.is_empty() {
            notify(c,"buyer",&s.buyer,NOTICE,&s,&format!("{}:{ts}",s.seq),
                json!({"shareId": share,"periodSeq":s.seq,"changes":buyer,"atMs":ts,
                    "confirm":due && !state.pending() && state.needs_consent(&s),
                    "higher":due && s.renewal_rate>s.locked_rate && !s.confirmed}),ts)?;
        }
    }
    if let Some((seller, _, _)) = warnings.first() {
        let mut changes = Vec::new();
        for (_, items, _) in &warnings {
            for item in items {
                item.merge(&mut changes);
            }
        }
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            seller,
            NOTICE,
            "share_daily",
            share,
            &format!("daily-change:{share}:{ts}"),
            json!({"role":"provider","shareId":share,"share":views::share_name(c,share)?,"changes":changes,
                "exitAtMs":warnings.iter().filter_map(|w| w.2).min(),"atMs":ts}),
            &time(ts)?,
        )?;
    }
    Ok(())
}

pub(crate) fn current_tx(c: &Connection, user: &str, p: &Value, ts: i64) -> Result<bool> {
    let Some(share) = p["shareId"].as_str() else {
        return Ok(false);
    };
    let live = live(c, share, ts)?;
    let answers = answered::changes(c, share, ts)?;
    let seller = p["role"] == "provider";
    let changes: Vec<Change> = decode(&p["changes"].to_string())?;
    if changes.is_empty() {
        return Ok(false);
    }
    let mut remaining = changes;
    for s in active(c, share, ts)? {
        if if seller {
            s.seller != user
        } else {
            s.buyer != user || p["subscriptionId"] != s.id || p["periodSeq"] != s.seq
        } {
            continue;
        }
        let mut state = stored(&s)?;
        observe(c, &s, &mut state, live.as_ref(), &answers, ts)?;
        remaining.retain(|d| {
            !state.visible(d, p["atMs"].as_i64().unwrap_or_default())
                || (!seller && !state.eligible(d.kind))
        });
    }
    Ok(remaining.is_empty())
}

pub(super) fn impact(c: &Connection, o: &Offer, ts: i64) -> Result<Value> {
    let mut changes = Vec::new();
    let (mut buyers, mut cost, mut first) = (0, 0, None::<i64>);
    for s in active(c, &o.share, ts)? {
        if s.offer != o.id || s.content_state.is_none() {
            continue;
        }
        let state = current(c, &s, ts)?;
        let affected = state.changes(false);
        if affected.is_empty() {
            continue;
        }
        for change in affected {
            change.merge(&mut changes);
        }
        let deadline = state.deadline(ts);
        first = first.into_iter().chain(deadline).min();
        buyers += 1;
        cost += settle::exit_cost(c, &s, deadline.unwrap_or(ts).max(ts))?;
    }
    Ok(if buyers > 0 {
        json!({"changes":changes,"buyers":buyers,"exitAtMs":first,"refundUnits":units(cost)})
    } else {
        Value::Null
    })
}
