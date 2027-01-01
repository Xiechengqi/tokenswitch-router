use super::{
    AppError, Connection, Duration, Instant, MetricsRegistry, Value, known_tool, params, timeout,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const READ_LIMIT: Duration = Duration::from_secs(2);
const DAY_MS: i64 = 86_400_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestQuery {
    range: String,
    tool: Option<String>,
    trouble: Option<String>,
    before: Option<String>,
    limit: Option<u16>,
}

struct Filter {
    start: i64,
    tool: Option<String>,
    trouble: bool,
    before: Option<(i64, i64)>,
    limit: usize,
}

fn cursor(s: &str) -> Option<(i64, i64)> {
    let (ms, seq) = s.split_once(':')?;
    if !ms.bytes().chain(seq.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pair = (ms.parse().ok()?, seq.parse().ok()?);
    (pair.1 > 0).then_some(pair)
}

impl RequestQuery {
    fn filter(self, now: i64) -> Result<Filter, AppError> {
        let invalid = || AppError::BadRequest("invalid gateway request filter".into());
        let days = match self.range.as_str() {
            "24h" => 1,
            "7d" => 7,
            _ => return Err(invalid()),
        };
        let limit = self.limit.unwrap_or(50);
        if !(1..=100).contains(&limit)
            || self
                .tool
                .as_deref()
                .is_some_and(|key| key != "unknown" && known_tool(key).is_none())
            || self.trouble.as_deref().is_some_and(|s| s != "1")
        {
            return Err(invalid());
        }
        Ok(Filter {
            start: now - days * DAY_MS,
            tool: self.tool,
            trouble: self.trouble.is_some(),
            before: self
                .before
                .as_deref()
                .map(|s| cursor(s).ok_or_else(invalid))
                .transpose()?,
            limit: usize::from(limit),
        })
    }
}

#[derive(Default, Serialize)]
struct Summary {
    total: i64,
    ended: i64,
    succeeded: i64,
    switched: i64,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Page {
    available: bool,
    events: Vec<Value>,
    next: Option<String>,
    oldest_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<Summary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<HashMap<String, i64>>,
}

fn read(c: &mut Connection, user: &str, f: Filter) -> rusqlite::Result<Page> {
    let tx = c.transaction()?;
    let oldest: Option<i64> = tx.query_row(
        "SELECT min(started_ms) FROM gateway_requests WHERE user_id=?1",
        [user],
        |r| r.get(0),
    )?;
    let mut page = Page {
        available: true,
        oldest_at: oldest.and_then(DateTime::from_timestamp_millis),
        ..Default::default()
    };
    if f.before.is_none() {
        let mut tools = tx.prepare(
            "SELECT tool,count(*) FROM gateway_requests
             WHERE user_id=?1 AND started_ms>=?2 GROUP BY tool",
        )?;
        page.tools = Some(
            tools
                .query_map(params![user, f.start], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?,
        );
        page.summary = Some(tx.query_row(
            "SELECT count(*),count(*) FILTER (WHERE outcome>0),count(*) FILTER (WHERE outcome=1),
                    coalesce(sum(switched),0) FROM gateway_requests
             WHERE user_id=?1 AND started_ms>=?2 AND (?3 IS NULL OR tool=?3) AND trouble>=?4",
            params![user, f.start, f.tool, f.trouble],
            |r| {
                Ok(Summary {
                    total: r.get(0)?,
                    ended: r.get(1)?,
                    succeeded: r.get(2)?,
                    switched: r.get(3)?,
                })
            },
        )?);
    }
    let (ms, seq) = f.before.unwrap_or((i64::MAX, i64::MAX));
    let mut stmt = tx.prepare(
        "SELECT started_ms,seq,event FROM gateway_requests
         WHERE user_id=?1 AND started_ms>=?2 AND (?3 IS NULL OR tool=?3) AND trouble>=?4
           AND (started_ms,seq)<(?5,?6) ORDER BY started_ms DESC,seq DESC LIMIT ?7",
    )?;
    let mut rows = stmt.query(params![
        user,
        f.start,
        f.tool,
        f.trouble,
        ms,
        seq,
        f.limit + 1
    ])?;
    let mut last = (0, 0);
    while let Some(row) = rows.next()? {
        if page.events.len() == f.limit {
            page.next = Some(format!("{}:{}", last.0, last.1));
            break;
        }
        last = (row.get::<_, i64>(0)?, row.get::<_, i64>(1)?);
        let mut event: Value = serde_json::from_str(&row.get::<_, String>(2)?)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let object = event.as_object_mut().ok_or(rusqlite::Error::InvalidQuery)?;
        object.insert("sequence".into(), format!("h{}", last.1).into());
        page.events.push(event);
    }
    Ok(page)
}

impl MetricsRegistry {
    pub(crate) async fn gateway_requests(
        &self,
        user: String,
        query: RequestQuery,
    ) -> Result<Page, AppError> {
        let filter = query.filter(Utc::now().timestamp_millis())?;
        if !self.enabled {
            return Ok(Page::default());
        }
        // Bound even waiting for open() or a blocking thread. A late task must
        // not start the query after the caller has timed out.
        let started = Instant::now();
        let (send, mut handle) = tokio::sync::oneshot::channel();
        let task = self.store.routes(move |c| {
            let remaining = READ_LIMIT.saturating_sub(started.elapsed());
            if remaining.is_zero() || send.send(c.get_interrupt_handle()).is_err() {
                return Ok(Page::default());
            }
            c.busy_timeout(remaining)?;
            read(c, &user, filter)
        });
        Ok(match timeout(READ_LIMIT, task).await {
            Ok(result) => result.unwrap_or_default(),
            Err(_) => {
                if let Ok(handle) = handle.try_recv() {
                    handle.interrupt();
                }
                Page::default()
            }
        })
    }
}
