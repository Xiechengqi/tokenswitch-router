//! Seller warnings use the same last heartbeat, commitments and runtime
//! protection as offline retirement. A digest keeps every member in the outbox.
use super::*;
use crate::config::Config;
use crate::market_notifications::enqueue_user_notification_tx;
use crate::share_market::SHARE_COMMITMENTS;
use crate::store::{PENDING_SHARE_CLEANUP, RUNTIME_CLEANUP};
use std::collections::{BTreeMap, HashSet};

pub(crate) const KIND: &str = "share_listing_expiring";

pub(crate) fn ready(config: &Config, elapsed: std::time::Duration) -> bool {
    elapsed >= crate::notifications::route_reconnect_grace(&config.client_notifications)
}

fn stage(deadline: i64, ts: i64) -> Option<i64> {
    let left = deadline.checked_sub(ts)?;
    match left {
        1.. if left <= 24 * HOUR_MS => Some(24),
        1.. if left <= 72 * HOUR_MS => Some(72),
        _ => None,
    }
}

// last_seen_at is the trailing column of the activation index. The coarse
// filter only reads the index for recent Clients. Check full precision below.
fn candidates(c: &Connection, retention: i64, ts: i64) -> Result<Vec<String>> {
    let cutoff = ts.saturating_sub(retention);
    rows(
        c,
        "SELECT id FROM installations INDEXED BY idx_installations_activated
             WHERE unixepoch(last_seen_at,'subsec') * 1000 BETWEEN ?1 AND ?2",
        params![cutoff, cutoff + 72 * HOUR_MS + 1],
        |r| r.get(0),
    )
}

struct Listing {
    seller: String,
    client: String,
    seen: i64,
    part: Value,
}

// Cleanup first unlists overdue Client listings. That can remove one row
// of online_client_protection, never a lease or an unsettled termination.
// Pending unlisting retires attached buyers' Shares first. If a buyer points
// to a missing or moved Share, it still pins the other, unsold Shares.
fn listings(c: &Connection, ids: &[&str], auto_unlist: bool) -> Result<Vec<Listing>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "WITH targets AS MATERIALIZED (
            SELECT i.id,i.last_seen_at,t.subdomain,s.share_id,s.share_status
            FROM installations i
            LEFT JOIN online_client_listings l ON l.installation_id=i.id
            LEFT JOIN installation_client_tunnels t ON t.installation_id=i.id AND t.enabled=1
            CROSS JOIN shares s ON s.installation_id=i.id
            WHERE i.id IN (SELECT value FROM json_each(?1)) AND (
                {RUNTIME_CLEANUP} OR (
                  (({PENDING_SHARE_CLEANUP}) OR (?2 AND l.state!='unlisted' AND
                    (SELECT count(*) FROM online_client_protection p WHERE p.installation_id=i.id)=1))
                  AND (EXISTS(SELECT 1 FROM online_client_share_buyers b
                              WHERE b.installation_id=i.id AND b.share_id=s.share_id)
                    OR i.id NOT IN (SELECT b.installation_id FROM online_client_share_buyers b
                       WHERE b.installation_id IS NOT NULL AND NOT EXISTS(
                          SELECT 1 FROM shares attached WHERE attached.share_id=b.share_id
                            AND attached.installation_id=b.installation_id)))))
         ), commitments AS MATERIALIZED (
            SELECT share_id,coalesce(seller,paid_seller) AS provider,
                   resumes,paid_seller IS NOT NULL AS paid
            FROM ({SHARE_COMMITMENTS}) WHERE share_id IN (SELECT share_id FROM targets)
         )
         SELECT m.provider,t.id,t.last_seen_at,t.subdomain,min(t.share_id),
                count(DISTINCT t.share_id),sum(m.paid),max(m.resumes AND t.share_status='active')
         FROM targets t JOIN commitments m USING(share_id)
         WHERE m.provider!='' GROUP BY m.provider,t.id"
    );
    let found = rows(c, &sql, params![json!(ids).to_string(), auto_unlist], |r| {
        let client: String = r.get(1)?;
        let Some(seen) = DateTime::parse_from_rfc3339(&r.get::<_, String>(2)?)
            .ok()
            .map(|at| at.timestamp_millis())
        else {
            tracing::warn!(%client, "invalid last heartbeat for listing reminder");
            return Ok(None);
        };
        let name = r.get::<_, Option<String>>(3)?;
        let label = name
            .as_deref()
            .map(crate::client_clock::client_name)
            .filter(|s| *s != "Client");
        let part = json!({"installationId":client, "client":label, "lastSeenMs":seen,
            "shareId":r.get::<_,String>(4)?, "listings":r.get::<_,i64>(5)?,
            "subscriptions":r.get::<_,i64>(6)?, "resumes":r.get::<_,bool>(7)?});
        Ok(Some(Listing {
            seller: r.get(0)?,
            client,
            seen,
            part,
        }))
    })?;
    Ok(found.into_iter().flatten().collect())
}

fn digest(stage: i64, mut items: Vec<Value>) -> Value {
    items.sort_by_key(|p| p["deadlineMs"].as_i64());
    json!({"role":"provider","stage":stage,"items":items})
}

