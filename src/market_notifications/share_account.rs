//! Share owners can repair a provider sign-in only on the Client that owns it.
use super::*;
use crate::token_market::listing_notices::share_label;

#[cfg(test)]
mod tests;

const LOGIN: &str = "('provider_auth','provider_missing_credential','provider_invalid_config')";

#[derive(Serialize, Deserialize)]
struct Share {
    id: String,
    name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    provider_id: String,
    name: String,
    since_ms: i64,
    shares: Vec<Share>,
}

struct Failure {
    account: Account,
    confirmed: i64,
    last_success: Option<i64>,
}

// Drive the join from the last three hours of slots, even on a large installation.
fn recent_tx(c: &Connection, now: i64) -> Result<Vec<(String, String, String)>, AppError> {
    Ok(c.prepare(&format!(
        "SELECT DISTINCT u.id,s.installation_id,h.provider_id
         FROM share_model_health_slots h INDEXED BY idx_share_model_health_slots_retention
         CROSS JOIN shares s ON s.share_id=h.share_id
         CROSS JOIN users u ON u.email_normalized=s.owner_email
         WHERE h.slot_start BETWEEN ?1 AND ?2 AND h.status!='pending'
           AND h.outcome='failure' AND h.reason_code IN {LOGIN}
           AND h.checked_at BETWEEN ?2-5400 AND ?2 AND h.provider_id!=''
           AND s.share_status='active' AND u.status='active' AND u.email_verified_at IS NOT NULL
         ORDER BY 1,2,3"
    ))?
    .query_map(params![now - 10800, now], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?
    .collect::<crate::db::Result<_>>()?)
}

pub(super) fn safe_id(id: &str) -> bool {
    !id.trim().is_empty() && !id.contains('@') && !id.contains(char::is_control)
}

fn shares_tx(
    c: &Connection,
    user: &str,
    installation: &str,
    provider: &str,
) -> Result<Vec<Share>, AppError> {
    let mut stmt = c.prepare(
        "SELECT s.share_id,s.share_name,coalesce(s.subdomain,'') FROM shares s
         JOIN users u ON u.email_normalized=s.owner_email
         WHERE s.installation_id=?1 AND s.share_status='active'
           AND u.id=?2 AND u.status='active' AND u.email_verified_at IS NOT NULL
           AND EXISTS(SELECT 1 FROM share_bindings b WHERE b.share_id=s.share_id AND b.provider_id=?3
               AND CASE b.app_type WHEN 'claude' THEN s.enabled_claude WHEN 'codex' THEN s.enabled_codex
                                   WHEN 'gemini' THEN s.enabled_gemini END=1)
         ORDER BY s.share_id")?;
    let mut shares = stmt
        .query_map(params![installation, user, provider], |r| {
            Ok(Share {
                id: r.get(0)?,
                name: share_label(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?),
            })
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    shares.retain(|s| safe_id(&s.id));
    Ok(shares)
}

fn used_tx(c: &Connection, user: &str, ids: &str, now: i64) -> Result<bool, AppError> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM json_each(?1) s WHERE
            EXISTS(SELECT 1 FROM share_request_logs WHERE share_id=s.value AND is_health_check=0
                   AND created_at BETWEEN ?2-14*86400 AND ?2)
         OR EXISTS(SELECT 1 FROM token_market_listings WHERE share_id=s.value AND seller=?3
                   AND applied_ms IS NOT NULL AND retired_ms IS NULL AND (expires_ms IS NULL OR expires_ms>?2*1000))
         OR EXISTS(SELECT 1 FROM share_daily_offers WHERE share_id=s.value AND provider_user_id=?3
                   AND status!='closed' AND status='active')
         OR EXISTS(SELECT 1 FROM share_market_listings WHERE share_id=s.value AND owner_user_id=?3
                   AND status='active' AND deleted_at IS NULL))",
        params![ids,now,user], |r| r.get(0),
    )?)
}

