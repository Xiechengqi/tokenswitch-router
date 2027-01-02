//! Each accepted revision queues its normalized observation in the business transaction.
//! Sequence fencing keeps a newer revision queued if it arrives during delivery.
use super::*;
use crate::metrics::{gateway_metric, models::LlmRequestMetric, share_metric};

pub(crate) const PAGE: usize = 96;

fn err(error: crate::db::Error) -> AppError {
    AppError::Internal(format!("metrics projection: {error}"))
}

pub(super) fn enqueue(
    conn: &Connection,
    source: &str,
    metric: LlmRequestMetric,
) -> Result<(), AppError> {
    let observation = serde_json::to_string(&metric)
        .map_err(|e| AppError::Internal(format!("serialize metric observation: {e}")))?;
    conn.execute(
        "INSERT INTO metrics_usage_outbox(source,request_id,revision,queued_at,observation)
        VALUES(?1,?2,?3,?4,?5)",
        params![
            source,
            metric.request_id,
            metric.usage_revision.min(i64::MAX as u64) as i64,
            Utc::now().timestamp(),
            observation
        ],
    )
    .map_err(err)?;
    Ok(())
}

pub(super) fn check_gateway_binding(
    conn: &Connection,
    gateway: &str,
    log: &GatewayRequestObservation,
) -> Result<(), AppError> {
    // Preserve independent req_* observations. Only the new namespace can refer to
    // an ID assigned by this Router's authenticated Gateway proxy.
    if log.request_id.starts_with("req_gwrouter_") {
        let valid: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM gateway_metric_requests
            WHERE request_id=?1 AND gateway_id=?2 AND share_id=?3)",
                params![log.request_id, gateway, log.share_id],
                |row| row.get(0),
            )
            .map_err(err)?;
        if !valid {
            return Err(AppError::Conflict(
                "Gateway request binding does not match".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct Page {
    pub metrics: Vec<LlmRequestMetric>,
    pub sequences: Vec<i64>,
    pub depth: u64,
    pub oldest: Option<i64>,
    pub cursors: [i64; 2],
}

const GATEWAY_SELECT: &str = "SELECT request_id,gateway_id,share_id,share_subdomain,
    request_agent,requested_model,actual_model,status,status_code,latency_ms,input_tokens,
    output_tokens,cache_read_tokens,cache_creation_tokens,created_at,observed_at";

fn gateway_row(row: &Row<'_>) -> crate::db::Result<LlmRequestMetric> {
    let log = GatewayRequestObservation {
        request_id: row.get(0)?,
        share_id: row.get(2)?,
        share_subdomain: row.get(3)?,
        request_agent: row.get(4)?,
        requested_model: row.get(5)?,
        actual_model: row.get(6)?,
        status: row.get(7)?,
        status_code: row.get::<_, Option<i64>>(8)?.map(|v| v as u16),
        latency_ms: row.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
        input_tokens: row.get::<_, i64>(10)? as u32,
        output_tokens: row.get::<_, i64>(11)? as u32,
        cache_read_tokens: row.get::<_, i64>(12)? as u32,
        cache_creation_tokens: row.get::<_, i64>(13)? as u32,
        created_at: row.get(14)?,
        router_id: None,
        model: None,
        actual_model_source: String::new(),
        user_country: None,
        user_country_iso3: None,
        error_message: None,
    };
    let observed: String = row.get(15)?;
    Ok(gateway_metric(&row.get::<_, String>(1)?, &log, &observed))
}

impl AppStore {
    pub(crate) async fn bind_gateway_metric(
        &self,
        id: &str,
        gateway: &str,
        share: &str,
    ) -> Result<(), AppError> {
        self.conn
            .lock()
            .await
            .execute(
                "INSERT INTO gateway_metric_requests(request_id,gateway_id,share_id,started_at)
            VALUES(?1,?2,?3,?4)",
                params![id, gateway, share, Utc::now().timestamp()],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(crate) async fn metric_page(&self, cursors: [i64; 2]) -> Result<Page, AppError> {
        let conn = self.conn.lock().await;
        crate::db::blocking(|| Self::read_metric_page(&conn, cursors))
    }

    fn read_metric_page(conn: &Connection, cursors: [i64; 2]) -> Result<Page, AppError> {
        let mut page = Page {
            cursors,
            ..Default::default()
        };
        let mut st = conn
            .prepare(
                "SELECT seq,queued_at,observation FROM metrics_usage_outbox ORDER BY seq LIMIT ?1",
            )
            .map_err(err)?;
        let rows = st
            .query_map(params![PAGE as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err)?;
        for row in rows {
            let (seq, at, payload) = row.map_err(err)?;
            page.oldest = Some(page.oldest.map_or(at, |t| t.min(at)));
            page.sequences.push(seq);
            page.metrics.push(
                serde_json::from_str(&payload).map_err(|e| {
                    AppError::Internal(format!("read metric observation {seq}: {e}"))
                })?,
            );
        }
        page.depth = if page.sequences.len() < PAGE {
            page.sequences.len() as u64
        } else {
            conn.query_row("SELECT COUNT(*) FROM metrics_usage_outbox", [], |r| {
                r.get::<_, i64>(0)
            })
            .map_err(err)? as u64
        };
        for (i, (fields, table)) in [
            (SHARE_LOG_SELECT, "share_request_logs"),
            (GATEWAY_SELECT, "gateway_request_observations"),
        ]
        .into_iter()
        .enumerate()
        {
            let map = |r: &Row<'_>| {
                if i == 0 {
                    let subdomain = r.get(r.column_count() - 2)?;
                    Ok(share_metric(&raw_share_request_log_row(r)?, subdomain))
                } else {
                    gateway_row(r).map(Some)
                }
            };
            // New metrics files and files predating this projection get one resumable
            // newest-first scan. Live changes are queued independently of the cursor.
            if cursors[i] > 0 {
                let limit = if page.sequences.is_empty() {
                    PAGE
                } else {
                    PAGE / 4
                };
                // Keep logs of deleted Shares, and keep rowid last for both cursors.
                let (extra, join) = if i == 0 {
                    (
                        ", subdomain",
                        "LEFT JOIN (SELECT share_id, subdomain FROM shares) USING(share_id)",
                    )
                } else {
                    ("", "")
                };
                let mut st = conn
                    .prepare(&format!(
                        "{fields}{extra}, {table}.rowid FROM {table} {join}
                         WHERE {table}.rowid<?1 ORDER BY {table}.rowid DESC LIMIT ?2"
                    ))
                    .map_err(err)?;
                let rows = st
                    .query_map(params![cursors[i], limit as i64], |r| {
                        // Both projections append rowid after their own columns.
                        // A new Share log field must never become the cursor.
                        Ok((map(r)?, r.get::<_, i64>(r.column_count() - 1)?))
                    })
                    .map_err(err)?;
                let mut n = 0;
                for row in rows {
                    let (metric, key) = row.map_err(err)?;
                    page.cursors[i] = key;
                    page.metrics.extend(metric);
                    n += 1;
                }
                if n < limit {
                    page.cursors[i] = 0;
                }
            }
        }
        Ok(page)
    }

    pub(crate) async fn ack_metric_page(&self, seqs: &[i64]) -> Result<(), AppError> {
        if seqs.is_empty() {
            return Ok(());
        }
        let args = std::iter::repeat_n("?", seqs.len())
            .collect::<Vec<_>>()
            .join(",");
        self.conn
            .lock()
            .await
            .execute(
                &format!("DELETE FROM metrics_usage_outbox WHERE seq IN ({args})"),
                params_from_iter(seqs.iter().copied()),
            )
            .map_err(err)?;
        Ok(())
    }
}
