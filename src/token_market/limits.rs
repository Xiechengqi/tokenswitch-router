//! Admission limits are per authenticated account, across all its Keys.
use super::*;
use hashlink::LinkedHashMap;
use std::{
    sync::{LazyLock, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub(super) const RATE: &str = "token_market_rate_limit";
pub(super) const PARALLEL: &str = "token_market_parallel_limit";
pub(super) const DROP: &str = "token_market_drop_limit";
const MAX_BUYERS: usize = 65_536;
const MAX_DELAY: Duration = Duration::from_secs(10);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BuyerLimits {
    per_minute: i64,
    parallel: i64,
    #[serde(skip)]
    normal: Pace,
    #[serde(skip)]
    restricted: Pace,
}

impl Default for BuyerLimits {
    fn default() -> Self {
        let read = |key: &str, default: i64| {
            std::env::var(key)
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(default)
        };
        Self {
            per_minute: read("TOKENSWITCH_TOKEN_MARKET_BUYER_RPM", 600).clamp(60, 6000),
            parallel: read("TOKENSWITCH_TOKEN_MARKET_BUYER_PARALLEL", 64).clamp(4, 512),
            normal: Pace::default(),
            restricted: Pace::default(),
        }
    }
}

#[derive(Default)]
struct Pace(Mutex<LinkedHashMap<String, Instant>>);

impl Pace {
    // GCRA. The stored time is when the whole burst has replenished.
    // Only an actual reservation advances it. Repeated refusals cannot
    // keep pushing the next available time into the future.
    fn reserve(&self, buyer: &str, rpm: i64, burst: u32, now: Instant) -> Duration {
        let interval = Duration::from_secs(60) / rpm as u32;
        let mut times = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while times.front().is_some_and(|(_, end)| *end <= now) {
            times.pop_front();
        }
        if let Some(end) = times.to_back(buyer) {
            let delay = end
                .saturating_duration_since(now)
                .saturating_sub(interval * (burst - 1));
            if delay <= MAX_DELAY {
                *end = (*end).max(now) + interval;
            }
            delay
        } else {
            if times.len() >= MAX_BUYERS {
                times.pop_front();
            }
            times.insert(buyer.to_owned(), now + interval);
            Duration::ZERO
        }
    }
}

fn refused(code: &'static str, message: String, retry: u64) -> AppError {
    AppError::Coded {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS,
        code,
        message,
        details: json!({"retryAfterSeconds":retry}),
    }
}

pub(super) fn too_fast(n: i64, s: u64, zh: bool) -> AppError {
    refused(
        RATE,
        if zh {
            format!("请求太快：每个账号每分钟最多 {n} 个。请 {s} 秒后再试。")
        } else {
            format!(
                "Too many requests: each account can send up to {n} per minute. Try again in {s} seconds."
            )
        },
        s,
    )
}

pub(super) fn too_many(n: i64, zh: bool) -> AppError {
    refused(
        PARALLEL,
        if zh {
            format!("同时进行的请求太多：每个账号最多 {n} 个。请等前面的请求结束后再试。")
        } else {
            format!(
                "Too many requests at once: each account can run up to {n}. Try again after one finishes."
            )
        },
        5,
    )
}

pub(super) fn dropped(d: i64, retry: u64, zh: bool) -> AppError {
    refused(
        DROP,
        if zh {
            format!(
                "24 小时内有 {d} 次回答到一半就断开，没有付费，暂时只能同时 1 个、每分钟 6 个请求。减少中途断开后会自动恢复。"
            )
        } else {
            format!(
                "{d} answers were cut off unpaid in the last 24 hours, so requests are limited to 1 at a time and 6 per minute for now. This lifts on its own once fewer are cut off."
            )
        },
        retry,
    )
}

impl BuyerLimits {
    // A delayed request gets one fixed turn. Its error is used only if the
    // wait cannot be accommodated (including shutdown or a full queue).
    pub(super) fn pace(
        &self,
        buyer: &str,
        drops: Option<i64>,
        zh: bool,
    ) -> Option<(Option<Instant>, AppError)> {
        let n = self.per_minute;
        let now = Instant::now();
        let delay = if drops.is_some() {
            self.restricted.reserve(buyer, 6, 1, now)
        } else {
            self.normal.reserve(buyer, n, 100, now)
        };
        if delay.is_zero() {
            return None;
        }
        let s = delay.as_secs() + u64::from(delay.subsec_nanos() > 0);
        let error = match drops {
            Some(d) => dropped(d, s, zh),
            None => too_fast(n, s, zh),
        };
        Some(((delay <= MAX_DELAY).then(|| now + delay), error))
    }

    pub(super) fn parallel_tx(
        &self,
        c: &Connection,
        buyer: &str,
        drops: Option<i64>,
        zh: bool,
    ) -> Result<()> {
        let active: i64 = c.query_row(
            "SELECT count(*) FROM token_market_orders INDEXED BY token_market_orders_active WHERE buyer=?1 AND settlement_seq IS NULL",
            params![buyer], |r| r.get(0)
        )?;
        let n = self.parallel;
        if let Some(d) = drops
            && active > 0
        {
            return Err(dropped(d, 5, zh));
        }
        if active >= n {
            return Err(too_many(n, zh));
        }
        Ok(())
    }
}

// Both refresh and invalidation run under the main connection lock. A
// rollback after invalidation merely costs the next request a fresh read.
type DropHistory = LinkedHashMap<String, (i64, Option<i64>)>;
static HISTORY: LazyLock<Mutex<DropHistory>> = LazyLock::new(Mutex::default);

pub(super) fn invalidate(buyer: &str) {
    HISTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(buyer);
}

pub(super) fn restriction_tx(c: &Connection, buyer: &str, ts: i64) -> Result<Option<i64>> {
    if let Some(&(at, drops)) = HISTORY.lock().unwrap_or_else(|e| e.into_inner()).get(buyer)
        && (0..60_000).contains(&(ts - at))
    {
        return Ok(drops);
    }
    let (drops, outputs): (i64, i64) = c.query_row(
        "SELECT count(*) FILTER (WHERE o.status='interrupted' AND o.paid_units=0
            AND o.reason IN ('downstream_closed','downstream_stalled')), count(*)
         FROM token_market_orders o JOIN token_market_attempts a ON a.id=o.attempt_id
         WHERE o.buyer=?1 AND o.started_ms>?2 AND a.output_ms IS NOT NULL",
        params![buyer, ts - demand::DAY_MS],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let result = (drops >= 10 && drops * 5 >= outputs).then_some(drops);
    let mut history = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    history.insert(buyer.to_owned(), (ts, result));
    if history.len() > MAX_BUYERS {
        history.pop_front();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_hundred_now_then_one_every_tenth_of_a_second_up_to_ten_seconds() {
        let limits = BuyerLimits::default();
        assert_eq!(json!(limits), json!({"perMinute":600,"parallel":64}));
        let now = Instant::now();
        for _ in 0..100 {
            assert!(limits.pace("a", None, false).is_none());
        }
        for i in 1..=100 {
            let (at, _) = limits.pace("a", None, false).unwrap();
            assert_eq!(at, Some(now + Duration::from_millis(i * 100)));
        }
        for _ in 0..2 {
            let (at, error) = limits.pace("a", None, false).unwrap();
            assert!(at.is_none());
            assert!(
                matches!(error, AppError::Coded { code: RATE, details, .. } if details["retryAfterSeconds"] == 11)
            );
        }
        assert!(limits.pace("b", None, false).is_none());
        tokio::time::advance(Duration::from_millis(100)).await;
        let (at, _) = limits.pace("a", None, false).unwrap();
        assert_eq!(at, Some(Instant::now() + MAX_DELAY));
        tokio::time::advance(Duration::from_secs(20)).await;
        assert!(limits.pace("c", None, false).is_none());
        assert_eq!(limits.normal.0.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_reduced_rate_turn_survives_a_cancelled_wait() {
        use futures_util::FutureExt;
        let limits = BuyerLimits::default();
        let q = queue::Queue::default();
        let stop = tokio_util::sync::CancellationToken::new();
        let next = || limits.pace("slow", Some(12), false);
        assert!(next().is_none());
        let (at, _) = next().unwrap();
        let at = at.unwrap();
        assert_eq!(at, Instant::now() + MAX_DELAY);
        let aborted = async {
            let slot = q
                .join_body(&stop, "slow", queue::Capacity::Pace(at), 90_000, 32 << 20)
                .unwrap();
            slot.wait().await
        };
        assert_eq!(aborted.now_or_never(), None);
        assert!(q.hold("slow", 32 << 20).is_some());
        let (at, error) = next().unwrap();
        assert!(at.is_none());
        assert!(
            matches!(error, AppError::Coded { code: DROP, details, .. } if details["retryAfterSeconds"] == 20)
        );
        tokio::time::advance(MAX_DELAY).await;
        let (at, _) = next().unwrap();
        let slot = q
            .join(&stop, "slow", queue::Capacity::Pace(at.unwrap()), 90_000)
            .unwrap();
        let start = Instant::now();
        assert!(slot.wait().await);
        assert_eq!(start.elapsed(), MAX_DELAY);
    }

    #[test]
    fn only_orders_with_output_started_in_the_window_count_and_the_cache_expires() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE token_market_orders(buyer,started_ms,attempt_id,status,reason,paid_units,requested_model TEXT);
             CREATE TABLE token_market_attempts(id PRIMARY KEY,output_ms);
             WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<240)
             INSERT INTO token_market_attempts SELECT i, CASE WHEN i<=40 THEN 1 END FROM n;
             INSERT INTO token_market_orders
             SELECT 'drop-ratio',60001,id,'interrupted',
                    CASE WHEN id<=10 THEN 'downstream_closed' WHEN id<=40 THEN 'explicit_stop'
                         ELSE 'downstream_stalled' END,0,NULL FROM token_market_attempts;
             INSERT INTO token_market_orders VALUES ('drop-ratio',0,2,'interrupted','downstream_closed',0,NULL);"
        ).unwrap();
        let read = |ms| restriction_tx(&c, "drop-ratio", demand::DAY_MS + ms).unwrap();
        assert_eq!(read(0), Some(10)); // 10 / 40, excluding the boundary and rows without output
        c.execute(
            "UPDATE token_market_orders SET reason='completed' WHERE attempt_id>40",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE token_market_attempts SET output_ms=1 WHERE id<=200",
            [],
        )
        .unwrap();
        assert_eq!(read(59_999), Some(10));
        assert_eq!(read(60_000), None); // 10 / 200
    }
}