fn ids(shares: &[Share]) -> String {
    json!(shares.iter().map(|s| &s.id).collect::<Vec<_>>()).to_string()
}

// request_verified replaces a failure in the same slot. Never follow superseded_observation_id.
fn success_tx(
    c: &Connection,
    ids: &str,
    provider: &str,
    now: i64,
    after: i64,
) -> Result<Option<i64>, AppError> {
    // The five-minute grace on either side of a half hour only lets
    // neighbouring slots overlap. Seek backwards per Share, even on day 400.
    Ok(c.query_row(
        "SELECT max((SELECT max(checked_at) FROM (
             SELECT checked_at FROM share_model_health_slots
             WHERE share_id=s.value AND provider_id=?2 AND status!='pending'
               AND slot_start>=?4-2100 AND outcome='success' AND checked_at>?4 AND checked_at<=?3
             ORDER BY slot_start DESC LIMIT 2
         ))) FROM json_each(?1) s",
        params![ids, provider, now, after],
        |r| r.get(0),
    )?)
}

fn failure_tx(
    c: &Connection,
    user: &str,
    installation: &str,
    provider: &str,
    now: i64,
) -> Result<Option<Failure>, AppError> {
    if !safe_id(installation) || !safe_id(provider) {
        return Ok(None);
    }
    let shares = shares_tx(c, user, installation, provider)?;
    let Some(first) = shares.first() else {
        return Ok(None);
    };
    let ids = ids(&shares);
    if !used_tx(c, user, &ids, now)? {
        return Ok(None);
    }
    let last_success = success_tx(c, &ids, provider, now, -1)?;
    // A shared probe may be projected to many Shares. Start the wait at the
    // first completed check of the second distinct slot, never at slot_start.
    let mut stmt = c.prepare(&format!(
        "SELECT min(h.checked_at),coalesce(h.provider_name,''),max(max(h.checked_at)) OVER ()
         FROM json_each(?1) s CROSS JOIN share_model_health_slots h ON h.share_id=s.value
         WHERE h.provider_id=?2 AND h.outcome='failure' AND h.status!='pending'
           AND h.slot_start>=?3-2100 AND h.reason_code IN {LOGIN} AND h.checked_at>?3 AND h.checked_at<=?4
         GROUP BY h.slot_start ORDER BY min(h.checked_at),h.slot_start LIMIT 2"))?;
    let rows = stmt
        .query_map(
            params![ids, provider, last_success.unwrap_or(-1), now],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )?
        .collect::<crate::db::Result<Vec<_>>>()?;
    let [(since, name, latest), (second, _, _)] = rows.as_slice() else {
        return Ok(None);
    };
    if *latest < now - 5400 {
        return Ok(None);
    }
    Ok(Some(Failure {
        confirmed: *second,
        last_success,
        account: Account {
            provider_id: provider.to_owned(),
            name: share_label(name, &first.name),
            since_ms: since * 1000,
            shares,
        },
    }))
}

const FAILED: &str = "share_account_failed";

fn covered_tx(c: &Connection, user: &str, account: &Account) -> Result<bool, AppError> {
    let Some(since) = DateTime::from_timestamp_millis(account.since_ms) else {
        return Ok(true);
    };
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM market_notification_outbox m
         WHERE recipient_user_id=?1 AND audience='provider' AND created_at>=?2
           AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
           AND ((event_kind='token_listing_stopped' AND object_id IN (SELECT value FROM json_each(?3))
                 AND payload_json->>'reason' IN ('account_refused','provider_unavailable'))
             OR (event_kind='share_daily_down' AND (payload_json->>'shareId' IN (SELECT value FROM json_each(?3))
                 OR EXISTS(SELECT 1 FROM json_each(m.payload_json,'$.items') i
                           WHERE i.value->>'shareId' IN (SELECT value FROM json_each(?3)))))))",
        params![user, since.to_rfc3339(), ids(&account.shares)],
        |r| r.get(0),
    )?)
}

