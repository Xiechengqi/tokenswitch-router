//! Seven days of buyer requests. Only summaries survive a page read.
use super::*;
use crate::share_market::{PerformanceSample, median};
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Speed {
    model: Option<String>,
    first_ms_p50: Option<f64>,
    tokens_per_sec_p50: Option<f64>,
    success_milli: Option<usize>,
    samples: usize,
    timing_samples: usize,
    slow: bool,
}

#[derive(Clone, Serialize)]
pub(super) struct Failure {
    code: &'static str,
    count: usize,
}

#[derive(Clone, Default)]
pub(super) struct Summary {
    pub speed: Option<Speed>,
    pub failures: Vec<Failure>,
    pub own_limits: usize,
}

#[derive(Default)]
struct Model {
    requests: usize,
    first: Vec<f64>,
    rates: Vec<f64>,
}

fn summarize(logs: Vec<(String, PerformanceSample)>, counts: service_counts::Counts) -> Summary {
    let mut models = BTreeMap::<String, Model>::new();
    for (model, log) in logs {
        if !model.is_empty() && log.model_sample() {
            let group = models.entry(model).or_default();
            group.requests += 1;
            if let Some((first, rate)) = log.timing() {
                group.first.push(first);
                group.rates.extend(rate);
            }
        }
    }
    let samples = counts.samples();
    let success_milli = (samples >= 20).then(|| counts.served * 1000 / samples);
    let mut speed = Speed {
        model: None,
        first_ms_p50: None,
        tokens_per_sec_p50: None,
        success_milli,
        samples,
        timing_samples: 0,
        slow: false,
    };
    if let Some((model, mut group)) = models.into_iter().max_by_key(|(_, g)| g.requests)
        && group.first.len() >= 5
    {
        speed.model = Some(model);
        speed.timing_samples = group.first.len();
        speed.first_ms_p50 = median(&mut group.first);
        if group.rates.len() >= 5 {
            speed.tokens_per_sec_p50 = median(&mut group.rates);
        }
    }
    let failures = [("429", counts.limited), ("5xx", counts.failed)]
        .into_iter()
        .filter(|&(_, count)| count > 0 && success_milli.is_some_and(|n| n < 950))
        .map(|(code, count)| Failure { code, count })
        .collect();
    Summary {
        speed: (success_milli.is_some() || speed.first_ms_p50.is_some()).then_some(speed),
        failures,
        own_limits: counts.skipped,
    }
}

// One indexed, bounded range per Share. Keep the inner LIMIT before *all*
// eligibility filters, including the email match. The outer limit is per Share.
// Each JSON pair holds the actual model and the fields of PerformanceSample.
pub(super) const RECENT: &str = "
SELECT q.key, (
    SELECT json_group_array(json_array(coalesce(nullif(trim(actual_model),''),trim(model)),
        json_array(status_code,latency_ms,first_token_ms,output_tokens,usage_state,is_streaming,coalesce(stream_status,''))))
    FROM (
        SELECT * FROM (
            SELECT actual_model,model,status_code,latency_ms,first_token_ms,output_tokens,
                   usage_state,is_streaming,stream_status,is_health_check,request_kind,user_email
            FROM share_request_logs INDEXED BY idx_share_request_logs_share_id
            WHERE share_id=q.key AND created_at BETWEEN ?2 AND ?3
            ORDER BY created_at DESC LIMIT 400
        )
        WHERE is_health_check=0 AND request_kind='text'
          AND (nullif(trim(user_email),'')=q.value COLLATE NOCASE)=?4
        LIMIT 200
    )
) FROM json_each(?1) q";

pub(super) type Book = HashMap<String, Summary>;

// The list and its per-card detail requests share this minute. Public entries
// are keyed by offer ID. Each private entry belongs to just one subscription.
type Cache = LazyLock<Mutex<HashMap<String, (i64, Summary)>>>;
static PUBLIC: Cache = LazyLock::new(Default::default);
static PERSONAL: Cache = LazyLock::new(Default::default);

fn batch<'a>(
    c: &Connection,
    items: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
    personal: bool,
    ts: i64,
) -> Result<Book> {
    let mut book = Book::new();
    let source = if personal { &PERSONAL } else { &PUBLIC };
    let mut cache = source.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, (at, _)| (0..MINUTE_MS).contains(&(ts - *at)));
    let mut missing = Vec::new();
    let mut shares = HashMap::new();
    for (id, share, email) in items {
        if let Some((_, summary)) = cache.get(id) {
            book.insert(id.to_owned(), summary.clone());
        } else {
            missing.push((id, share));
            shares.insert(share, email);
        }
    }
    if missing.is_empty() {
        return Ok(book);
    }
    drop(cache);
    let shares = json!(shares).to_string();
    let mut counts = service_counts::batch(c, &shares, personal, ts, WEEK_MS)?;
    let raw = rows(
        c,
        RECENT,
        params![shares, (ts - WEEK_MS) / 1000, ts / 1000, personal],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    let mut results = Book::new();
    for (share, logs) in raw {
        let logs = serde_json::from_str(&logs).map_err(|e| AppError::Internal(e.to_string()))?;
        let totals = counts.remove(&share).unwrap_or_default();
        results.insert(share, summarize(logs, totals));
    }
    let mut cache = source.lock().unwrap_or_else(|e| e.into_inner());
    for (id, share) in missing {
        let summary = &results[share];
        cache.insert(id.to_owned(), (ts, summary.clone()));
        book.insert(id.to_owned(), summary.clone());
    }
    Ok(book)
}

pub(super) fn mine(c: &Connection, subs: &[Sub], ts: i64) -> Result<Book> {
    batch(
        c,
        subs.iter()
            .map(|s| (s.id.as_str(), s.share.as_str(), s.email.as_str())),
        true,
        ts,
    )
}

pub(super) fn selling(c: &Connection, offers: &[Offer], policy: &Policy, ts: i64) -> Result<Book> {
    let mut listings = views::active(c, policy)?;
    views::prepare_offers(c, &listings);
    listings.extend(offers.iter().filter(|o| o.status == "paused").cloned());
    market(c, &listings, ts)
}

pub(super) fn market(c: &Connection, offers: &[Offer], ts: i64) -> Result<Book> {
    let mut book = batch(
        c,
        offers
            .iter()
            .map(|o| (o.id.as_str(), o.share.as_str(), o.seller_email.as_str())),
        false,
        ts,
    )?;
    // Compare the same inventory for everyone, before any shop filters.
    let mut peers = HashMap::<String, HashMap<&str, Vec<f64>>>::new();
    for o in offers.iter().filter(|o| o.status == "active") {
        if let Some(Speed {
            model: Some(model),
            first_ms_p50: Some(ms),
            ..
        }) = &book[&o.id].speed
        {
            peers
                .entry(model.clone())
                .or_default()
                .entry(&o.seller)
                .or_default()
                .push(*ms);
        }
    }
    for o in offers {
        if let Some(Speed {
            model: Some(model),
            first_ms_p50: Some(ms),
            slow,
            ..
        }) = book.get_mut(&o.id).and_then(|row| row.speed.as_mut())
            && let Some(sellers) = peers.get(model)
            && sellers.len() - usize::from(sellers.contains_key(o.seller.as_str())) >= 3
        {
            let mut times = Vec::new();
            for (&seller, first) in sellers {
                if seller != o.seller {
                    times.extend_from_slice(first);
                }
            }
            *slow = median(&mut times).is_some_and(|p50| *ms >= 2.0 * p50);
        }
    }
    Ok(book)
}
