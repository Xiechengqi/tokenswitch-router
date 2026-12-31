//! Owner-only upstream windows. No request or grant decision reads this monitor.
use super::*;
use crate::token_market::listing_notices::share_label;
use crate::{provider_presentation, share_daily::Forecast, subscription_usage};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const LOW: &str = "share_account_low";
const FULL: &str = "share_account_used_up";
const HALF_DAY: i64 = 43_200_000;

pub(super) fn is_notice(kind: &str) -> bool {
    matches!(kind, LOW | FULL)
}

fn event(f: Forecast) -> Option<&'static str> {
    match f.runs_out_ms {
        None => Some(FULL),
        Some(end) if f.used_percent >= 50.0 && f.resets_at_ms - end >= HALF_DAY => Some(LOW),
        _ => None,
    }
}

fn same_window(f: Forecast, window: &str, reset: i64) -> bool {
    f.window == window && f.resets_at_ms.abs_diff(reset) < HALF_DAY as u64
}

fn share_name(name: &str, subdomain: &str) -> String {
    let subdomain = if share_account::valid_subdomain(subdomain) {
        subdomain
    } else {
        "Share"
    };
    let label = share_label(name, subdomain);
    // Keep IP addresses and URLs out of the outbox and email.
    if label.len() <= 100
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || " -_()+".contains(c))
    {
        label
    } else {
        subdomain.to_owned()
    }
}

#[derive(Default)]
struct Group {
    shares: Vec<Value>,
    used: bool,
    observed: Option<i64>,
    forecast: Option<Forecast>,
    plan: Option<String>,
}

type Key = (String, String); // recipient id, opaque Client-scoped account
type Groups = BTreeMap<Key, Group>;

impl Group {
    fn payload(&self, f: Forecast) -> Value {
        let mut p = json!(f);
        p["shares"] = json!(self.shares);
        p["plan"] = json!(self.plan);
        p
    }
}

