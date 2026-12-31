//! Request logs added up per hour, and the two rolling windows built on them.
//!
//! Summing 30 days of logs takes seconds, so nothing is summed on a page
//! load. Triggers mark every hour whose logs changed; this worker adds just
//! those hours up again. The rows outlive the logs they came from.
use super::*;
use crate::model_pricing::{ContextTier, ServiceTier, TokenSplit, price_usage_in_tier};
use crate::store::{AppStore, share_value_quotas::owner_prices::PriceBook};
use std::collections::HashSet;

/// Hours per lock, so that a first backfill never holds up other work.
const BATCH: usize = 64;
/// Two spare days: a row never disappears while a window still needs it.
const KEEP_DAYS: i64 = 32;

pub(crate) fn hour_of(unix: i64) -> i64 {
    unix - unix.rem_euclid(HOUR)
}

fn window_start(now: i64, days: i64) -> i64 {
    hour_of(now - days * DAY)
}

/// The price in force that hour. A model priced only later uses its first
/// known price: a new model's early hours are worth something, not nothing.
pub(crate) fn price_for<'a>(
    book: &'a PriceBook,
    supplier: Option<&str>,
    model: &str,
    hour: i64,
    now: i64,
) -> Option<&'a crate::model_pricing::ModelPrice> {
    if model.is_empty() {
        return None;
    }
    book.for_supplier(supplier, model, (hour + HOUR - 1).min(now))
        .or_else(|| book.for_supplier(supplier, model, now))
}

#[derive(Default)]
struct Tokens {
    supplier: Option<String>,
    split: TokenSplit,
    unattributed: u64,
    unmetered: u64,
}

/// Adds one hour of one Share up again. Returns false when it was left alone.
fn count_hour(
    c: &Connection,
    book: &PriceBook,
    share: &str,
    hour: i64,
    now: i64,
    logs_from: i64,
) -> Result<bool> {
    // Some of these logs are gone already. What was counted while they were
    // complete is right; counting the rest again would shrink it.
    if hour < logs_from
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM share_usage_hours WHERE share_id=?1 AND hour=?2)",
            params![share, hour],
            |r| r.get(0),
        )?
    {
        return Ok(false);
    }
    let mut groups = BTreeMap::<(String, String, String, &'static str), Tokens>::new();
    let mut logs = c.prepare(
        concat!("SELECT provider_id,
                lower(COALESCE(NULLIF(trim(actual_model),''),NULLIF(trim(model),''),'')),
                ", crate::model_pricing::service_tier_sql!("l"), ",
                input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,
                COALESCE(cache_creation_5m_tokens,0),COALESCE(cache_creation_1h_tokens,0),
                COALESCE(quota_tokens,0),request_kind IN ('image','video') AND status_code<400,price_supplier,app_type
         FROM share_request_logs l
         WHERE share_id=?1 AND created_at>=?2 AND created_at<?2+3600 AND is_health_check=0"),
    )?;
    let rows = logs.query_map(params![share, hour], |r| {
        let n = |i: usize| -> crate::db::Result<u64> {
            Ok(u64::try_from(r.get::<_, i64>(i)?).unwrap_or(0))
        };
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            TokenSplit {
                input: n(3)?,
                output: n(4)?,
                cache_read: n(5)?,
                cache_write: n(6)?,
                write_short: n(7)?,
                write_long: n(8)?,
            },
            n(9)?,
            r.get::<_, bool>(10)?,
            r.get::<_, Option<String>>(11)?,
            r.get::<_, String>(12)?,
        ))
    })?;
    let bindings = crate::supplier_prices::Bindings::share(c, share)?;
    for row in rows {
        let (provider, model, tier, split, quota, media, stored, app) = row?;
        let supplier = stored.or_else(|| bindings.get(&app).map(str::to_string));
        let empty = split.is_empty();
        if empty && quota == 0 && !media {
            continue;
        }
        let context = match price_for(book, supplier.as_deref(), &model, hour, now) {
            None => "unpriced",
            Some(price)
                if price.is_long_context(split.input + split.cache_read + split.cache_write) =>
            {
                "long"
            }
            Some(_) => "base",
        };
        let sum = groups.entry((provider, model, tier, context)).or_default();
        sum.supplier = supplier;
        sum.split.input += split.input;
        sum.split.output += split.output;
        sum.split.cache_read += split.cache_read;
        sum.split.cache_write += split.cache_write;
        sum.split.write_short += split.write_short;
        sum.split.write_long += split.write_long;
        if empty {
            sum.unattributed += quota;
            sum.unmetered += u64::from(quota == 0);
        }
    }
    drop(logs);
    c.execute(
        "DELETE FROM share_usage_hours WHERE share_id=?1 AND hour=?2",
        params![share, hour],
    )?;
    let n = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    for ((provider, model, tier, context), sum) in groups {
        c.execute(
            "INSERT INTO share_usage_hours VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
            params![
                share,
                hour,
                provider,
                model,
                tier,
                context,
                n(sum.split.input),
                n(sum.split.output),
                n(sum.split.cache_read),
                n(sum.split.cache_write),
                n(sum.split.write_short),
                n(sum.split.write_long),
                n(sum.unattributed),
                n(sum.unmetered),sum.supplier
            ],
        )?;
    }
    Ok(true)
}

