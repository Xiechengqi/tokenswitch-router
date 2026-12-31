//! A heartbeat can outlive access to the public Client console.
use super::*;
use crate::online_client_market::console;
use crate::store::process_operations::{INTENTIONAL_STOP_SQL, RESTART_WINDOW_SECS};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(super) fn excluded_owner(config: &crate::config::Config) -> Option<&str> {
    config
        .official_provider_email()
        .filter(|_| config.metrics.enabled)
}

fn recent_sql() -> String {
    let verdict = console::verdict_sql("i.id", "l.probe_error='console_unreachable'");
    format!(
        "SELECT i.id,coalesce(unixepoch(ns.last_recovered_at),0)
         FROM installation_notification_state ns JOIN installations i ON i.id=ns.installation_id
         LEFT JOIN online_client_listings l ON l.installation_id=i.id
         WHERE ns.monitoring_enabled=1 AND ns.presence_state='online'
           AND i.client_activated_at IS NOT NULL AND i.lifecycle='active'
           AND (ns.last_recovered_at IS NULL OR unixepoch(ns.last_recovered_at)<=?1-600)
           AND ({verdict})"
    )
}

fn recent_tx(c: &Connection, now: i64) -> Result<BTreeMap<String, i64>, AppError> {
    let (recent, _) = scan_tx(c, now, false)?;
    if !recent.is_empty() && console::widespread(c, now)? {
        return Ok(BTreeMap::new());
    }
    Ok(recent)
}

fn scan_tx(
    c: &Connection,
    now: i64,
    startup: bool,
) -> Result<(BTreeMap<String, i64>, bool), AppError> {
    let mut sql = recent_sql();
    if startup {
        // Each recovery closes exactly one down entry per Client. Only after
        // a restart do we need to check this balance alongside the probes.
        sql.push_str(
            " UNION ALL SELECT NULL,count(*) FROM market_notification_outbox
            INDEXED BY idx_market_notification_outbox_service
            WHERE object_kind='client_console' AND json_valid(payload_json)
              AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
            HAVING sum(json_array_length(payload_json,'$.clients') *
                       CASE event_kind WHEN 'client_console_down' THEN 1 ELSE -1 END)>0",
        );
    }
    let mut recent = BTreeMap::new();
    let mut restore = false;
    let mut stmt = c.prepare(&sql)?;
    for row in stmt.query_map(params![now], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get(1)?))
    })? {
        match row? {
            (Some(id), online) => {
                recent.insert(id, online);
            }
            (None, _) => restore = true,
        }
    }
    Ok((recent, restore))
}

// No failure evidence is different from a failure truncated by retention.
fn since_tx(
    c: &Connection,
    id: &str,
    now: i64,
    online: i64,
) -> Result<Option<Option<i64>>, AppError> {
    let (first, success): (Option<i64>, Option<i64>) = c.query_row(
        &format!(
            "WITH last AS (SELECT max(checked_at) AS ok FROM installation_health_checks
            WHERE installation_id=?1 AND checked_at BETWEEN ?3 AND ?2 AND reason='probe_succeeded')
         SELECT (SELECT min(checked_at) FROM installation_health_checks
            WHERE installation_id=?1 AND checked_at BETWEEN coalesce(last.ok+1,?3) AND ?2
              AND reason IN {}),ok FROM last",
            console::FAILURES
        ),
        params![id, now, online.max(now - 86400)],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(first.map(|at| (success.is_some() || at > now - 86400 + 60).then_some(at * 1000)))
}

fn client_tx(
    c: &Connection,
    id: &str,
    at: DateTime<Utc>,
    excluded: Option<&str>,
) -> Result<Option<(String, Value)>, AppError> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Ok(None);
    }
    let stop = INTENTIONAL_STOP_SQL.replace("unixepoch()", "?2");
    let row = c.query_row(&format!(
        "SELECT u.id,t.subdomain FROM installations i
         JOIN installation_notification_state ns ON ns.installation_id=i.id
         JOIN users u ON u.email_normalized=lower(i.owner_email)
         LEFT JOIN installation_client_tunnels t ON t.installation_id=i.id AND t.enabled=1
         WHERE i.id=?3 AND i.lifecycle='active' AND i.client_activated_at IS NOT NULL
           AND ns.monitoring_enabled=1 AND ns.presence_state='online'
           AND i.owner_verified_at IS NOT NULL AND u.status='active' AND u.email_verified_at IS NOT NULL
           AND u.email_normalized IS NOT ?4 COLLATE NOCASE AND NOT {stop}"),
         params![(at-chrono::Duration::seconds(RESTART_WINDOW_SECS)).to_rfc3339(),at.timestamp(),id,excluded],
         |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?))).optional()?;
    let Some((user, subdomain)) = row else {
        return Ok(None);
    };
    let ms = at.timestamp_millis();
    if crate::share_daily::maintenance::overlap(c, id, ms, ms)?.is_some() {
        return Ok(None);
    }
    let label = subdomain
        .filter(|s| share_account::valid_subdomain(s))
        .unwrap_or_else(|| id.chars().take(8).collect());
    Ok(Some((
        user,
        json!({"installationId":id,"clientLabel":label}),
    )))
}

