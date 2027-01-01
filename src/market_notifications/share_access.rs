//! Personal limits, manual grants and previous free use. The grant map stays private.
use super::*;
use crate::models::{ShareGrantManager, ShareTokenPeriod, ShareUpstreamQuota, ShareUserGrant};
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
    own: bool,
    grant: ShareUserGrant,
    usable: bool,
}

impl Access {
    fn key(&self) -> Key {
        (self.user.clone(), self.id.clone())
    }
}

pub(crate) fn safe_id(id: &str) -> bool {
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
            if !email.eq_ignore_ascii_case(&grant.email) {
                continue;
            }
            let own = is_share_owner(owner.as_deref(), Some(email));
            if own {
                // Public access doesn't remove an explicit personal limit.
                if grant.role != "owner"
                    || grant.manager != ShareGrantManager::Owner
                    || !grant.active
                    || grant.policy.expires_at.is_some_and(|t| t <= now)
                    || grant
                        .pending_value_quota
                        .as_ref()
                        .is_some_and(|p| !p.retain_access)
                    || (grant.policy.value_quota.is_none()
                        && grant.policy.token_limit.unwrap_or(0) == 0)
                {
                    continue;
                }
            } else if grant.role != "shareto" || grant.manager != ShareGrantManager::Manual {
                continue;
            }
            let user = c
                .query_row(
                    "SELECT id FROM users WHERE email_normalized=lower(?1)
                AND status='active' AND email_verified_at IS NOT NULL",
                    params![email],
                    |r| r.get::<_, String>(0),
                )
                .optional();
            let user = match user {
                Err(_) if own => {
                    invalid = true;
                    continue;
                }
                user => user?,
            };
            let Some(user) = user.filter(|s| safe_id(s)) else {
                continue;
            };
            // Free access is independent of the manual grant being measured.
            let usable = own || viewer_has_share_access(None, false, &grants, Some(email), now);
            access.push(Access {
                user,
                id: id.clone(),
                name: name.to_owned(),
                installation: installation.clone(),
                synced: synced.clone(),
                free,
                own,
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
                .filter(|a| !a.free && !a.own)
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
        let history = if self.seen.is_empty() {
            BTreeMap::new()
        } else {
            history_tx(&tx, now)?
        };
        let mut groups = Groups::new();
        let mut failed = false;
        for a in &access {
            let result = a
                .quota_tx(&tx, at, None)
                .and_then(|q| q.map_or(Ok(()), |q| q.enqueue_tx(&tx, a, at)));
            if a.own {
                // One missing projection or unreadable descriptor must not
                // roll back other recipients' notifications.
                failed |= result.is_err();
                continue;
            }
            result?;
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
        if failed {
            tracing::warn!("Share owner limit notice check deferred");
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
    // Limits are decimal i128 values. Compare them losslessly from the key,
    // without decoding historical bell snapshots or using SQLite REAL.
    fn already_notified_tx(
        &self,
        c: &Connection,
        scope: &str,
        kind: &str,
        limit: i128,
        recheck: Option<&Claimed>,
    ) -> Result<bool, AppError> {
        // Exhaustion also covers the low warning up to that same limit.
        let mut stmt = c.prepare(
            "SELECT dedupe_key FROM market_notification_outbox m
             INDEXED BY idx_market_notification_outbox_service
             WHERE object_kind='share_access' AND object_id=?1 AND recipient_user_id=?2
               AND event_kind IN (?3,'share_quota_exhausted') AND instr(dedupe_key,?4)=1
               AND m.id IS NOT ?5
               AND (delivered_channels IS NOT 'superseded' OR read_at IS NOT NULL
                    OR m.status='sent' OR sent_at IS NOT NULL
                    OR EXISTS(SELECT 1 FROM market_notification_deliveries d
                              WHERE d.event_id=m.id AND d.status='sent'))",
        )?;
        for row in stmt.query_map(
            params![self.id, self.user, kind, scope, recheck.map(|i| &i.id)],
            |r| r.get::<_, String>(0),
        )? {
            if row?
                .strip_prefix(scope)
                .and_then(|s| s.split_once(':'))
                .and_then(|(v, _)| v.parse::<i128>().ok())
                .is_none_or(|v| v >= limit)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn limit(&self) -> Option<(&'static str, i128)> {
        let policy = &self.grant.policy;
        if let Some(usd) = &policy.value_quota {
            Some(("picos", usd.limit_picos().ok()?))
        } else {
            Some(("tokens", i128::from(policy.token_limit.filter(|&v| v > 0)?)))
        }
    }

    fn quota_tx(
        &self,
        c: &Connection,
        at: DateTime<Utc>,
        recheck: Option<&Claimed>,
    ) -> Result<Option<Quota>, AppError> {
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
        let kind = crate::share_market::rentals::quota_notice_kind(usage.used, limit);
        let kind = if self.own
            && recheck.is_some_and(|item| item.event_kind == LOW)
            && usage.used >= limit - limit / 4
            && usage.used < limit
        {
            LOW
        } else if let Some(kind) = kind {
            kind
        } else {
            return Ok(None);
        };
        if kind == LOW && g.policy.token_period == ShareTokenPeriod::Day {
            return Ok(None);
        }
        // Account window ids may contain private provider references.
        let window = hex::encode(Sha256::digest(&usage.window_id));
        if self.own {
            let scope = format!("{OBJECT}:own:{}:{}:{unit}:{window}:", self.user, self.id);
            let key = format!("{scope}{limit}:{kind}");
            if recheck.is_some_and(|i| i.payload["notificationEventKey"] != key)
                || self.already_notified_tx(c, &scope, kind, limit, recheck)?
            {
                return Ok(None);
            }
            let mut share = json!({"id":self.id, "name":self.name, "own":true, "unit":unit,
                "limit":limit.to_string(), "used":usage.used.to_string(), "resetsAtMs":usage.end});
            if !account_available_tx(c, &self.id, at, &mut share)? {
                return Ok(None);
            }
            return Ok(Some(Quota { kind, key, share }));
        }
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

fn account_blocked(quota: Option<&ShareUpstreamQuota>, reported: bool, at: DateTime<Utc>) -> bool {
    let Some(q) = quota else {
        return reported;
    };
    crate::share_daily::five_hour_full(q, at.timestamp_millis())
        || (q.blocked_scope.as_deref() != Some("model_family")
            && crate::store::reported_quota_block_is_active(q, reported, at))
}

// Only read metadata for a new warning or a live delivery. Missing window
// denotes a source without account quotas, null denotes an unreadable quota.
fn account_available_tx(
    c: &Connection,
    id: &str,
    at: DateTime<Utc>,
    share: &mut Value,
) -> Result<bool, AppError> {
    let now = at.timestamp_millis();
    share["accountReady"] = json!(false);
    let (bindings, runtimes, providers, source) = c.query_row(
        "SELECT coalesce(bindings_json,'{}'),coalesce(app_runtimes_json,'{}'),
                coalesce(app_providers_json,'{}'),market_source_json FROM shares WHERE share_id=?1",
        params![id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        },
    )?;
    let (Ok(bindings), Ok(runtimes), Ok(providers), Ok(source)) = (
        serde_json::from_str(&bindings),
        serde_json::from_str(&runtimes),
        serde_json::from_str(&providers),
        source.as_deref().map(serde_json::from_str).transpose(),
    ) else {
        return Err(AppError::Internal("invalid Share quota metadata".into()));
    };
    if crate::provider_presentation::is_custom(&bindings, &providers, source.as_ref()) {
        return Ok(true);
    }
    let accounts = crate::subscription_usage::accounts(&bindings, &runtimes, &providers);
    if let [a] = accounts.as_slice() {
        if a.provider_type.starts_with("codebuddy")
            || a.quota.is_some_and(|q| q.provider_usage.is_some())
        {
            return Ok(true);
        }
        if a.consistent
            && a.apps.len() == bindings.values().filter(|id| !id.trim().is_empty()).count()
            && let Some(q) = a.quota
            && let Some(w) = crate::share_daily::account_window(q, now)
            && a.simultaneous
                .iter()
                .all(|other| crate::share_daily::account_window(other, now) == Some(w))
        {
            if w.used_percent >= 100.0 {
                return Ok(false);
            }
            // The newest long window supplies the number. Any bound App can
            // still report an active account limit, even in an older reading.
            let blocked = a.apps.iter().any(|app| {
                let runtime = crate::share_market::app_runtime(&runtimes, app);
                let provider = crate::share_market::app_provider_candidates(&providers, app)
                    .iter()
                    .find(|p| p.id == bindings[app]);
                runtime.is_some_and(|r| {
                    account_blocked(r.quota.as_ref(), r.quota_blocked == Some(true), at)
                }) || provider.is_some_and(|p| account_blocked(p.quota.as_ref(), false, at))
            });
            share["accountReady"] = json!(!blocked);
            share["accountWindow"] = json!(w.name);
            share["remainingPercent"] = json!((100.0 - w.used_percent).round().max(1.0) as i64);
            share["observedMs"] = json!(w.observed_ms);
            share["accountResetsAtMs"] = json!(w.resets_at_ms);
            return Ok(true);
        }
    }
    share["accountWindow"] = Value::Null;
    Ok(true)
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
            if a.own { "provider" } else { "buyer" },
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

pub(super) fn is_own(item: &Claimed) -> bool {
    is_notice(item)
        && matches!(item.event_kind.as_str(), LOW | FULL)
        && item.payload["shares"]
            .as_array()
            .is_some_and(|shares| shares.len() == 1 && shares[0]["own"].as_bool() == Some(true))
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
        match current_grants_tx(c, item, old, at) {
            Err(_) if is_own(item) => {
                tracing::warn!("Share owner limit notice recheck failed");
                return Ok(None);
            }
            result => result?,
        }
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
            GRANTED | ENDED if !a.own && !a.free && a.usable == (item.event_kind == GRANTED) => {
                live.push(a.change(now));
            }
            LOW | FULL => {
                if a.own == is_own(item)
                    && let Some(q) = a.quota_tx(c, at, Some(item))?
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