fn due_tx(
    c: &Connection,
    user: &str,
    installation: &str,
    failure: &Failure,
    now: i64,
) -> Result<bool, AppError> {
    let previous = c
        .query_row(
            "SELECT unixepoch(created_at) FROM market_notification_outbox m
         WHERE object_kind='share_account' AND object_id=?1 AND event_kind='share_account_failed'
           AND recipient_user_id=?2 AND json_valid(m.payload_json)
           AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
           AND EXISTS(SELECT 1 FROM json_each(m.payload_json,'$.accounts') a
                                              WHERE a.value->>'providerId'=?3)
         ORDER BY created_at DESC LIMIT 1",
            params![installation, user, failure.account.provider_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    // Retention can move the apparent first failure. Only a later success
    // proves a second incident, even if all the old slots have disappeared.
    if let Some(at) = previous
        && (now - at < 6 * 3600 || failure.last_success.is_none_or(|ok| ok <= at))
    {
        return Ok(false);
    }
    Ok(!covered_tx(c, user, &failure.account)?)
}

fn client_tx(c: &Connection, installation: &str, now: i64) -> Result<Option<Value>, AppError> {
    let row = c
        .query_row(
            "SELECT t.subdomain FROM installations i
         LEFT JOIN installation_client_tunnels t ON t.installation_id=i.id AND t.enabled=1
         LEFT JOIN installation_notification_state n ON n.installation_id=i.id
         WHERE i.id=?1 AND i.lifecycle='active' AND unixepoch(i.last_seen_at)>=?2-5400
           AND coalesce(n.presence_state,'unknown') NOT IN ('offline','recovering')",
            params![installation, now],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?;
    let Some(subdomain) = row else {
        return Ok(None);
    };
    let subdomain = subdomain.filter(|s| valid_subdomain(s));
    let label = subdomain
        .clone()
        .unwrap_or_else(|| installation.chars().take(8).collect());
    Ok(Some(
        json!({"installationId":installation,"clientLabel":label,"clientSubdomain":subdomain}),
    ))
}

pub(super) fn valid_subdomain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

#[derive(Default)]
pub(super) struct Monitor {
    idle: bool,
}

impl Monitor {
    pub(super) fn tick(&mut self, c: &Connection, at: DateTime<Utc>) -> Result<(), AppError> {
        let now = at.timestamp();
        let recent = recent_tx(c, now)?;
        if recent.is_empty() && self.idle {
            return Ok(());
        }
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut groups = std::collections::BTreeMap::new();
        for (user, installation, provider) in recent {
            if let Some(failure) = failure_tx(&tx, &user, &installation, &provider, now)?
                && due_tx(&tx, &user, &installation, &failure, now)?
            {
                groups
                    .entry((user, installation))
                    .or_insert_with(Vec::new)
                    .push(failure);
            }
        }
        let mut check_recovery = !self.idle;
        for ((user, installation), failures) in groups {
            // Wait ten minutes from the first confirmed incident. Include the
            // other accounts confirmed during that window in the same notice.
            if !failures.iter().any(|f| f.confirmed <= now - 600) {
                continue;
            }
            let Some(mut payload) = client_tx(&tx, &installation, now)? else {
                continue;
            };
            // due_tx deduplicates incidents in this transaction. An unseen,
            // superseded notice must leave room for a new enqueue.
            let key = format!(
                "share_account:{installation}:{user}:{}:{now}",
                failures[0].account.provider_id
            );
            payload["accounts"] = json!(failures.iter().map(|f| &f.account).collect::<Vec<_>>());
            enqueue_user_notification_tx(
                &tx,
                "provider",
                &user,
                FAILED,
                "share_account",
                &installation,
                &key,
                payload,
                &at.to_rfc3339(),
            )?;
            check_recovery = true;
        }
        let pending = check_recovery && recoveries_tx(&tx, at)?;
        tx.commit()?;
        self.idle = !pending;
        Ok(())
    }
}

// The outbox remains the historical bell and deduplication record. Build fresh
// external content on every channel claim, including retries of a smaller group.
pub(super) fn current_tx(
    c: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<Option<Value>, AppError> {
    let p = &item.payload;
    let (Some(installation), Some(created), Some(accounts)) = (
        p["installationId"].as_str().filter(|s| safe_id(s)),
        p["notificationTime"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok()),
        p["accounts"].as_array(),
    ) else {
        return Ok(None);
    };
    let now = DateTime::parse_from_rfc3339(time)
        .map_err(|_| AppError::Internal("invalid account notice time".into()))?
        .timestamp();
    let Some(mut payload) = client_tx(c, installation, now)? else {
        return Ok(None);
    };
    let user = &item.recipient_user_id;
    let mut live = Vec::new();
    for old in accounts {
        let Some(provider) = old["providerId"].as_str() else {
            continue;
        };
        let Some(mut failure) = failure_tx(c, user, installation, provider, now)? else {
            continue;
        };
        if failure
            .last_success
            .is_some_and(|at| at >= created.timestamp())
        {
            continue;
        }
        let old_shares = old["shares"].as_array().map_or(&[][..], Vec::as_slice);
        if !failure
            .account
            .shares
            .iter()
            .any(|s| old_shares.iter().any(|v| v["id"] == s.id))
        {
            continue;
        }
        if let Some(since) = old["sinceMs"].as_i64() {
            failure.account.since_ms = since;
        }
        if !covered_tx(c, user, &failure.account)? {
            live.push(failure.account);
        }
    }
    if live.is_empty() {
        return Ok(None);
    }
    payload["accounts"] = json!(live);
    Ok(Some(payload))
}

const OK: &str = "share_account_ok";

// Restore pending recoveries at startup, including outages with no fresh
// failure in the three-hour window. Never turn missing evidence into success.
fn recoveries_tx(c: &Connection, at: DateTime<Utc>) -> Result<bool, AppError> {
    let rows = c
        .prepare(
            "SELECT id,recipient_user_id,object_id,unixepoch(created_at),payload_json,
                status IN ('queued','claimed') AND read_at IS NULL
         FROM market_notification_outbox m INDEXED BY idx_market_notification_outbox_service
         WHERE object_kind='share_account' AND event_kind='share_account_failed'
           AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
           AND NOT EXISTS(SELECT 1 FROM market_notification_outbox ok
                          WHERE ok.dedupe_key='share_account_ok:'||m.id)",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, bool>(5)?,
            ))
        })?
        .collect::<crate::db::Result<Vec<_>>>()?;
    let mut pending = false;
    'notice: for (id, user, installation, created, raw, queued) in rows {
        if queued {
            pending = true;
            continue;
        }
        let Ok(mut p) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(raw_accounts) = p.get_mut("accounts") else {
            continue;
        };
        let Ok(accounts) = serde_json::from_value::<Vec<Account>>(raw_accounts.take()) else {
            continue;
        };
        let mut recovered = Vec::new();
        for mut account in accounts {
            account.shares = shares_tx(c, &user, &installation, &account.provider_id)?;
            if account.shares.is_empty() {
                continue;
            }
            if success_tx(
                c,
                &ids(&account.shares),
                &account.provider_id,
                at.timestamp(),
                created,
            )?
            .is_none()
            {
                pending = true;
                continue 'notice;
            }
            recovered.push(account);
        }
        if !recovered.is_empty() {
            p["accounts"] = json!(recovered);
            enqueue_user_notification_tx(
                c,
                "provider",
                &user,
                OK,
                "share_account",
                &installation,
                &format!("share_account_ok:{id}"),
                p,
                &at.to_rfc3339(),
            )?;
        }
    }
    Ok(pending)
}
