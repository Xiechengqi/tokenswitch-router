//! Manual grants and previous free use. The Client's grant map stays private.
use super::*;
use crate::models::{ShareGrantManager, ShareTokenPeriod, ShareUserGrant};
use crate::share_account_identity::{is_share_owner, viewer_has_share_access};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

mod free;
pub(crate) use free::count_tx;
#[cfg(test)]
mod tests;

const DAY: i64 = 86_400_000;
const FIVE_MINUTES: i64 = 300_000;

type Key = (String, String); // Router user id, Share id

struct Access {
    user: String,
    id: String,
    name: String,
    installation: String,
    synced: String,
    free: bool,
    grant: ShareUserGrant,
    usable: bool,
}

impl Access {
    fn key(&self) -> Key {
        (self.user.clone(), self.id.clone())
    }
}

pub(super) fn safe_id(id: &str) -> bool {
    share_account::safe_id(id) && id.parse::<std::net::IpAddr>().is_err()
}

fn name(label: &str) -> &str {
    if share_account::valid_subdomain(label) {
        label
    } else {
        "Share"
    }
}

// A changing usage counter must not change an attempted email's idempotency key.
pub(super) fn share_ids(shares: &Value) -> Value {
    shares
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["id"].as_str())
        .map(Value::from)
        .collect()
}

fn scan_tx(c: &Connection, now: i64, shares: Option<&Value>) -> Result<Vec<Access>, AppError> {
    let filter = if shares.is_some() {
        "share_id IN (SELECT value FROM json_each(?1))"
    } else {
        "?1 IS NULL"
    };
    let mut stmt = c.prepare(&format!("SELECT share_id,coalesce(subdomain,''),installation_id,updated_at,
        owner_email,free_access,user_grants_json FROM shares WHERE {filter}
        AND share_status NOT IN ('deleted','expired') AND user_grants_json!='{{}}' ORDER BY share_id"))?;
    let mut access = Vec::new();
    let mut invalid = false;
    for row in stmt.query_map(params![shares.map(|v| share_ids(v).to_string())], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, bool>(5)?,
            r.get::<_, String>(6)?,
        ))
    })? {
        let (id, label, installation, synced, owner, free, raw) = row?;
        let Ok(grants) = serde_json::from_str::<BTreeMap<String, ShareUserGrant>>(&raw) else {
            invalid = true;
            continue;
        };
        if !safe_id(&id) {
            continue;
        }
        let name = name(&label);
        for (email, grant) in &grants {
            if grant.role != "shareto"
                || grant.manager != ShareGrantManager::Manual
                || !email.eq_ignore_ascii_case(&grant.email)
                || is_share_owner(owner.as_deref(), Some(email))
            {
                continue;
            }
            let user = c
                .query_row(
                    "SELECT id FROM users WHERE email_normalized=lower(?1)
                AND status='active' AND email_verified_at IS NOT NULL",
                    params![email],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            let Some(user) = user.filter(|s| safe_id(s)) else {
                continue;
            };
            // Free access is independent of the manual grant being measured.
            let usable = viewer_has_share_access(None, false, &grants, Some(email), now);
            access.push(Access {
                user,
                id: id.clone(),
                name: name.to_owned(),
                installation: installation.clone(),
                synced: synced.clone(),
                free,
                grant: grant.clone(),
                usable,
            });
        }
    }
    if invalid {
        tracing::warn!("invalid Share grants skipped during notification check");
    }
    Ok(access)
}

#[derive(Default)]
pub(super) struct Monitor<S = bool> {
    seen: BTreeMap<Key, (S, i64)>,
}

impl<S: Eq> Monitor<S> {
    fn observe_states(&mut self, states: impl Iterator<Item = (Key, S)>, now: i64) {
        self.seen = states
            .map(|(key, state)| {
                let since = self
                    .seen
                    .get(&key)
                    .filter(|(previous, _)| previous == &state)
                    .map_or(now, |(_, since)| (*since).min(now));
                (key, (state, since))
            })
            .collect();
    }

    fn since(&self, key: &Key, now: i64, wait: i64) -> Option<i64> {
        let since = self.seen.get(key)?.1;
        (now - since >= wait).then_some(since)
    }
}