fn untold(
    c: &Connection,
    seller: &str,
    stage: i64,
    mut parts: Vec<Value>,
    ts: i64,
) -> Result<Vec<Value>> {
    // Seek this seller once, even when many machines went down together.
    let earliest = parts
        .iter()
        .filter_map(|p| p["lastSeenMs"].as_i64())
        .min()
        .unwrap_or(ts);
    let told: HashSet<(String, i64)> = rows(
        c,
        "SELECT i.value->>'installationId',i.value->>'lastSeenMs'
         FROM market_notification_outbox n INDEXED BY idx_market_notification_outbox_recipient,
              json_each(CASE WHEN json_valid(n.payload_json) THEN n.payload_json END,'$.items') i
         WHERE n.recipient_user_id=?1 AND n.created_at>=?2 AND n.event_kind=?3
           AND CASE WHEN json_valid(n.payload_json) THEN n.payload_json->>'stage' IN (24,?4) END
           AND CASE WHEN i.type='object' THEN typeof(i.value->>'installationId')='text'
             AND typeof(i.value->>'lastSeenMs')='integer' END",
        params![seller, time(earliest)?, KIND, stage],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?
    .into_iter()
    .collect();
    parts.retain(|p| {
        !told.contains(&(
            p["installationId"].as_str().unwrap_or_default().to_owned(),
            p["lastSeenMs"].as_i64().unwrap_or_default(),
        ))
    });
    Ok(parts)
}

// The scan and outbox lookups run on the read connection. Only a new
// digest needs the writer, and each seller gives it back before the next.
pub(super) fn scan(
    c: &Connection,
    retention_secs: i64,
    installation_secs: i64,
    ts: i64,
) -> Result<Vec<(String, Value)>> {
    let retention = retention_secs.saturating_mul(1000);
    let ids = candidates(c, retention, ts)?;
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();
    let mut groups = BTreeMap::<(String, i64), Vec<Value>>::new();
    for mut listing in listings(c, &ids, installation_secs <= retention_secs)? {
        let deadline = listing.seen.saturating_add(retention);
        if let Some(stage) = stage(deadline, ts) {
            listing.part["deadlineMs"] = deadline.into();
            groups
                .entry((listing.seller, stage))
                .or_default()
                .push(listing.part);
        }
    }
    let mut pending = Vec::new();
    for ((seller, stage), parts) in groups {
        match untold(c, &seller, stage, parts, ts) {
            Ok(parts) if !parts.is_empty() => pending.push((seller, digest(stage, parts))),
            Ok(_) => {}
            Err(error) => tracing::error!(%error, "offline listing reminder lookup deferred"),
        }
    }
    Ok(pending)
}

pub(super) fn enqueue(
    c: &Connection,
    config: &Config,
    connected: &[String],
    seller: &str,
    group: &Value,
    ts: i64,
) {
    let queue = || -> Result<()> {
        let Some(p) = current_tx(c, seller, group, ts, Some((config, connected)))? else {
            return Ok(());
        };
        let first = &p["items"][0];
        let id = first["installationId"].as_str().unwrap_or_default();
        let key = format!(
            "listing-expiring:{seller}:{id}:{}:{}",
            first["lastSeenMs"], p["stage"]
        );
        let share = first["shareId"].as_str().unwrap_or_default().to_owned();
        enqueue_user_notification_tx(
            c,
            "provider",
            seller,
            KIND,
            "share_daily",
            &share,
            &key,
            p,
            &time(ts)?,
        )
    };
    if let Err(error) = queue() {
        tracing::error!(%error, "offline listing reminder deferred");
    }
}

pub(super) async fn run(state: &crate::ServerState, ts: i64) -> Result<()> {
    let retention = state.config.market_share_retention_secs();
    let installation = state.config.client_installation_retention_secs;
    let groups = state
        .store
        .read(move |c| scan(c, retention, installation, ts))
        .await?;
    if groups.is_empty() {
        return Ok(());
    }
    let connected = state.proxy.active_client_installation_ids().await;
    for (seller, group) in groups {
        let c = state.store.conn.lock().await;
        enqueue(&c, &state.config, &connected, &seller, &group, now());
    }
    Ok(())
}

// The first eligibility check has only the stored snapshot. Each channel
// also checks current retention and live tunnels immediately before sending.
pub(crate) fn current_tx(
    c: &Connection,
    seller: &str,
    p: &Value,
    ts: i64,
    runtime: Option<(&Config, &[String])>,
) -> Result<Option<Value>> {
    let Some(window @ (72 | 24)) = p["stage"].as_i64().filter(|_| p["role"] == "provider") else {
        return Ok(None);
    };
    let old: BTreeMap<_, _> = p["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| Some((part["installationId"].as_str()?, part)))
        .collect();
    let ids: Vec<_> = old
        .keys()
        .copied()
        .filter(|id| !runtime.is_some_and(|(_, online)| online.iter().any(|s| s == id)))
        .collect();
    let auto_unlist = runtime.is_none_or(|(config, _)| {
        config.client_installation_retention_secs <= config.market_share_retention_secs()
    });
    let mut parts = Vec::new();
    for mut listing in listings(c, &ids, auto_unlist)? {
        let Some(part) = old.get(listing.client.as_str()) else {
            continue;
        };
        if listing.seller != seller || part["lastSeenMs"] != listing.seen {
            continue;
        }
        let deadline = match runtime {
            Some((config, _)) => listing
                .seen
                .saturating_add(config.market_share_retention_secs().saturating_mul(1000)),
            None => part["deadlineMs"].as_i64().unwrap_or_default(),
        };
        if stage(deadline, ts) == Some(window) {
            listing.part["deadlineMs"] = deadline.into();
            parts.push(listing.part);
        }
    }
    Ok((!parts.is_empty()).then(|| digest(window, parts)))
}
