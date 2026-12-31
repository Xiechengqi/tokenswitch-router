//! What an upstream account leaves unused, for its owner only. A suggestion:
//! nothing is listed, limited or refused by it.
use super::*;
use crate::subscription_usage::{Book, DAYS_KEPT};
use std::collections::{HashMap, HashSet};

/// Fewer complete days say too little about how much the owner needs.
const LEAST_DAYS: i64 = 3;
/// Share of the unused quota that is suggested, in percent.
const SUGGESTED_PERCENT: i64 = 80;
const SUGGESTED_STEP_USD: i64 = 3 * STEP_USD;
const MICROS: i128 = 1_000_000;

/// The account of Share `s`, as in `load`.
const KEY: &str = "CASE WHEN s.capacity_pool_id!='' THEN 'pool:'||s.capacity_pool_id
    ELSE 'share:'||s.share_id END";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Spare {
    pub capacity_daily_usd: i64,
    /// What the owner uses a day. Buyers' use belongs to the next figure.
    pub used_daily_usd: i64,
    /// Sold, or on offer, on any Share of the account.
    pub committed_daily_usd: i64,
    pub spare_daily_usd: i64,
    /// Zero when there is too little to sell.
    pub suggest_daily_usd: i64,
    pub days: i64,
    /// Something was used that has no price: less may be left than it says.
    pub partial: bool,
}

/// One upstream account with every Share its owner has on it.
#[derive(Default)]
pub(super) struct Account {
    pub shares: Vec<String>,
    pub listed: bool,
    pub spare: Option<Spare>,
    since: Option<i64>,
}

/// The owner's accounts, in the order of their first Share.
pub(super) fn accounts(
    c: &Connection,
    seller: &orders::Buyer,
    book: &Book,
    policy: &Policy,
    ts: i64,
) -> Result<Vec<Account>> {
    // `shares` is scanned by owner once, like the seller's page does.
    let owned = rows(
        c,
        &format!(
            "SELECT s.share_id,{KEY},s.created_at,
                EXISTS(SELECT 1 FROM share_daily_offers o WHERE o.share_id=s.share_id AND o.status!='closed'),s.installation_id
             FROM shares s WHERE lower(s.owner_email)=lower(?1) ORDER BY s.subdomain"
        ),
        params![seller.email],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, String>(4)?,
            ))
        },
    )?;
    let mut index = HashMap::new();
    let mut found: Vec<(String, Account)> = Vec::new();
    c.page_keys(By::Share, owned.iter().map(|r| r.0.as_str()));
    c.page_keys(By::Client, owned.iter().map(|r| r.4.as_str()));
    for (share, key, created, listed, _) in owned {
        let at = *index.entry(key.clone()).or_insert_with(|| {
            found.push((key, Account::default()));
            found.len() - 1
        });
        let account = &mut found[at].1;
        let created = DateTime::parse_from_rfc3339(&created).map_or(ts, |at| at.timestamp_millis());
        account.since = Some(account.since.map_or(created, |known| known.min(created)));
        account.shares.push(share);
        account.listed |= listed;
    }
    // Before the first count is through, every account looks unused.
    if let Some(counted) = book.first_full_day()
        && !found.is_empty()
    {
        let sales = load::Snapshot::read(c, &seller.id, None, ts)?;
        let occupied: HashSet<String> = rows(
            c,
            &format!(
                "SELECT {KEY} FROM ({}) w JOIN shares s ON s.share_id=w.share_id",
                whole::OCCUPIED
            ),
            [],
            |r| r.get(0),
        )?
        .into_iter()
        .collect();
        for (key, account) in &mut found {
            account.spare = read(c, account, counted, sales.promised(key), book, ts)?.map(|s| {
                let spare = if occupied.contains(key) {
                    0
                } else {
                    s.spare_daily_usd
                };
                Spare {
                    spare_daily_usd: spare,
                    suggest_daily_usd: suggest(spare, policy.min_daily_usd),
                    ..s
                }
            });
        }
    }
    Ok(found.into_iter().map(|(_, account)| account).collect())
}

fn read(
    c: &Connection,
    account: &Account,
    counted: i64,
    (committed, bought): (i64, [Option<i128>; DAYS_KEPT as usize]),
    book: &Book,
    ts: i64,
) -> Result<Option<Spare>> {
    let today = day_of(ts);
    let start = today - DAYS_KEPT;
    // The day the first Share was created is not a complete one.
    let created = account.since.unwrap_or(ts);
    let first = start.max(counted).max(day_of(created + DAY_MS - 1));
    let days = today - first;
    if days < LEAST_DAYS {
        return Ok(None);
    }
    // One account behind several Shares: the lowest reading, never the sum.
    let mut capacity: Option<i64> = None;
    for share in &account.shares {
        if let Some(daily) = usage::capacity(c, share, ts)?["dailyUsd"].as_i64() {
            capacity = Some(capacity.map_or(daily, |known| known.min(daily)));
        }
    }
    let Some(capacity) = capacity else {
        return Ok(None);
    };
    let mut own = 0i128;
    let mut partial = false;
    for day in first..today {
        let mut used = 0i128;
        for share in &account.shares {
            let (micros, unclear) = book.on_day(share, day);
            used = used.saturating_add(micros);
            partial |= unclear;
        }
        // What buyers used is part of what they were promised and must not
        // count twice. When a statement is missing nobody can tell the two
        // apart: then all of the promise is taken as used, so the account
        // needs the larger of its total use and the promise.
        let buyers = bought[(day - start) as usize]
            .map_or(i128::from(committed) * MICROS, |picos| picos / MICROS);
        own = own.saturating_add((used - buyers).max(0));
    }
    let used = i64::try_from((own / i128::from(days) + MICROS / 2) / MICROS).unwrap_or(i64::MAX);
    let left = capacity.saturating_sub(used).saturating_sub(committed);
    Ok(Some(Spare {
        capacity_daily_usd: capacity,
        used_daily_usd: used,
        committed_daily_usd: committed,
        spare_daily_usd: left.max(0),
        suggest_daily_usd: 0,
        days,
        partial,
    }))
}

pub(super) fn suggest(spare: i64, min: i64) -> i64 {
    let usd = (spare.saturating_mul(SUGGESTED_PERCENT) / 100).min(offers::MAX_TOTAL_USD)
        / SUGGESTED_STEP_USD
        * SUGGESTED_STEP_USD;
    if usd < min { 0 } else { usd }
}