/// Both windows of one Share, by the Provider that served the requests.
fn windows(c: &Connection, book: &PriceBook, share: &str, now: i64) -> Result<ShareSpend> {
    let mut out = ShareSpend {
        as_of: now,
        ..Default::default()
    };
    let starts = WINDOWS.map(|days| window_start(now, days));
    let first_day = now.div_euclid(DAY) - DAYS_KEPT;
    let mut rows = c.prepare(
        "SELECT hour,provider_id,model_key,service_tier,context_tier,input_tokens,output_tokens,cache_read_tokens,
                cache_write_tokens,write_short_tokens,write_long_tokens,unattributed_tokens,unmetered_requests,price_supplier
         FROM share_usage_hours WHERE share_id=?1 AND hour>=?2",
    )?;
    let rows = rows.query_map(params![share, starts[1]], |r| {
        let n = |i: usize| -> crate::db::Result<u64> {
            Ok(u64::try_from(r.get::<_, i64>(i)?).unwrap_or(0))
        };
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            TokenSplit {
                input: n(5)?,
                output: n(6)?,
                cache_read: n(7)?,
                cache_write: n(8)?,
                write_short: n(9)?,
                write_long: n(10)?,
            },
            n(11)? + n(12)?,
            r.get::<_, Option<String>>(13)?,
        ))
    })?;
    for row in rows {
        let (hour, provider, model, tier, context, split, uncounted, supplier) = row?;
        let price = price_for(book, supplier.as_deref(), &model, hour, now);
        let priced = price.and_then(|price| {
            let context = if context == "long" {
                ContextTier::Long
            } else {
                ContextTier::Base
            };
            let tier = ServiceTier::parse(&tier).unwrap_or(ServiceTier::Standard);
            Some(price_usage_in_tier(price, tier, context, &split)?.total_micros)
        });
        // The logs were gone before the price arrived, so nobody can tell
        // which of these requests cost the long-context rate.
        let unclear =
            context == "unpriced" && price.is_some_and(|p| p.long_context_threshold.is_some());
        let day = hour.div_euclid(DAY);
        let spend = out.providers.entry(provider).or_default();
        let kept = (day >= first_day).then(|| out.days.entry(day).or_default());
        for window in spend
            .iter_mut()
            .zip(starts)
            .filter_map(|(window, start)| (hour >= start).then_some(window))
            .chain(kept)
        {
            match priced {
                Some(micros) => window.micros = window.micros.saturating_add(micros),
                None if !split.is_empty() => {
                    window.partial = true;
                    if !model.is_empty() {
                        window.unpriced.insert(model.clone());
                    }
                }
                None => {}
            }
            window.partial |= uncounted > 0 || unclear;
        }
    }
    Ok(out)
}

/// Runs once a minute; everything it knows between runs fits in here.
#[derive(Default)]
pub(crate) struct Worker {
    hour: i64,
    prices: (String, i64),
}

impl Worker {
    pub(crate) async fn run(&mut self, store: &AppStore, retention_days: u32) -> Result<()> {
        self.run_at(store, retention_days, Utc::now().timestamp())
            .await
    }

    pub(super) async fn run_at(
        &mut self,
        store: &AppStore,
        retention_days: u32,
        now: i64,
    ) -> Result<()> {
        // The first hour whose logs are complete.
        let logs_from = hour_of(now - i64::from(retention_days) * DAY + HOUR - 1);
        let mut books = HashMap::<String, PriceBook>::new();
        let owner_prices: i64 = {
            let c = store.conn.lock().await;
            c.execute(
                "INSERT INTO share_usage_coverage(id,since) SELECT 1,?1
                 WHERE NOT EXISTS (SELECT 1 FROM share_usage_coverage)",
                params![logs_from],
            )?;
            // Older rollups may have recorded the requested tier after a
            // downgrade. Only complete hours can safely be counted again.
            if self.hour == 0 {
                c.execute(
                    "INSERT OR IGNORE INTO share_usage_dirty_hours(share_id,hour)
                     SELECT share_id,hour FROM share_usage_hours
                     WHERE hour>=?1 AND service_tier!='standard'",
                    params![logs_from],
                )?;
            }
            c.query_row(
                "SELECT COALESCE(max(id),0) FROM share_value_owner_model_price_history",
                [],
                |r| r.get(0),
            )?
        };
        let prices = (store.pricing_catalog().revision().to_string(), owner_prices);
        let all = self.hour != hour_of(now) || self.prices != prices;
        if all {
            expire(&*store.conn.lock().await, now)?;
            self.revisit_unpriced(store, &mut books, now, logs_from)
                .await?;
        }
        let mut changed = HashSet::new();
        loop {
            let marks = marks(&*store.conn.lock().await)?;
            for (_, _, installation) in &marks {
                if let Some(id) = installation
                    && !books.contains_key(id)
                {
                    books.insert(id.clone(), store.price_book(id).await?);
                }
            }
            let more = marks.len() == BATCH;
            let c = store.conn.lock().await;
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (share, hour, installation) in marks {
                if let Some(book) = installation.and_then(|id| books.get(&id))
                    && count_hour(&tx, book, &share, hour, now, logs_from)?
                {
                    changed.insert(share.clone());
                }
                tx.execute(
                    "DELETE FROM share_usage_dirty_hours WHERE share_id=?1 AND hour=?2",
                    params![share, hour],
                )?;
            }
            tx.commit()?;
            drop(c);
            if !more {
                break;
            }
            tokio::task::yield_now().await;
        }
        self.publish(store, &mut books, all, changed, now).await?;
        // Only now: a failed run starts over completely.
        self.hour = hour_of(now);
        self.prices = prices;
        Ok(())
    }