impl Monitor {
    fn observe(&mut self, access: &[Access], now: i64) {
        // Dropped, free and market-managed grants also lose their timers.
        self.observe_states(
            access
                .iter()
                .filter(|a| !a.free)
                .map(|a| (a.key(), a.usable)),
            now,
        );
    }

    fn stable_since(&self, a: &Access, now: i64) -> Option<i64> {
        self.since(&a.key(), now, FIVE_MINUTES)
    }
}

const GRANTED: &str = "share_access_granted";
const ENDED: &str = "share_access_ended";
const OBJECT: &str = "share_access";

#[derive(Default)]
struct History {
    usable: bool,
    recent: usize,
    pending: bool,
}

fn history_tx(c: &Connection, now: i64) -> Result<BTreeMap<Key, History>, AppError> {
    let mut history = BTreeMap::<Key, History>::new();
    visit_history_tx(c, [GRANTED, ENDED], None, |key, kind, at, pending| {
        let h = history.entry(key).or_default();
        h.usable = kind == GRANTED;
        h.pending = pending;
        h.recent += usize::from(at > now - DAY);
    })?;
    Ok(history)
}

fn visit_history_tx(
    c: &Connection,
    kinds: [&str; 2],
    recipient: Option<&str>,
    mut visit: impl FnMut(Key, &str, i64, bool),
) -> Result<(), AppError> {
    let scope = if recipient.is_some() {
        "idx_market_notification_outbox_recipient WHERE recipient_user_id=?3"
    } else {
        "idx_market_notification_outbox_service WHERE ?3 IS NULL"
    };
    let mut stmt = c.prepare(&format!("SELECT recipient_user_id,event_kind,created_at,payload_json,
          status IN ('queued','claimed') AND read_at IS NULL AND NOT EXISTS(
            SELECT 1 FROM market_notification_deliveries d WHERE d.event_id=m.id AND d.status='sent')
        FROM market_notification_outbox m INDEXED BY {scope}
          AND object_kind='share_access' AND event_kind IN (?1,?2)
          AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL)
        ORDER BY rowid"))?;
    for row in stmt.query_map(params![kinds[0], kinds[1], recipient], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, bool>(4)?,
        ))
    })? {
        let (user, kind, stamp, raw, pending) = row?;
        let (Ok(at), Ok(payload)) = (
            DateTime::parse_from_rfc3339(&stamp),
            serde_json::from_str::<Value>(&raw),
        ) else {
            continue;
        };
        let Some(shares) = payload["shares"].as_array() else {
            continue;
        };
        for id in shares.iter().filter_map(|s| s["id"].as_str()) {
            visit(
                (user.clone(), id.to_owned()),
                &kind,
                at.timestamp_millis(),
                pending,
            );
        }
    }
    Ok(())
}

impl Access {
    // The earlier of a revocation and expiry explains why access ended.
    // A scheduled quota change alone has no reliable revocation timestamp.
    fn ended(&self, now: i64) -> Option<(i64, bool)> {
        let expiry = self
            .grant
            .policy
            .expires_at
            .filter(|&t| t <= now)
            .map(|t| (t, true));
        let revoked = self
            .grant
            .revoked_at_ms
            .filter(|_| !self.grant.active)
            .map(|t| (t.min(now as u128) as i64, false));
        expiry.into_iter().chain(revoked).min()
    }

    fn due(&self, prior: Option<&History>, since: i64) -> bool {
        if let Some(last) = prior {
            // An unread pending instruction may still be superseded.
            return !last.pending && last.usable != self.usable && last.recent < 4;
        }
        let created = self.grant.created_at_ms.min(since as u128) as i64;
        if created == 0 {
            return false;
        }
        if self.usable {
            created >= since - DAY
        } else {
            self.ended(since)
                .is_some_and(|(end, _)| end >= since - DAY && end >= created + DAY)
        }
    }

    fn change(&self, now: i64) -> Value {
        let mut share = json!({"id": self.id,"name": self.name});
        if self.usable {
            share["expiresAtMs"] = json!(self.grant.policy.expires_at);
            if let Some((unit, limit)) = self.limit() {
                share["unit"] = json!(unit);
                share["limit"] = json!(limit.to_string());
                share["period"] = json!(self.grant.policy.token_period);
            }
        } else {
            share["expired"] = json!(self.ended(now).is_some_and(|(_, expired)| expired));
        }
        share
    }
}