const DOWN: &str = "client_console_down";
const BACK: &str = "client_console_back";

fn market_tx(c: &Connection, id: &str, user: &str, now: i64) -> Result<Option<String>, AppError> {
    Ok(c.query_row("SELECT CASE
        WHEN EXISTS(SELECT 1 FROM online_client_leases r WHERE r.installation_id=?1
          AND r.buyer_id!=?2 AND r.state='active' AND r.activated_at<=?3 AND r.grant_until>?3
          AND r.cutoff_at IS NULL AND r.released_at IS NULL
          AND (r.reclaim_cancelled_at IS NOT NULL OR r.reclaim_effective_at IS NULL OR r.reclaim_effective_at>?3)
          AND NOT EXISTS(SELECT 1 FROM client_market_terminations t WHERE t.installation_id=r.id)) THEN 'rented'
        WHEN EXISTS(SELECT 1 FROM online_client_listings WHERE installation_id=?1
          AND state='listed' AND paused_at IS NULL) THEN 'listed' END",
        params![id,user,now], |r|r.get(0))?)
}

struct Incident {
    notice: String,
    created: i64,
    since: Option<i64>,
    queued: bool,
    recovered: bool,
}

type History = BTreeMap<(String, String), Incident>;

// Outbox order survives restarts and probe retention. object_id alone misses
// all but the first machine of a group.
fn history_tx(c: &Connection) -> Result<History, AppError> {
    let mut history = History::new();
    let mut stmt = c.prepare(
        "SELECT m.id,recipient_user_id,event_kind,unixepoch(created_at),payload_json,
                status IN ('queued','claimed') AND read_at IS NULL AND NOT EXISTS(
                    SELECT 1 FROM market_notification_deliveries d WHERE d.event_id=m.id AND d.status='sent')
         FROM market_notification_outbox m INDEXED BY idx_market_notification_outbox_service
         WHERE object_kind='client_console' AND event_kind IN ('client_console_down','client_console_back')
           AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
         ORDER BY m.rowid")?;
    for row in stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, bool>(5)?,
        ))
    })? {
        let (notice, user, kind, created, raw, queued) = row?;
        let (Some(created), Ok(p)) = (created, serde_json::from_str::<Value>(&raw)) else {
            continue;
        };
        let Some(clients) = p["clients"].as_array() else {
            continue;
        };
        for client in clients {
            let Some(id) = client["installationId"].as_str() else {
                continue;
            };
            let key = (user.clone(), id.to_owned());
            if kind == DOWN {
                history.insert(
                    key,
                    Incident {
                        notice: notice.clone(),
                        created,
                        since: client["sinceMs"].as_i64(),
                        queued,
                        recovered: false,
                    },
                );
            } else if let Some(prior) = history.get_mut(&key)
                && client.get("noticeId").unwrap_or(&p["noticeId"]) == &prior.notice
            {
                prior.recovered = true;
            }
        }
    }
    Ok(history)
}

fn enqueue_tx(
    c: &Connection,
    user: &str,
    kind: &str,
    p: Value,
    at: DateTime<Utc>,
) -> Result<(), AppError> {
    let Some(id) = p["clients"][0]["installationId"]
        .as_str()
        .map(str::to_owned)
    else {
        return Ok(());
    };
    let stamp = at.to_rfc3339();
    enqueue_user_notification_tx(
        c,
        "provider",
        user,
        kind,
        "client_console",
        &id,
        &format!("{kind}:{user}:{id}:{stamp}"),
        p,
        &stamp,
    )
}

#[derive(Default)]
pub(super) struct Monitor {
    pending: Option<bool>,
}

impl Monitor {
    pub(super) fn tick(
        &mut self,
        c: &Connection,
        at: DateTime<Utc>,
        excluded: Option<&str>,
    ) -> Result<(), AppError> {
        let now = at.timestamp();
        let (recent, restore) = scan_tx(c, now, self.pending.is_none())?;
        if recent.is_empty() && !self.pending.unwrap_or(restore) {
            self.pending = Some(false);
            return Ok(());
        }
        // Include even the monitored machines too recently back to notify.
        if console::widespread(c, now)? {
            return Ok(());
        }
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let history = history_tx(&tx)?;
        let mut groups = BTreeMap::<String, Vec<Value>>::new();
        for (id, online) in recent {
            let Some((user, mut client)) = client_tx(&tx, &id, at, excluded)? else {
                continue;
            };
            if history
                .get(&(user.clone(), id.clone()))
                .is_some_and(|prev| !prev.recovered || now - prev.created < 6 * 3600)
            {
                continue;
            }
            let Some(since) = since_tx(&tx, &id, now, online)? else {
                continue;
            };
            client["sinceMs"] = json!(since);
            client["market"] = json!(market_tx(&tx, &id, &user, now)?);
            groups.entry(user).or_default().push(client);
        }
        let mut pending = recoveries_tx(&tx, history, at, excluded)?;
        for (user, clients) in groups {
            if clients.iter().any(|v| {
                v["sinceMs"]
                    .as_i64()
                    .is_none_or(|ms| ms <= (now - 720) * 1000)
            }) {
                enqueue_tx(&tx, &user, DOWN, json!({"clients":clients}), at)?;
                pending = true;
            }
        }
        tx.commit()?;
        self.pending = Some(pending);
        Ok(())
    }
}