    /// Hours counted before their model had a price, once it has one.
    async fn revisit_unpriced(
        &self,
        store: &AppStore,
        books: &mut HashMap<String, PriceBook>,
        now: i64,
        logs_from: i64,
    ) -> Result<()> {
        let waiting: Vec<(String, String, Option<String>)> = {
            let c = store.conn.lock().await;
            let mut q = c.prepare(
                "SELECT DISTINCT s.installation_id,h.model_key,h.price_supplier FROM share_usage_hours h JOIN shares s USING(share_id)
                 WHERE h.context_tier='unpriced' AND h.model_key!='' AND h.hour>=?1",
            )?;
            let rows = q.query_map(params![logs_from], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            rows.collect::<crate::db::Result<_>>()?
        };
        for (installation, model, supplier) in waiting {
            if !books.contains_key(&installation) {
                books.insert(installation.clone(), store.price_book(&installation).await?);
            }
            if price_for(&books[&installation], supplier.as_deref(), &model, now, now).is_none() {
                continue;
            }
            store.conn.lock().await.execute(
                "INSERT OR IGNORE INTO share_usage_dirty_hours(share_id,hour)
                 SELECT DISTINCT h.share_id,h.hour FROM share_usage_hours h JOIN shares s USING(share_id)
                 WHERE h.context_tier='unpriced' AND h.model_key=?1 AND h.hour>=?2 AND s.installation_id=?3",
                params![model, logs_from, installation],
            )?;
        }
        Ok(())
    }

    async fn publish(
        &self,
        store: &AppStore,
        books: &mut HashMap<String, PriceBook>,
        all: bool,
        changed: HashSet<String>,
        now: i64,
    ) -> Result<()> {
        let (shares, budgets, since) = {
            let c = store.conn.lock().await;
            let mut q = c.prepare(
                "SELECT share_id,installation_id FROM shares s
                 WHERE EXISTS (SELECT 1 FROM share_usage_hours h WHERE h.share_id=s.share_id)",
            )?;
            let shares: Vec<(String, String)> = q
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<crate::db::Result<_>>()?;
            let since = c.query_row("SELECT since FROM share_usage_coverage", [], |r| r.get(0))?;
            (shares, budgets::all(&c)?, since)
        };
        let before = store.subscription_usage.shares();
        let mut next = HashMap::with_capacity(shares.len());
        for (share, installation) in shares {
            if !all
                && !changed.contains(&share)
                && let Some(known) = before.get(&share)
            {
                next.insert(share, known.clone());
                continue;
            }
            if !books.contains_key(&installation) {
                books.insert(installation.clone(), store.price_book(&installation).await?);
            }
            let spend = windows(
                &*store.conn.lock().await,
                &books[&installation],
                &share,
                now,
            )?;
            next.insert(share, Arc::new(spend));
        }
        store.subscription_usage.publish(next, budgets, since);
        Ok(())
    }
}

fn marks(c: &Connection) -> Result<Vec<(String, i64, Option<String>)>> {
    let mut q = c.prepare(
        "SELECT d.share_id,d.hour,s.installation_id FROM share_usage_dirty_hours d
         LEFT JOIN shares s ON s.share_id=d.share_id LIMIT ?1",
    )?;
    let rows = q.query_map(params![BATCH as i64], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows.collect::<crate::db::Result<_>>()?)
}

fn expire(c: &Connection, now: i64) -> Result<()> {
    for table in ["share_usage_hours", "share_usage_dirty_hours"] {
        c.execute(
            &format!("DELETE FROM {table} WHERE hour<?1"),
            params![hour_of(now - KEEP_DAYS * DAY)],
        )?;
    }
    Ok(())
}