impl Monitor {
    pub(super) fn tick(&mut self, c: &Connection, at: DateTime<Utc>) -> Result<(), AppError> {
        let now = at.timestamp_millis();
        let access = scan_tx(c, now, None)?;
        self.observe(&access, now);
        if access.is_empty() {
            return Ok(());
        }
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let history = history_tx(&tx, now)?;
        let mut groups = Groups::new();
        for a in &access {
            if let Some(quota) = a.quota_tx(&tx, at)? {
                quota.enqueue_tx(&tx, a, at)?;
            }
            if let Some(since) = self.stable_since(a, now)
                && a.due(history.get(&a.key()), since)
            {
                let kind = if a.usable { GRANTED } else { ENDED };
                groups
                    .entry((&a.user, kind))
                    .or_default()
                    .push(a.change(now));
            }
        }
        enqueue_groups_tx(&tx, groups, at)?;
        tx.commit()?;
        Ok(())
    }
}

type Groups<'a> = BTreeMap<(&'a str, &'static str), Vec<Value>>;

fn enqueue_groups_tx(
    c: &Connection,
    groups: Groups<'_>,
    at: DateTime<Utc>,
) -> Result<(), AppError> {
    let stamp = at.to_rfc3339();
    for ((user, kind), shares) in groups {
        let id = shares[0]["id"].as_str().unwrap_or_default();
        enqueue_user_notification_tx(
            c,
            "buyer",
            user,
            kind,
            OBJECT,
            id,
            &format!("{OBJECT}:{kind}:{user}:{id}:{stamp}"),
            json!({"shares":shares}),
            &stamp,
        )?;
    }
    Ok(())
}

const LOW: &str = "share_quota_low";
const FULL: &str = "share_quota_exhausted";

struct Quota {
    kind: &'static str,
    key: String,
    share: Value,
}

impl Access {
    fn limit(&self) -> Option<(&'static str, i128)> {
        let policy = &self.grant.policy;
        if let Some(usd) = &policy.value_quota {
            Some(("picos", usd.limit_picos().ok()?))
        } else {
            Some(("tokens", i128::from(policy.token_limit.filter(|&v| v > 0)?)))
        }
    }

    fn quota_tx(&self, c: &Connection, at: DateTime<Utc>) -> Result<Option<Quota>, AppError> {
        let Some((unit, limit)) = self.limit().filter(|_| self.usable) else {
            return Ok(None);
        };
        let g = &self.grant;
        let usage = match crate::store::share_value_quotas::grant_consumption(
            c,
            &self.installation,
            &self.id,
            &g.email.to_ascii_lowercase(),
            g,
            &self.synced,
            at,
        ) {
            Ok(Some(v)) => v,
            Ok(None) | Err(AppError::Conflict(_) | AppError::BadRequest(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        if !(0..=FIVE_MINUTES).contains(&at.timestamp_millis().saturating_sub(usage.synced)) {
            return Ok(None);
        }
        let Some(kind) = crate::share_market::rentals::quota_notice_kind(usage.used, limit) else {
            return Ok(None);
        };
        if kind == LOW && g.policy.token_period == ShareTokenPeriod::Day {
            return Ok(None);
        }
        // Account window ids may contain private provider references.
        let window = hex::encode(Sha256::digest(&usage.window_id));
        let key = format!("{OBJECT}:{}:{}:{unit}:{limit}:{window}", self.user, self.id);
        if kind == LOW && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM market_notification_outbox INDEXED BY idx_market_notification_outbox_service
             WHERE object_kind='share_access' AND object_id=?1 AND event_kind='share_quota_exhausted'
               AND recipient_user_id=?2 AND dedupe_key=?3
               AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL))",
            params![self.id,self.user,format!("{key}:{FULL}")], |r|r.get::<_,bool>(0))? {
            return Ok(None)
        }
        let mut share = self.change(at.timestamp_millis());
        share["used"] = json!(usage.used.to_string());
        share["resetsAtMs"] = json!(usage.end);
        Ok(Some(Quota {
            kind,
            key: format!("{key}:{kind}"),
            share,
        }))
    }
}

