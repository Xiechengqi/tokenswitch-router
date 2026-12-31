//! Idle release is a term of the accepted free quote, never of the current offer.
use super::*;

#[cfg(test)]
mod tests;

const ELIGIBLE: &str = "q.idle_release=1 AND q.cycle_price_minor=0
    AND q.installation_id=r.installation_id AND q.buyer_id=r.buyer_id AND r.buyer_id!=r.seller_id
    AND r.state='active' AND r.activated_at IS NOT NULL AND r.cutoff_at IS NULL AND r.released_at IS NULL
    AND NOT EXISTS(SELECT 1 FROM market_platform_contracts WHERE product_kind='client_host' AND product_ref=r.id)
    AND NOT EXISTS(SELECT 1 FROM client_market_terminations WHERE installation_id=r.id)";

pub(crate) fn touch_tx(c: &Connection, id: &str, buyer: &str, now: i64) -> Result<bool, AppError> {
    c.execute(&format!("UPDATE online_client_leases AS r
        SET last_used_at=max(coalesce(last_used_at,?3),?3),
            reclaim_cancelled_at=CASE WHEN reclaim_mode='idle' AND reclaim_cancelled_at IS NULL
                THEN ?3 ELSE reclaim_cancelled_at END
        FROM online_client_quotes q WHERE r.id=?1 AND r.buyer_id=?2 AND q.id=r.quote_id AND {ELIGIBLE}"),
        params![id,buyer,now]).market().map(|n|n==1)
}

// A direct workspace tab can miss the dashboard's provider milestone.
// Count the first positive Client receipt, never the periodic probe itself.
pub(super) fn observe_account_tx(
    c: &Connection,
    id: &str,
    buyer: &str,
    now: i64,
) -> Result<(), AppError> {
    let first=c.execute(&format!("INSERT OR IGNORE INTO client_rental_onboarding(lease_id,event,occurred_at)
        SELECT r.id,'provider',?3 FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
        WHERE r.id=?1 AND r.buyer_id=?2 AND {ELIGIBLE}"),params![id,buyer,now]).market()?;
    if first == 1 {
        touch_tx(c, id, buyer, now)?;
    }
    Ok(())
}

// Share sync may lag behind the first positive workspace receipt. Do
// not treat an unbound local Share as an empty three-day workspace.
pub(super) fn observe_share_tx(
    c: &Connection,
    id: &str,
    buyer: &str,
    now: i64,
) -> Result<(), AppError> {
    let first=c.execute(&format!("INSERT OR IGNORE INTO online_client_events(lease_id,event_key,kind,recorded_at)
        SELECT r.id,'idle_share_seen','idle_share_seen',?3 FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
        WHERE r.id=?1 AND r.buyer_id=?2 AND {ELIGIBLE}
        AND NOT EXISTS(SELECT 1 FROM online_client_share_bindings WHERE lease_id=r.id)"),params![id,buyer,now]).market()?;
    if first == 1 {
        touch_tx(c, id, buyer, now)?;
    }
    Ok(())
}

// An in-flight request has no result yet. Wait for the log, without
// recording an unsuccessful call or a health check as use.
pub(super) fn defer_busy_tx(
    c: &Connection,
    now: i64,
    busy: &HashMap<String, usize>,
) -> Result<(), AppError> {
    if !busy.is_empty() {
        let shares: Vec<_> = busy
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(id, _)| id)
            .collect();
        c.execute("UPDATE online_client_leases SET reclaim_effective_at=?1+30
            WHERE reclaim_effective_at<=?1 AND reclaim_cancelled_at IS NULL AND released_at IS NULL
            AND state='active' AND reclaim_mode='idle' AND id IN (
              SELECT lease_id FROM online_client_share_bindings WHERE share_id IN (SELECT value FROM json_each(?2)))",
            params![now,json!(shares).to_string()]).market()?;
    }
    Ok(())
}

#[derive(Default)]
struct Activity {
    last: Option<i64>,
    new_use: bool,
    shared: bool,
    account: bool,
}

// One reverse index seek per binding. Bindings outlive a deleted Share.
// Unlike first-call onboarding, a successful call by any user counts here.
fn activity_tx(c: &Connection, id: &str) -> Result<Activity, AppError> {
    c.query_row("SELECT r.last_used_at,
        EXISTS(SELECT 1 FROM online_client_share_bindings WHERE lease_id=r.id)
            OR EXISTS(SELECT 1 FROM online_client_events WHERE lease_id=r.id AND event_key='idle_share_seen'),
        EXISTS(SELECT 1 FROM client_rental_onboarding WHERE lease_id=r.id AND event IN ('provider','connected','called')),
        (SELECT max((SELECT created_at FROM share_request_logs
             WHERE share_id=b.share_id AND created_at>=r.activated_at
               AND is_health_check=0 AND status_code BETWEEN 200 AND 299 ORDER BY created_at DESC LIMIT 1))
         FROM online_client_share_bindings b WHERE b.lease_id=r.id),
        (SELECT max(finished_at) FROM online_client_moves
         WHERE buyer_id=r.buyer_id AND new_lease_id=r.id AND state='completed')
        FROM online_client_leases r WHERE r.id=?1",params![id],|r| {
            let saved:Option<i64>=r.get(0)?;
            let moved:Option<i64>=r.get(4)?;
            let latest=moved.max(r.get(3)?);
            Ok(Activity{last:saved.max(latest),new_use:latest>saved,shared:r.get(1)?,account:moved.is_some()||r.get::<_,bool>(2)?})
        }).market()
}

const DAY: i64 = seller::RECLAIM_NOTICE_SECS;
const EMPTY_DAYS: i64 = 3;
const SHARED_DAYS: i64 = 7;
const EMAIL_FALLBACK_SECS: i64 = 3 * DAY;

struct Notice {
    from: i64,
    email_pending: bool,
}

struct Status {
    host: String,
    buyer: String,
    activated: i64,
    fixed_end: Option<i64>,
    requested: Option<i64>,
    notice: Option<Notice>,
    deadline: Option<i64>,
    frozen_days: Option<i64>,
    observed: Option<i64>,
    activity: Activity,
    elapsed: i64,
    notice_elapsed: i64,
    online: bool,
}

impl Status {
    fn days(&self) -> i64 {
        if self.activity.shared {
            SHARED_DAYS
        } else {
            EMPTY_DAYS
        }
    }
    fn unused(&self, now: i64) -> bool {
        now - self.activated >= DAY && !self.activity.account && !self.activity.shared
    }
    fn used_since_notice(&self) -> bool {
        self.requested.is_some_and(|t| {
            self.activity.new_use
                || self.activity.last.is_some_and(|at| at >= t)
                || self.frozen_days != Some(self.days())
        })
    }
    fn remaining(&self) -> i64 {
        (self.days() * DAY - self.elapsed).max(DAY - self.notice_elapsed)
    }
}

fn in_use() -> AppError {
    AppError::coded_conflict(
        "CLIENT_UNUSED_IN_USE",
        "the tenant already added an account, created a Share or made a request",
        json!({}),
    )
}

pub(super) fn verify_empty(st: &ClientStatus, id: &str) -> Result<(), AppError> {
    if st.running_lease.as_deref() != Some(id)
        || st.fenced
        || st.switching
        || st.move_accounts.is_none()
        || st.move_providers.is_none()
        || st.move_shares.is_none()
        || st.grant.as_ref().is_none_or(|g| g.lease_id != id)
    {
        return Err(AppError::coded_conflict(
            "CLIENT_UNUSED_UNAVAILABLE",
            "workspace changed",
            json!({}),
        ));
    }
    if st.move_accounts > Some(0) || st.move_providers > Some(0) || st.move_shares > Some(0) {
        return Err(in_use());
    }
    Ok(())
}

pub(super) fn require_unused_tx(c: &Connection, id: &str, now: i64) -> Result<(), AppError> {
    let Some(s) = status_tx(c, id, now)? else {
        return Err(AppError::coded_conflict(
            "CLIENT_UNUSED_UNAVAILABLE",
            "this rental does not allow idle release",
            json!({}),
        ));
    };
    if now - s.activated < DAY {
        return Err(AppError::coded_conflict(
            "CLIENT_UNUSED_TOO_SOON",
            "the workspace has been open for less than 24 hours",
            json!({}),
        ));
    }
    if !s.unused(now) {
        return Err(in_use());
    }
    Ok(())
}

fn status_tx(c: &Connection, id: &str, now: i64) -> Result<Option<Status>, AppError> {
    let Some(mut s)=c.query_row(&format!("SELECT r.installation_id,r.buyer_id,r.activated_at,
        CASE WHEN q.free_days IS NOT NULL THEN r.grant_until END,
        CASE WHEN r.reclaim_cancelled_at IS NULL THEN r.reclaim_requested_at END,
        CASE WHEN r.reclaim_cancelled_at IS NULL THEN r.reclaim_effective_at END,
        r.idle_days,l.observed_at,
        coalesce(l.healthy=1 AND l.probe_error IS NULL AND l.observed_at BETWEEN ?2-330 AND ?2
          AND l.seller_id=r.seller_id AND (r.management_version<2 OR l.exclusive_management)
          AND EXISTS(SELECT 1 FROM public_hosts WHERE label=r.alias AND subject_id=r.id
            AND installation_id=r.installation_id AND kind='client' AND lifecycle='active')
          AND NOT EXISTS(SELECT 1 FROM online_client_operations WHERE installation_id=r.installation_id)
          AND (SELECT status='healthy' AND reason='probe_succeeded' FROM installation_health_checks
               WHERE installation_id=r.installation_id AND checked_at BETWEEN ?2-180 AND ?2
               ORDER BY checked_at DESC,id DESC LIMIT 1),0)
        FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
        JOIN online_client_listings l ON l.installation_id=r.installation_id
        WHERE r.id=?1 AND {ELIGIBLE} AND r.grant_until>?2 AND r.activated_at<=?2
          AND NOT EXISTS(SELECT 1 FROM online_client_moves WHERE finished_at IS NULL
              AND (old_lease_id=r.id OR new_lease_id=r.id))
          AND (r.reclaim_effective_at IS NULL OR r.reclaim_cancelled_at IS NOT NULL
               OR (r.reclaim_mode='idle' AND r.reclaim_reason='idle' AND r.reclaim_deny_buyer=0 AND r.reclaim_unlist_after=0))"),
        params![id,now],|r|Ok(Status{
            host:r.get(0)?,buyer:r.get(1)?,activated:r.get(2)?,fixed_end:r.get(3)?,
            requested:r.get(4)?,deadline:r.get(5)?,frozen_days:r.get(6)?,observed:r.get(7)?,
            online:r.get(8)?,activity:Activity::default(),notice:None,elapsed:0,notice_elapsed:0,
        })).optional().market()? else {return Ok(None)};
    s.activity = activity_tx(c, id)?;
    // The outbox row is required. A missing email row is different from
    // an attempted delivery that hasn't succeeded yet.
    if let Some(request) = s.requested {
        s.notice=c.query_row("SELECT unixepoch(n.created_at),count(d.event_id)>0,
                max(CASE WHEN d.status='sent' AND unixepoch(d.sent_at) BETWEEN unixepoch(n.created_at) AND ?5
                         THEN unixepoch(d.sent_at) END)
            FROM market_notification_outbox n LEFT JOIN market_notification_deliveries d
              ON d.event_id=n.id AND d.recipient_user_id=n.recipient_user_id AND d.channel='email'
            WHERE n.dedupe_key=?1 AND n.object_id=?2 AND n.recipient_user_id=?3
              AND n.event_kind='client_lease_expiring' AND json_extract(n.payload_json,'$.term')='idle'
              AND unixepoch(n.created_at) BETWEEN ?4 AND ?5 GROUP BY n.id",
            params![format!("client_lease_expiring:{id}:idle:{request}"),id,s.buyer,request,now],|r| {
                let posted: i64 = r.get(0)?;
                let has_email: bool = r.get(1)?;
                let sent: Option<i64> = r.get(2)?;
                Ok(Notice { from: sent.unwrap_or(posted), email_pending: has_email && sent.is_none() })
            }).optional().market()?;
    }
    let from = s.activated.max(s.activity.last.unwrap_or(s.activated));
    let notice_from = s
        .notice
        .as_ref()
        .map(|n| n.from)
        .or(s.requested)
        .unwrap_or(now);
    // Count only the overlap with proven healthy five-minute slots. Missing
    // slots (including Router downtime), failed entry and maintenance add zero.
    let (elapsed,notice,fresh):(i64,i64,bool)=c.query_row(
        "SELECT coalesce(sum(max(0,min(?4,(bucket+1)*300)-max(?3,bucket*300))),0),
                coalesce(sum(max(0,min(?4,(bucket+1)*300)-max(?5,bucket*300))),0),
                coalesce(max(bucket=?6/300),0)
         FROM online_client_probes p WHERE lease_id=?1 AND installation_id=?2 AND healthy=1
           AND bucket BETWEEN ?3/300 AND ?4/300 AND checked_at/300=bucket AND checked_at<=?4
           AND NOT EXISTS(SELECT 1 FROM online_client_events WHERE lease_id=?1
               AND event_key IN ('entry_down:'||p.bucket,'probe_skipped:'||p.bucket))
           AND NOT EXISTS(SELECT 1 FROM market_maintenance WHERE installation_id=?2
               AND status IN ('open','finished') AND start_ms<(p.bucket+1)*300000 AND end_ms>p.bucket*300000)",
        params![id,s.host,from,now,notice_from,s.observed],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).market()?;
    s.elapsed = elapsed;
    s.notice_elapsed = notice;
    s.online &= fresh;
    Ok(Some(s))
}

pub(super) fn notice_current_tx(
    c: &Connection,
    id: &str,
    buyer: &str,
    requested: Option<i64>,
    now: i64,
) -> Result<bool, AppError> {
    Ok(status_tx(c, id, now)?.is_some_and(|s| {
        s.buyer == buyer
            && s.requested == requested
            && s.deadline.is_some_and(|at| at > now)
            && !s.used_since_notice()
    }))
}

pub(super) async fn keep(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Reply {
    let a = actor(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let tx = c.transaction().market()?;
    keep_tx(&tx, &id, &a.user_id, stamp())?;
    tx.commit().market()?;
    s.dashboard_cache.invalidate();
    Ok(Json(json!({"kept":true})))
}

fn keep_tx(c: &Connection, id: &str, buyer: &str, now: i64) -> Result<(), AppError> {
    let pending: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM online_client_leases
        WHERE id=?1 AND buyer_id=?2 AND reclaim_mode='idle' AND reclaim_reason='idle'
          AND reclaim_cancelled_at IS NULL AND reclaim_effective_at IS NOT NULL)",
            params![id, buyer],
            |r| r.get(0),
        )
        .market()?;
    if !pending || !touch_tx(c, id, buyer, now)? {
        return Err(conflict("no idle release pending"));
    }
    Ok(())
}

// The prune worker discovers new notices. Only due notices go through the
// faster reclaim loop. Both re-read activity under the same writer lock.
pub(super) fn scan_tx(c: &Connection, now: i64, connected: &[String]) -> Result<(), AppError> {
    let ids=c.prepare(&format!("SELECT r.id FROM online_client_leases r JOIN online_client_quotes q ON q.id=r.quote_id
        WHERE {ELIGIBLE} AND (r.reclaim_effective_at IS NULL OR r.reclaim_cancelled_at IS NOT NULL OR r.reclaim_mode='idle')"))
        .market()?.query_map([],|r|r.get::<_,String>(0)).market()?.collect::<crate::db::Result<Vec<_>>>().market()?;
    for id in ids {
        check_tx(c, &id, now, connected, false)?;
    }
    Ok(())
}

pub(super) fn check_tx(
    c: &Connection,
    id: &str,
    now: i64,
    connected: &[String],
    executing: bool,
) -> Result<bool, AppError> {
    let Some(s) = status_tx(c, id, now)? else {
        return Ok(false);
    };
    // A late log may describe a call just before the notice. Compare it
    // with the saved activity before advancing the watermark.
    if s.used_since_notice() {
        c.execute(
            "UPDATE online_client_leases SET reclaim_cancelled_at=?2,last_used_at=?3 WHERE id=?1",
            params![id, now, s.activity.last],
        )
        .market()?;
        return Ok(false);
    }
    if let Some(last) = s.activity.last {
        c.execute("UPDATE online_client_leases SET last_used_at=?2 WHERE id=?1 AND (last_used_at IS NULL OR last_used_at<?2)",params![id,last]).market()?;
    }
    if let (Some(_), Some(due)) = (s.requested, s.deadline) {
        let remaining = s.remaining();
        if remaining > 0 && now + remaining > due {
            c.execute(
                "UPDATE online_client_leases SET reclaim_effective_at=?2 WHERE id=?1",
                params![id, now + remaining],
            )
            .market()?;
        }
        if !executing || due > now || remaining > 0 {
            return Ok(false);
        }
        // Recheck pending mail so a later success gets its own usable day.
        // The retry interval must not push the fallback past 72 wall hours.
        let retry_at = match s.notice {
            None => Some(now + 900),
            Some(n) if n.email_pending && now < n.from + EMAIL_FALLBACK_SECS => {
                Some((now + 900).min(n.from + EMAIL_FALLBACK_SECS))
            }
            _ if !s.online || !connected.contains(&s.host) => Some(now + 300),
            _ => None,
        };
        if let Some(retry_at) = retry_at {
            c.execute(
                "UPDATE online_client_leases SET reclaim_effective_at=?2 WHERE id=?1",
                params![id, retry_at],
            )
            .market()?;
            return Ok(false);
        }
        // Collect the Client's pending tenant receipts before the irreversible
        // fence. A stale, absent or failed response is never permission to clean.
        if !s.observed.is_some_and(|at| at >= due) {
            c.execute(
                "UPDATE online_client_listings SET next_probe=0 WHERE installation_id=?1",
                params![s.host],
            )
            .market()?;
            return Ok(false);
        }
        return Ok(true);
    }
    if executing
        || s.deadline.is_some()
        || !s.online
        || !connected.contains(&s.host)
        || s.elapsed < (s.days() - 1) * DAY
        || s.fixed_end.is_some_and(|end| end <= now + DAY)
    {
        return Ok(false);
    }
    c.execute("UPDATE online_client_leases SET reclaim_requested_at=?2,reclaim_effective_at=?3,reclaim_mode='idle',
            reclaim_reason='idle',idle_days=?4,reclaim_note='',reclaim_unlist_after=0,reclaim_deny_buyer=0,
            reclaim_cancelled_at=NULL WHERE id=?1",params![id,now,now+DAY,s.days()]).market()?;
    expiry::scheduled_tx(c, id, &s.buyer, now + DAY, now, Some(s.days()))?;
    Ok(false)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct View {
    #[serde(skip)]
    days: i64,
    #[serde(skip)]
    available_days: i64,
    elapsed_days: i64,
    never_used: bool,
    can_reclaim_unused: bool,
    #[serde(skip)]
    pub(super) used_since_notice: bool,
}

// A failed optional read cannot grant the seller an action or take down the
// whole rental list. Writers always use the fallible status_tx above.
pub(super) fn view_tx(c: &Connection, id: &str, now: i64) -> Option<View> {
    let s = match status_tx(c, id, now) {
        Ok(s) => s?,
        Err(error) => {
            tracing::warn!(lease_id=id,%error,"idle details unavailable");
            return None;
        }
    };
    let never_used = s.activity.last.is_none() && !s.activity.shared && !s.activity.account;
    Some(View {
        days: s.days(),
        available_days: s.elapsed / DAY,
        elapsed_days: if never_used {
            (now - s.activated) / DAY
        } else {
            s.elapsed / DAY
        },
        never_used,
        can_reclaim_unused: s.unused(now),
        used_since_notice: s.used_since_notice(),
    })
}

pub(crate) fn attach_tx(c: &Connection, id: &str, now: i64, row: &mut Value) {
    if let Some(v) = view_tx(c, id, now) {
        if v.used_since_notice {
            for key in [
                "reclaimMode",
                "reclaimEffectiveAt",
                "reclaimReason",
                "endingAt",
            ] {
                row[key] = Value::Null;
            }
        }
        row["idle"] = json!({"days":v.days,"elapsedDays":v.available_days});
    }
}