// Seek by (share_id, created_at) before loading any descriptor. Only read
// siblings on the same active Client so an idle Share can join its account.
fn scan_tx(
    c: &Connection,
    now: i64,
    online: Option<&[String]>,
    ids: Option<&Value>,
) -> Result<Groups, AppError> {
    let mut groups = Groups::new();
    let filter = if ids.is_some() {
        "s.share_id IN (SELECT value FROM json_each(?3)) AND (?1 IS NULL OR s.subdomain IN (SELECT value FROM json_each(?1)))"
    } else {
        "s.subdomain IN (SELECT value FROM json_each(?1)) AND ?3 IS NULL"
    };
    let mut stmt = c.prepare(&format!(
        "WITH active AS MATERIALIZED (
            SELECT s.share_id,s.installation_id,u.id AS owner,s.enabled_claude,s.enabled_codex,s.enabled_gemini
            FROM shares s JOIN users u ON u.email_normalized=s.owner_email
            WHERE {filter} AND s.share_status='active' AND u.status='active' AND u.email_verified_at IS NOT NULL
        ), used AS MATERIALIZED (
            SELECT a.share_id,a.owner,a.installation_id,json_group_object(b.app_type,b.provider_id) AS bindings
            FROM active a CROSS JOIN share_bindings b ON b.share_id=a.share_id
            WHERE CASE b.app_type WHEN 'claude' THEN a.enabled_claude WHEN 'codex' THEN a.enabled_codex
                                  WHEN 'gemini' THEN a.enabled_gemini END=1
              AND EXISTS(SELECT 1 FROM share_request_logs l INDEXED BY idx_share_request_logs_share_id
                WHERE l.share_id=a.share_id AND l.created_at BETWEEN ?2-86400 AND ?2
                  AND l.installation_id=a.installation_id AND l.provider_id=b.provider_id AND l.app_type=b.app_type
                  AND l.is_health_check=0 AND l.status_code BETWEEN 200 AND 299 AND l.usage_state!='pending'
                  AND (l.is_streaming=0 OR l.stream_status IN ('completed','success','response.completed'))
                  AND (l.service_terminal_json IS NULL OR l.service_terminal_json->>'outcome'='success'))
            GROUP BY a.share_id
        )
        SELECT a.owner,a.installation_id,s.share_id,s.share_name,COALESCE(s.subdomain,''),COALESCE(s.bindings_json,'{{}}'),
               s.app_runtimes_json,s.app_providers_json,s.market_source_json,COALESCE(u.bindings,'{{}}')
        FROM active a JOIN shares s ON s.share_id=a.share_id LEFT JOIN used u ON u.share_id=a.share_id
        WHERE (a.owner,a.installation_id) IN (SELECT owner,installation_id FROM used)
        ORDER BY s.share_id"))?;
    let rows = stmt.query_map(
        params![
            online.map(|v| json!(v).to_string()),
            now / 1000,
            ids.map(Value::to_string)
        ],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                share_name(&r.get::<_, String>(3)?, &r.get::<_, String>(4)?),
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, String>(9)?,
            ))
        },
    )?;
    let mut invalid = false;
    for row in rows {
        let (user, client, id, name, bindings, runtimes, providers, source, used) = row?;
        if !share_access::safe_id(&id) {
            continue;
        }
        let (Ok(bindings), Ok(runtimes), Ok(providers), Ok(source), Ok(used)) = (
            serde_json::from_str(&bindings),
            serde_json::from_str(runtimes.as_deref().unwrap_or("{}")),
            serde_json::from_str(providers.as_deref().unwrap_or("{}")),
            source.as_deref().map(serde_json::from_str).transpose(),
            serde_json::from_str::<BTreeMap<String, String>>(&used),
        ) else {
            invalid = true;
            continue;
        };
        if provider_presentation::is_custom(&bindings, &providers, source.as_ref()) {
            continue;
        }
        for a in subscription_usage::accounts(&bindings, &runtimes, &providers) {
            if !a.consistent {
                continue;
            }
            let key = hex::encode(Sha256::digest(
                json!([client, a.provider_type, a.name]).to_string(),
            ));
            let group = groups.entry((user.clone(), key)).or_default();
            group.used |= a.apps.iter().any(|app| {
                used.get(app)
                    .is_some_and(|id| bindings.get(app) == Some(id))
            });
            group.shares.push(json!({"id":id,"name":name}));
            let at = a.quota.and_then(|q| q.queried_at);
            if at > group.observed {
                group.observed = at;
                group.forecast = a.forecast(now);
                group.plan = a
                    .plan
                    .filter(|p| p.recognized && p.label.len() <= 100)
                    .map(|p| p.label);
            }
        }
    }
    if invalid {
        tracing::warn!("Skipped invalid Share quota metadata");
    }
    groups.retain(|_, g| g.used && g.forecast.and_then(event).is_some());
    Ok(groups)
}

fn covered_tx(c: &Connection, user: &str, group: &Group, f: Forecast) -> Result<bool, AppError> {
    let days = if f.window == "seven_day" { 7 } else { 30 };
    let Some(start) = DateTime::from_timestamp_millis(f.resets_at_ms - days * 86_400_000) else {
        return Ok(true);
    };
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox m CROSS JOIN
            json_each(COALESCE(m.payload_json->'items',json_array(json(m.payload_json)))) i
         WHERE recipient_user_id=?1 AND audience='provider' AND event_kind='share_daily_down' AND json_valid(m.payload_json)
           AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
           AND created_at>=?2 AND i.value->>'shareId' IN (SELECT value->>'id' FROM json_each(?3))
           AND (abs((i.value->>'outageResetMs')-?4)<?5
                OR (i.value->>'outageResetMs' IS NULL AND i.value->>'reason'='quota_blocked')))",
        params![
            user,
            start.to_rfc3339(),
            json!(group.shares).to_string(),
            f.resets_at_ms,
            HALF_DAY
        ],
        |r| r.get(0),
    )?)
}