// Rebuild each channel's content from current ownership and market state.
// A successful probe after enqueue invalidates this instruction even if
// the same Client has already become unreachable again.
pub(super) fn current_tx(
    c: &Connection,
    item: &Claimed,
    time: &str,
    excluded: Option<&str>,
) -> Result<Option<Value>, AppError> {
    let (Some(clients), Some(created)) = (
        item.payload["clients"].as_array(),
        item.payload["notificationTime"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok()),
    ) else {
        return Ok(None);
    };
    let at = DateTime::parse_from_rfc3339(time)
        .map_err(|_| AppError::Internal("invalid console notice time".into()))?
        .with_timezone(&Utc);
    let now = at.timestamp();
    let recent = recent_tx(c, now)?;
    // After retention, an empty success range cannot disprove an intervening
    // recovery. Only an outstanding notice can still describe that incident.
    let history = (now - created.timestamp() >= 86400)
        .then(|| history_tx(c))
        .transpose()?;
    let mut live = Vec::new();
    for old in clients {
        let Some(id) = old["installationId"].as_str() else {
            continue;
        };
        let Some(&online) = recent.get(id) else {
            continue;
        };
        if history.as_ref().is_some_and(|events| {
            events
                .get(&(item.recipient_user_id.clone(), id.to_owned()))
                .is_none_or(|last| last.recovered || last.notice != item.id)
        }) || online > created.timestamp()
            || c.query_row(
                "SELECT EXISTS(SELECT 1 FROM installation_health_checks WHERE installation_id=?1
             AND checked_at BETWEEN ?2 AND ?3 AND reason='probe_succeeded')",
                params![id, created.timestamp(), now],
                |r| r.get::<_, bool>(0),
            )?
        {
            continue;
        }
        let Some((user, mut client)) = client_tx(c, id, at, excluded)? else {
            continue;
        };
        if user != item.recipient_user_id {
            continue;
        }
        client["sinceMs"] = json!(old["sinceMs"].as_i64());
        client["market"] = json!(market_tx(c, id, &user, now)?);
        live.push(client);
    }
    Ok((!live.is_empty()).then(|| json!({"clients":live})))
}

fn recoveries_tx(
    c: &Connection,
    history: History,
    at: DateTime<Utc>,
    excluded: Option<&str>,
) -> Result<bool, AppError> {
    let now = at.timestamp();
    let mut pending = false;
    let mut groups = BTreeMap::<String, (String, Vec<Value>)>::new();
    for ((user, id), prior) in history {
        if prior.recovered {
            continue;
        }
        if prior.queued {
            pending = true;
            continue;
        }
        let Some((owner, mut client)) = client_tx(c, &id, at, excluded)? else {
            // An offline Client can still recover. A removed or transferred one
            // must not keep the monitor busy or send its old owner a recovery.
            pending |= c.query_row(
                "SELECT EXISTS(SELECT 1 FROM installations i
                JOIN users u ON u.email_normalized=lower(i.owner_email)
                WHERE i.id=?1 AND i.lifecycle='active' AND u.id=?2 AND u.status='active'
                  AND u.email_normalized IS NOT ?3 COLLATE NOCASE)",
                params![id, user, excluded],
                |r| r.get::<_, bool>(0),
            )?;
            continue;
        };
        if owner != user {
            continue;
        }
        let first: Option<i64> = c.query_row(&format!(
            "SELECT min(checked_at) FILTER (WHERE reason='probe_succeeded')
             FROM installation_health_checks WHERE installation_id=?1 AND checked_at BETWEEN ?2 AND ?3
               AND checked_at>=coalesce((SELECT unixepoch(last_recovered_at)
                   FROM installation_notification_state WHERE installation_id=?1),0)
             HAVING count(*) FILTER (WHERE reason='probe_succeeded')>=5
               AND count(*) FILTER (WHERE reason IN {})=0", console::FAILURES),
            params![id, (now-300).max(prior.created+1), now], |r| r.get(0)).optional()?;
        let Some(first) = first else {
            pending = true;
            continue;
        };
        client["sinceMs"] = json!(prior.since);
        client["market"] = json!(market_tx(c, &id, &user, now)?);
        client["recoveredMs"] = json!(first * 1000);
        let (notice, clients) = groups
            .entry(user)
            .or_insert_with(|| (prior.notice.clone(), Vec::new()));
        if *notice != prior.notice {
            client["noticeId"] = json!(prior.notice);
        }
        clients.push(client);
    }
    for (user, (notice, clients)) in groups {
        enqueue_tx(
            c,
            &user,
            BACK,
            json!({"noticeId":notice,"clients":clients}),
            at,
        )?;
    }
    Ok(pending)
}