impl Quota {
    fn enqueue_tx(&self, c: &Connection, a: &Access, at: DateTime<Utc>) -> Result<(), AppError> {
        // Release only an unseen, superseded event's unique key. Its delivery
        // attempts remain attached to the old event.
        c.execute(
            "UPDATE market_notification_outbox SET dedupe_key='superseded:'||id
            WHERE object_kind='share_access' AND dedupe_key=?1
              AND delivered_channels='superseded' AND read_at IS NULL",
            params![self.key],
        )?;
        enqueue_user_notification_tx(
            c,
            "buyer",
            &a.user,
            self.kind,
            OBJECT,
            &a.id,
            &self.key,
            json!({"shares":[self.share]}),
            &at.to_rfc3339(),
        )
    }
}

// claim_tx supplies this from the outbox, overwriting any payload field.
pub(super) fn is_notice(item: &Claimed) -> bool {
    item.payload["notificationObjectKind"] == OBJECT
}

pub(super) fn is_rental_quota(item: &Claimed) -> bool {
    item.payload["notificationObjectKind"] == "share_subscription"
        && matches!(item.event_kind.as_str(), LOW | FULL)
}

pub(super) fn current_tx(
    c: &Connection,
    item: &Claimed,
    time: &str,
) -> Result<Option<Value>, AppError> {
    let at = DateTime::parse_from_rfc3339(time)
        .map_err(|_| AppError::Internal("invalid Share notice time".into()))?
        .to_utc();
    let now = at.timestamp_millis();
    // A sibling channel may already have removed some members of this group.
    let saved;
    let old = if item.payload["shares"]
        .as_array()
        .is_some_and(|s| s.len() > 1)
    {
        let raw: String = c.query_row(
            "SELECT payload_json FROM market_notification_outbox
            WHERE id=?1 AND object_kind='share_access'",
            params![item.id],
            |r| r.get(0),
        )?;
        saved = serde_json::from_str::<Value>(&raw).unwrap_or_default();
        &saved["shares"]
    } else {
        &item.payload["shares"]
    };
    let Some(original) = old.as_array() else {
        return Ok(None);
    };
    let free_notice = matches!(item.event_kind.as_str(), free::ENDED | free::LISTED);
    let live = if free_notice {
        free::current_tx(c, item, old, now)?
    } else {
        current_grants_tx(c, item, old, at)?
    };
    if live.is_empty() {
        return Ok(None);
    }
    // Keep the original bell snapshot for surviving Shares, even when prices
    // or the rest of the market have changed since the notice was queued.
    if live.len() < original.len() {
        let kept = if free_notice {
            json!({"shares": original.iter().filter(|s| live.iter().any(|v| v["id"] == s["id"])).collect::<Vec<_>>()})
        } else {
            json!({"shares":live})
        };
        c.execute("UPDATE market_notification_outbox SET payload_json=?2,object_id=?3
            WHERE id=?1 AND object_kind='share_access' AND read_at IS NULL AND status IN ('queued','claimed')
              AND NOT EXISTS(SELECT 1 FROM market_notification_deliveries WHERE event_id=?1
                    AND status IN ('sent','claimed','uncertain'))",
            params![item.id,kept.to_string(),live[0]["id"].as_str()])?;
    }
    Ok(Some(json!({"shares":live})))
}

fn current_grants_tx(
    c: &Connection,
    item: &Claimed,
    old: &Value,
    at: DateTime<Utc>,
) -> Result<Vec<Value>, AppError> {
    let now = at.timestamp_millis();
    let mut live = Vec::new();
    for a in scan_tx(c, now, Some(old))? {
        if a.user != item.recipient_user_id {
            continue;
        }
        match item.event_kind.as_str() {
            GRANTED | ENDED if !a.free && a.usable == (item.event_kind == GRANTED) => {
                live.push(a.change(now));
            }
            LOW | FULL => {
                if let Some(q) = a.quota_tx(c, at)?
                    && q.kind == item.event_kind
                    && item.payload["notificationEventKey"] == q.key
                {
                    live.push(q.share);
                }
            }
            _ => {}
        }
    }
    Ok(live)
}