// Queued notices already appear in the bell. Only an unseen cancellation
// releases a window. A full notice also closes the window for later warnings.
fn previous_tx(c: &Connection, key: &Key, f: Forecast, kind: &str) -> Result<bool, AppError> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox
         WHERE object_kind='account_quota' AND object_id=?1 AND recipient_user_id=?2
           AND event_kind IN (?3,'share_account_used_up') AND json_valid(payload_json)
           AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
           AND payload_json->>'window'=?4 AND abs((payload_json->>'resetsAtMs')-?5)<?6)",
        params![key.1, key.0, kind, f.window, f.resets_at_ms, HALF_DAY],
        |r| r.get(0),
    )?)
}

#[derive(Default)]
pub(super) struct Monitor {
    // Keep only the first qualifying time in a continuous run.
    low: BTreeMap<Key, Forecast>,
}

impl Monitor {
    pub(super) fn tick(
        &mut self,
        c: &Connection,
        at: DateTime<Utc>,
        online: &[String],
    ) -> Result<(), AppError> {
        let mut next = BTreeMap::new();
        let now = at.timestamp_millis();
        let groups = scan_tx(c, now, Some(online), None)?;
        for (key, group) in groups {
            let Some(f) = group.forecast else { continue };
            let Some(kind) = event(f) else { continue };
            if kind == LOW {
                let first = self
                    .low
                    .get(&key)
                    .copied()
                    .filter(|old| {
                        same_window(f, old.window, old.resets_at_ms)
                            && old.observed_ms <= f.observed_ms
                    })
                    .unwrap_or(f);
                next.insert(key.clone(), first);
                if first.observed_ms == f.observed_ms {
                    continue;
                }
            }
            let due = |conn: &Connection| -> Result<bool, AppError> {
                Ok(!previous_tx(conn, &key, f, kind)?
                    && (kind != FULL || !covered_tx(conn, &key.0, &group, f)?))
            };
            if !due(c)? {
                continue;
            }
            // Another worker may have queued a notice before we got the write lock.
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if due(&tx)? {
                let dedupe = format!(
                    "{kind}:{}:{}:{}:{}:{now}",
                    key.0, key.1, f.window, f.resets_at_ms
                );
                enqueue_user_notification_tx(
                    &tx,
                    "provider",
                    &key.0,
                    kind,
                    "account_quota",
                    &key.1,
                    &dedupe,
                    group.payload(f),
                    &at.to_rfc3339(),
                )?;
            }
            tx.commit()?;
        }
        self.low = next;
        Ok(())
    }
}

pub(super) fn current_tx(
    c: &Connection,
    item: &Claimed,
    time: &str,
    online: Option<&[String]>,
) -> Result<Option<Value>, AppError> {
    let p = &item.payload;
    let (Some(account), Some(window), Some(reset), Some(observed)) = (
        p["notificationObjectId"].as_str(),
        p["window"].as_str(),
        p["resetsAtMs"].as_i64(),
        p["observedMs"].as_i64(),
    ) else {
        return Ok(None);
    };
    let now = DateTime::parse_from_rfc3339(time)
        .map_err(|_| AppError::Internal("Invalid quota notice time".into()))?
        .timestamp_millis();
    if reset <= now {
        return Ok(None);
    }
    let ids = share_access::share_ids(&p["shares"]);
    let key = (item.recipient_user_id.clone(), account.to_owned());
    let mut groups = scan_tx(c, now, online, Some(&ids))?;
    let Some(group) = groups.remove(&key) else {
        return Ok(None);
    };
    let Some(f) = group.forecast else {
        return Ok(None);
    };
    if share_access::share_ids(&json!(group.shares)) != ids
        || f.observed_ms < observed
        || !same_window(f, window, reset)
        || event(f) != Some(&item.event_kind)
        || (item.event_kind == FULL && covered_tx(c, &key.0, &group, f)?)
        || (item.event_kind == LOW && previous_tx(c, &key, f, FULL)?)
    {
        return Ok(None);
    }
    Ok(Some(group.payload(f)))
}
