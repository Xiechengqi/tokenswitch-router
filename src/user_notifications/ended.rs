//! Bell history only. A delivery can be obsolete for many reasons that do not
//! prove an incident ended. Missing evidence must leave the original row alone.
use super::Viewer;
use crate::db::{self, Connection, Row};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const DAY_MS: i64 = 86_400_000;
type Position = (DateTime<Utc>, i64);

// Feed sorting rounds to milliseconds. For a later event, use the full
// precision of the original timestamp before breaking a tie with rowid.
fn source_time(value: db::types::Value) -> Option<DateTime<Utc>> {
    match value {
        db::types::Value::Integer(ms) => DateTime::from_timestamp_millis(ms),
        db::types::Value::Text(at) => DateTime::parse_from_rfc3339(&at)
            .ok()
            .map(|t| t.to_utc())
            .or_else(|| {
                chrono::NaiveDateTime::parse_from_str(&at, "%F %T%.f")
                    .ok()
                    .map(|t| t.and_utc())
            }),
        _ => None,
    }
}

struct Notice {
    id: String,
    kind: String,
    object: String,
    payload: Value,
    scope: String,
    position: Option<Position>,
    dedupe: String,
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum Rule {
    Daily,
    ListingExpiring,
    Key,
    Claim,
    Access,
    Voucher,
    Maintenance,
    Lease,
    Pool,
    Listing,
    Verification,
    Contract,
    Topup,
    Offline,
    Resolved,
}

// One allowlist for SQL candidate selection and the expected source/object.
// An event with a familiar name but a different object is not evidence.
#[rustfmt::skip]
const RULES: &[(&str, &str, &str, Rule)] = &[
    ("operator_alert_resolved", "owner", "incident", Rule::Resolved),
    ("client_offline", "user", "client", Rule::Offline),
    ("client_workspace_ready", "user", "client_lease", Rule::Lease),
    ("client_lease_reclaim_scheduled", "user", "client_lease", Rule::Lease),
    ("client_lease_expiring", "market", "client_lease", Rule::Lease),
    ("client_price_increase", "market", "client_lease", Rule::Lease),
    ("client_lease_down", "market", "client_lease", Rule::Lease),
    ("client_lease_exit_free", "market", "client_lease", Rule::Lease),
    ("client_ai_unreachable", "market", "client_lease", Rule::Lease),
    ("client_lease_changed", "market", "client_lease", Rule::Lease),
    ("share_daily_down", "market", "share_daily", Rule::Daily),
    ("share_listing_expiring", "market", "share_daily", Rule::ListingExpiring),
    ("share_daily_exit_available", "market", "share_daily", Rule::Daily),
    ("share_daily_renewal", "market", "share_daily", Rule::Daily),
    ("share_daily_renewal_short", "market", "share_daily", Rule::Daily),
    ("share_daily_paused", "market", "share_daily", Rule::Daily),
    ("share_daily_quota_low", "market", "share_daily", Rule::Daily),
    ("share_daily_quota_used", "market", "share_daily", Rule::Daily),
    ("token_key_limit_low", "market", "token_key", Rule::Key),
    ("token_key_limit_used", "market", "token_key", Rule::Key),
    ("token_claim", "market", "token_order", Rule::Claim),
    ("share_daily_claim", "market", "share_daily", Rule::Claim),
    ("market_access_requested", "market", "market_access_request", Rule::Access),
    ("voucher_order_updated", "market", "voucher_order", Rule::Voucher),
    ("market_maintenance", "market", "market_maintenance", Rule::Maintenance),
    ("share_pool_reached", "market", "share_pool", Rule::Pool),
    ("token_listing_stopped", "market", "token_listing", Rule::Listing),
    ("token_listing_resumed", "market", "token_listing", Rule::Listing),
    ("token_source_expiring", "market", "token_verification", Rule::Verification),
    ("wallet_low_runway", "market", "platform_contract", Rule::Contract),
    ("renewal_upcoming_shortfall", "market", "platform_contract", Rule::Contract),
    ("contract_suspended", "market", "platform_contract", Rule::Contract),
    ("contract_terminating_soon", "market", "platform_contract", Rule::Contract),
    ("topup_review_required", "market", "topup", Rule::Topup),
    ("topup_payment_not_found", "market", "topup", Rule::Topup),
];

fn rule(scope: &str, kind: &str) -> Option<(&'static str, Rule)> {
    RULES
        .iter()
        .find(|&&(name, source, _, _)| name == kind && source == scope)
        .map(|&(_, _, object, group)| (object, group))
}

// Each lookup binds one set, never a parameter per notice. Drop a failed
// lookup as a unit and warn once per request without logging SQL or values.
struct Reader<'a> {
    c: &'a Connection,
    failed: bool,
}

impl Reader<'_> {
    fn rows<T>(
        &mut self,
        sql: &str,
        keys: &HashSet<impl Serialize>,
        recipient: Option<&str>,
        read: impl FnMut(&Row<'_>) -> db::Result<T>,
    ) -> Vec<T> {
        if keys.is_empty() {
            return Vec::new();
        }
        let mut args = vec![serde_json::to_string(keys).expect("strings and integer keys")];
        if let Some(user) = recipient {
            args.push(user.to_owned());
        }
        let rows = self
            .c
            .prepare(sql)
            .and_then(|mut stmt| stmt.query_map(args, read)?.collect());
        rows.unwrap_or_else(|_| {
            self.failed = true;
            Vec::new()
        })
    }

    fn by_id<T>(
        &mut self,
        sql: &str,
        ids: &HashSet<&str>,
        recipient: Option<&str>,
        read: impl Fn(&Row<'_>) -> db::Result<T>,
    ) -> HashMap<String, T> {
        self.rows(sql, ids, recipient, |r| Ok((r.get(0)?, read(r)?)))
            .into_iter()
            .collect()
    }

    fn latest(
        &mut self,
        sql: &str,
        ids: &HashSet<&str>,
        recipient: &str,
    ) -> HashMap<String, Position> {
        let mut latest = HashMap::new();
        for (id, at, rowid) in self.rows(sql, ids, Some(recipient), |r| {
            Ok((
                r.get::<_, String>(0)?,
                source_time(r.get(1)?),
                r.get::<_, i64>(2)?,
            ))
        }) {
            if let Some(at) = at {
                let pos = (at, rowid);
                let entry = latest.entry(id).or_insert(pos);
                *entry = pos.max(*entry);
            }
        }
        latest
    }
}

const LISTINGS: &str = "SELECT object_id,created_at,rowid
    FROM market_notification_outbox INDEXED BY idx_market_notification_outbox_service
    WHERE object_kind='token_listing' AND object_id IN (SELECT value FROM json_each(?1))
      AND event_kind IN ('token_listing_stopped','token_listing_resumed') AND recipient_user_id=?2";
const BACK: &str = "SELECT object_id,created_at,rowid
    FROM market_notification_outbox INDEXED BY idx_market_notification_outbox_service
    WHERE object_kind='client_lease' AND object_id IN (SELECT value FROM json_each(?1))
      AND event_kind='client_lease_back' AND recipient_user_id=?2";
// No object index here. Seek this recipient once, then filter on a set.
const RECOVERED: &str = "SELECT object_id,created_at_ms,rowid
    FROM user_notification_events INDEXED BY idx_user_notification_events_recipient
    WHERE recipient_email=?2 AND scope='user' AND object_kind='client'
      AND event_kind IN ('client_recovered','client_removed') AND object_id IN (SELECT value FROM json_each(?1))";

fn positive(value: &Value) -> Option<i64> {
    value.as_i64().filter(|v| *v > 0)
}

fn stamp(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.timestamp_millis())
}

impl Notice {
    // object_id is authoritative. If a payload also names the object, the
    // two must agree. In particular, notificationObjectId is delivery-only.
    fn agrees(&self, field: &str) -> bool {
        self.payload
            .get(field)
            .is_none_or(|v| v.as_str() == Some(self.object.as_str()))
    }

    fn later(&self, latest: &HashMap<String, Position>) -> bool {
        self.position
            .is_some_and(|at| latest.get(&self.object).is_some_and(|p| *p > at))
    }
}

struct Subscription {
    share: String,
    status: String,
    seq: i64,
    can_exit: bool,
}

enum Part<'a> {
    Buyer(&'a str, i64),
    Provider(&'a str, i64),
}

fn parts(n: &Notice) -> Option<Vec<Part<'_>>> {
    let p = &n.payload;
    let items = match p.get("items") {
        Some(v) => v.as_array()?.as_slice(),
        None => std::slice::from_ref(p),
    };
    if items.is_empty() {
        return None;
    }
    items
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let since = positive(&part["outageSinceMs"])?;
            let role = part.get("role").or_else(|| p.get("role"));
            if let Some(outer) = p.get("role")
                && Some(outer) != role
            {
                return None;
            }
            let (id, part) = match role {
                Some(v) if v == "provider" => {
                    let id = part["shareId"].as_str()?;
                    (id, Part::Provider(id, since))
                }
                None | Some(Value::String(_)) if role.is_none_or(|v| v == "buyer") => {
                    let id = part["subscriptionId"].as_str()?;
                    (id, Part::Buyer(id, since))
                }
                _ => return None,
            };
            (!id.is_empty() && (i != 0 || id == n.object)).then_some(part)
        })
        .collect()
}

// A shortfall batch stores its first subscription in the payload, and the
// complete |subscription:period|...| sequence in renewal_plan::remind's key.
fn renewal_periods(n: &Notice) -> Option<Vec<(&str, i64)>> {
    let first = (n.object.as_str(), n.payload["periodSeq"].as_i64()?);
    if first.1 < 0 {
        return None;
    }
    let count = match n.payload.get("count") {
        Some(count) => count.as_u64()?,
        None => 1,
    };
    if count == 1 {
        return Some(vec![first]);
    }
    if count == 0 || n.kind != "share_daily_renewal_short" {
        return None;
    }
    let key = n
        .dedupe
        .strip_prefix(&format!("share_daily:{}:{}:|", n.object, n.kind))?
        .strip_suffix('|')?;
    let mut seen = HashSet::new();
    let mut periods = Vec::new();
    for part in key.split('|') {
        let (id, seq) = part.rsplit_once(':')?;
        let seq = seq.parse::<i64>().ok()?;
        if id.is_empty() || seq < 0 || !seen.insert(id) {
            return None;
        }
        periods.push((id, seq));
    }
    (periods.len() as u64 == count && periods.first() == Some(&first)).then_some(periods)
}

fn daily(
    db: &mut Reader<'_>,
    rows: &[&Notice],
    user: &str,
    now: i64,
    ended: &mut HashSet<String>,
    page: &mut [super::NotificationView],
) {
    let mut ids = HashSet::new();
    let mut outages = Vec::new();
    let mut exits = Vec::new();
    let mut renewals = Vec::new();
    let mut single = Vec::new();
    for &n in rows {
        if n.kind == "share_daily_exit_available" {
            let p = &n.payload;
            let parts = p["items"]
                .as_array()
                .map_or(std::slice::from_ref(p), Vec::as_slice);
            let keys = parts
                .iter()
                .map(|part| part["subscriptionId"].as_str())
                .collect::<Option<Vec<_>>>();
            if let Some(keys) = keys
                && keys.first().copied() == Some(n.object.as_str())
                && p.get("role").is_none_or(|role| role == "buyer")
            {
                ids.extend(keys.iter().copied());
                exits.push((n, keys));
            }
        } else if n.kind == "share_daily_down" {
            if let Some(parts) = parts(n) {
                for part in &parts {
                    if let Part::Buyer(id, _) = part {
                        ids.insert(*id);
                    }
                }
                outages.push((n, parts));
            }
        } else if n.agrees("subscriptionId")
            && n.payload.get("items").is_none()
            && n.payload.get("role").is_none_or(|role| role == "buyer")
        {
            if matches!(
                n.kind.as_str(),
                "share_daily_renewal" | "share_daily_renewal_short"
            ) {
                if let (Some(at), Some(periods)) =
                    (positive(&n.payload["atMs"]), renewal_periods(n))
                {
                    ids.extend(periods.iter().map(|&(id, _)| id));
                    renewals.push((n, at, periods));
                }
            } else {
                ids.insert(n.object.as_str());
                single.push(n);
            }
        }
    }
    let subs = db.by_id(
        "SELECT id,share_id,status,period_seq,status='active' AND exit_notice_ms IS NOT NULL FROM share_daily_subscriptions
        WHERE id IN (SELECT value FROM json_each(?1)) AND buyer_user_id=?2",
        &ids,
        Some(user),
        |r| {
            Ok(Subscription {
                share: r.get(1)?,
                status: r.get(2)?,
                seq: r.get(3)?,
                can_exit: r.get(4)?,
            })
        },
    );
    for (n, keys) in exits {
        if keys
            .iter()
            .all(|&id| subs.get(id).is_some_and(|s| !s.can_exit))
        {
            ended.insert(n.id.clone());
        }
    }
    // Keep historical lists intact. Only actionable rows show the remaining
    // subscriptions, using the same page-wide lookup as the unread count.
    for n in page
        .iter_mut()
        .filter(|n| n.event_kind == "share_daily_exit_available" && !ended.contains(&n.id))
    {
        if let Some(items) = n.payload.get_mut("items").and_then(Value::as_array_mut) {
            items.retain(|item| {
                item["subscriptionId"]
                    .as_str()
                    .and_then(|id| subs.get(id))
                    .is_none_or(|s| s.can_exit)
            });
            if items.len() == 1 {
                n.payload = items.remove(0);
                n.object_id = n.payload["subscriptionId"]
                    .as_str()
                    .unwrap_or(&n.object_id)
                    .to_owned();
            }
        }
    }
    for (n, at, periods) in renewals {
        if periods.into_iter().all(|(id, seq)| {
            subs.get(id)
                .is_some_and(|s| s.status == "ended" || s.seq > seq || at <= now)
        }) {
            ended.insert(n.id.clone());
        }
    }
    let mut intervals = HashSet::new();
    for (_, parts) in &outages {
        for part in parts {
            match *part {
                Part::Buyer(id, since) => {
                    if let Some(s) = subs.get(id) {
                        intervals.insert((s.share.as_str(), since, false));
                    }
                }
                Part::Provider(id, since) => {
                    intervals.insert((id, since, true));
                }
            }
        }
    }
    let restored: HashSet<(String, i64, bool)> = db
        .rows(
            "SELECT o.share_id,o.started_ms,j.value->>2 FROM json_each(?1) j CROSS JOIN share_daily_outages o
             WHERE o.share_id=j.value->>0 AND o.started_ms=j.value->>1 AND o.ended_ms>=o.started_ms
               AND (j.value->>2=0 OR o.share_id IN (
                   SELECT share_id FROM share_daily_offers WHERE provider_user_id=?2))",
            &intervals,
            Some(user),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .into_iter()
        .collect();
    for (n, parts) in outages {
        if parts.into_iter().all(|part| match part {
            Part::Buyer(id, at) => subs.get(id).is_some_and(|s| {
                s.status == "ended" || restored.contains(&(s.share.clone(), at, false))
            }),
            Part::Provider(id, at) => restored.contains(&(id.to_owned(), at, true)),
        }) {
            ended.insert(n.id.clone());
        }
    }
    for n in single {
        let Some(s) = subs.get(&n.object) else {
            continue;
        };
        let p = &n.payload;
        let seq = p["periodSeq"].as_i64().filter(|v| *v >= 0);
        let done = match n.kind.as_str() {
            "share_daily_paused" => match p.get("waitingStart") {
                Some(Value::Bool(true)) => s.status != "pending",
                None | Some(Value::Bool(false)) => {
                    seq.is_some_and(|seq| s.status != "renewing" || s.seq > seq)
                }
                _ => false,
            },
            "share_daily_quota_used" | "share_daily_quota_low" => {
                p["day"].as_i64().is_some_and(|day| {
                    day >= 0 && (s.status == "ended" || day < now.div_euclid(DAY_MS))
                })
            }
            _ => false,
        };
        if done {
            ended.insert(n.id.clone());
        }
    }
}

struct Lease {
    buyer: String,
    seller: String,
    tenant: String,
    ended: bool,
    until: i64,
    cancelled: bool,
}

fn lease_ended(
    n: &Notice,
    lease: &Lease,
    viewer: &Viewer<'_>,
    back: &HashMap<String, Position>,
    seconds: i64,
) -> Option<bool> {
    let p = &n.payload;
    let provider = n.kind == "client_lease_changed" && p["role"] == "provider";
    let recipient = if provider {
        &lease.seller
    } else {
        &lease.buyer
    };
    if !n.agrees("leaseId")
        || recipient != viewer.user_id
        || (n.scope == "user" && lease.tenant != viewer.email)
    {
        return None;
    }
    let changed = match n.kind.as_str() {
        "client_lease_expiring" => {
            let end = positive(&p["endsAt"])?;
            let reclaim = match p["term"].as_str()? {
                "reclaim" | "idle" => true,
                "free" | "trial" | "monthly" | "price" => false,
                _ => return None,
            };
            end <= seconds
                || if reclaim {
                    lease.cancelled
                } else {
                    lease.until > end
                }
        }
        "client_price_increase" => positive(&p["effectiveAt"])? <= seconds,
        "client_lease_down" => n.later(back),
        "client_lease_reclaim_scheduled" => lease.cancelled,
        _ => false,
    };
    Some(lease.ended || changed)
}

fn contract_ended(n: &Notice, status: &str, suspended: Option<&str>, now: i64) -> Option<bool> {
    if !n.agrees("contractId") {
        return None;
    }
    let p = &n.payload;
    match n.kind.as_str() {
        "wallet_low_runway" if p.get("renewsAt").is_none() => Some(status == "ended"),
        "wallet_low_runway" | "renewal_upcoming_shortfall" => {
            let at = stamp(p["renewsAt"].as_str()?)?;
            Some(status == "ended" || at <= now)
        }
        _ => {
            let since = match p.get("suspensionStartedAt") {
                Some(at) => at.as_str()?,
                None => n
                    .dedupe
                    .strip_prefix(&format!("{}:{}:", n.kind, n.object))?,
            };
            let at = stamp(since)?;
            Some(status != "suspended" || stamp(suspended?)? != at)
        }
    }
}

fn key_ended(
    n: &Notice,
    period: &str,
    limit: Option<i64>,
    revoked: bool,
    now: i64,
) -> Option<bool> {
    if !n.agrees("keyId") {
        return None;
    }
    let start = n.payload["periodStart"].as_str()?.parse::<i64>().ok()?;
    let old = n.payload["limitUnits"].as_str()?.parse::<i64>().ok()?;
    if start < 0 || old <= 0 {
        return None;
    }
    let current = crate::token_market::spend::notice_period_start(period, now)?;
    Some(revoked || limit != Some(old) || current > start)
}

fn voucher_status(status: &str) -> bool {
    matches!(
        status,
        "awaiting_payment"
            | "paid"
            | "disputed"
            | "delivered"
            | "cancelled"
            | "expired"
            | "returned"
    )
}

#[cfg(test)]
fn classify(c: &Connection, viewer: &Viewer<'_>, notices: &[Notice], now: i64) -> HashSet<String> {
    classify_page(c, viewer, notices, now, &mut [], None)
}

fn classify_page(
    c: &Connection,
    viewer: &Viewer<'_>,
    notices: &[Notice],
    now: i64,
    page: &mut [super::NotificationView],
    routes: Option<&crate::proxy::ProxyRegistry>,
) -> HashSet<String> {
    let mut groups: HashMap<Rule, Vec<&Notice>> = HashMap::new();
    for n in notices {
        if let Some((_, group)) = rule(&n.scope, &n.kind)
            && (group == Rule::Resolved || (!n.object.trim().is_empty() && n.payload.is_object()))
        {
            groups.entry(group).or_default().push(n);
        }
    }
    let user = Some(viewer.user_id);
    let mut db = Reader { c, failed: false };
    let mut ended = HashSet::new();
    for (group, rows) in groups {
        let ids = rows
            .iter()
            .map(|n| n.object.as_str())
            .collect::<HashSet<_>>();
        let mut mark = |test: &dyn Fn(&Notice) -> Option<bool>| {
            for &n in &rows {
                if test(n) == Some(true) {
                    ended.insert(n.id.clone());
                }
            }
        };
        match group {
            Rule::Resolved => mark(&|_| Some(true)),
            Rule::Daily => daily(&mut db, &rows, viewer.user_id, now, &mut ended, page),
            Rule::ListingExpiring => {
                let ids = rows
                    .iter()
                    .flat_map(|n| n.payload["items"].as_array().into_iter().flatten())
                    .filter_map(|v| v["installationId"].as_str())
                    .collect();
                let connected = routes
                    .map(|r| r.connected_clients_in(&ids))
                    .unwrap_or_default();
                let clients = db.by_id(
                    &format!(
                        "SELECT i.id,i.last_seen_at,EXISTS(
                        SELECT 1 FROM shares s WHERE s.installation_id=i.id
                          AND EXISTS(SELECT 1 FROM ({}) m WHERE m.share_id=s.share_id
                            AND coalesce(m.seller,m.paid_seller)=?2))
                        FROM installations i WHERE i.id IN (SELECT value FROM json_each(?1))",
                        crate::share_market::SHARE_COMMITMENTS
                    ),
                    &ids,
                    user,
                    |r| Ok((stamp(&r.get::<_, String>(1)?), r.get::<_, bool>(2)?)),
                );
                let past = |v: &Value| {
                    let (Some(id), Some(seen), Some(deadline)) = (
                        v["installationId"].as_str().filter(|s| !s.is_empty()),
                        positive(&v["lastSeenMs"]),
                        positive(&v["deadlineMs"]),
                    ) else {
                        return false;
                    };
                    deadline > seen
                        && (deadline <= now
                            || connected.contains(id)
                            || clients.get(id).is_some_and(|(at, listed)| {
                                !listed || at.is_some_and(|time| time > seen)
                            }))
                };
                for n in rows {
                    let Some(items) = n.payload["items"].as_array() else {
                        continue;
                    };
                    if n.payload["role"] != "provider"
                        || !matches!(n.payload["stage"].as_i64(), Some(24 | 72))
                        || items.first().is_none_or(|v| v["shareId"] != n.object)
                    {
                        continue;
                    }
                    if items.iter().all(past) {
                        ended.insert(n.id.clone());
                    } else if let Some(entry) = page.iter_mut().find(|v| v.id == n.id)
                        && let Some(parts) = entry.payload["items"].as_array_mut()
                    {
                        // Keep the outbox and completed history intact.
                        parts.retain(|v| !past(v));
                    }
                }
            }
            Rule::Listing | Rule::Offline => {
                let latest = if group == Rule::Listing {
                    db.latest(LISTINGS, &ids, viewer.user_id)
                } else {
                    db.latest(RECOVERED, &ids, viewer.email)
                };
                mark(&|n| Some(n.later(&latest)));
            }
            Rule::Lease => {
                let leases = db.by_id(
                    "SELECT id,buyer_id,seller_id,tenant_email,
                        state='released' OR released_at IS NOT NULL OR cutoff_at IS NOT NULL,
                        grant_until,reclaim_cancelled_at IS NOT NULL
                     FROM online_client_leases WHERE id IN (SELECT value FROM json_each(?1))
                       AND (buyer_id=?2 OR seller_id=?2)",
                    &ids,
                    user,
                    |r| {
                        Ok(Lease {
                            buyer: r.get(1)?,
                            seller: r.get(2)?,
                            tenant: r.get(3)?,
                            ended: r.get(4)?,
                            until: r.get(5)?,
                            cancelled: r.get(6)?,
                        })
                    },
                );
                let down = rows
                    .iter()
                    .filter(|n| n.kind == "client_lease_down")
                    .map(|n| n.object.as_str())
                    .collect();
                let back = db.latest(BACK, &down, viewer.user_id);
                mark(&|n| {
                    lease_ended(
                        n,
                        leases.get(&n.object)?,
                        viewer,
                        &back,
                        now.div_euclid(1000),
                    )
                });
            }
            Rule::Key => {
                let keys = db.by_id(
                    "SELECT id,limit_period,limit_units,revoked_ms IS NOT NULL FROM token_market_keys
                    WHERE id IN (SELECT value FROM json_each(?1)) AND buyer=?2",
                    &ids,
                    user,
                    |r| Ok((r.get::<_, String>(1)?, r.get(2)?, r.get(3)?)),
                );
                mark(&|n| {
                    let (period, limit, revoked) = keys.get(&n.object)?;
                    key_ended(n, period, *limit, *revoked, now)
                });
            }
            Rule::Claim => {
                let key = |n: &Notice| {
                    let p = &n.payload;
                    if p["role"] != "provider"
                        || !matches!(p["stage"].as_str(), Some("opened" | "reminder"))
                    {
                        return None;
                    }
                    let id = p["claimId"].as_str().filter(|id| !id.is_empty())?;
                    let market = if n.kind == "token_claim" {
                        if id != n.object || !n.agrees("orderId") {
                            return None;
                        }
                        "token"
                    } else {
                        if !n.agrees("subscriptionId") {
                            return None;
                        }
                        "share"
                    };
                    Some((market, id.to_owned()))
                };
                let claims = rows.iter().filter_map(|n| key(n)).collect();
                let data: HashMap<(String, String), (bool, i64)> = db
                    .rows(
                        "SELECT f.market,f.claim_id,f.closed_ms IS NOT NULL OR f.response!='waiting',
                            f.deadline_ms
                         FROM json_each(?1) j CROSS JOIN market_claim_feedback f
                         WHERE f.market=j.value->>0 AND f.claim_id=j.value->>1 AND f.seller=?2",
                        &claims,
                        user,
                        |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?))),
                    )
                    .into_iter()
                    .collect();
                mark(&|n| {
                    let (market, id) = key(n)?;
                    let (closed, deadline) = data.get(&(market.into(), id))?;
                    Some(*closed || *deadline <= now)
                });
            }
            Rule::Access => {
                let requests = db.by_id(
                    "SELECT id,status!='requested' FROM market_access_requests
                    WHERE id IN (SELECT value FROM json_each(?1)) AND supplier_user_id=?2",
                    &ids,
                    user,
                    |r| r.get::<_, bool>(1),
                );
                mark(&|n| Some(n.agrees("requestId") && *requests.get(&n.object)?));
            }
            Rule::Voucher => {
                let orders = db.by_id(
                    "SELECT id,state,buyer=?2,seller=?2,
                        EXISTS(SELECT 1 FROM market_voucher_dispute_handlers WHERE user_id=?2 AND enabled=1)
                    FROM market_voucher_orders
                    WHERE id IN (SELECT value FROM json_each(?1))",
                    &ids,
                    user,
                    |r| {
                        Ok((
                            r.get::<_, String>(1)?,
                            r.get::<_, bool>(2)?,
                            r.get::<_, bool>(3)?,
                            r.get::<_, bool>(4)?,
                        ))
                    },
                );
                mark(&|n| {
                    let (status, buyer, seller, handler) = orders.get(&n.object)?;
                    let old = n.payload["status"].as_str()?;
                    let audience = match n.payload["role"].as_str()? {
                        "buyer" => *buyer,
                        "seller" => *seller,
                        "handler" => !*buyer && !*seller && (viewer.owner || *handler),
                        _ => false,
                    };
                    Some(
                        audience
                            && n.agrees("orderId")
                            && voucher_status(old)
                            && voucher_status(status)
                            && old != status,
                    )
                });
            }
            Rule::Maintenance => {
                let plans = db.by_id(
                    "SELECT id,status,end_ms,revision FROM market_maintenance
                    WHERE id IN (SELECT value FROM json_each(?1))",
                    &ids,
                    None,
                    |r| {
                        Ok((
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                        ))
                    },
                );
                mark(&|n| {
                    let (status, end, revision) = plans.get(&n.object)?;
                    let old = positive(&n.payload["revision"])?;
                    Some(
                        matches!(
                            n.payload["action"].as_str()?,
                            "scheduled" | "changed" | "extended" | "reminder"
                        ) && (matches!(status.as_str(), "finished" | "cancelled" | "void")
                            || *end <= now
                            || *revision > old),
                    )
                });
            }
            Rule::Pool => {
                let pools = db.by_id(
                    "SELECT p.id,p.status!='reached',p.provider_user_id=?2,
                    p.id IN (SELECT pool_id FROM share_daily_pool_members WHERE buyer_user_id=?2)
                    FROM share_daily_pools p WHERE p.id IN (SELECT value FROM json_each(?1))",
                    &ids,
                    user,
                    |r| {
                        Ok((
                            r.get::<_, bool>(1)?,
                            r.get::<_, bool>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    },
                );
                mark(&|n| {
                    let (done, provider, buyer) = pools.get(&n.object)?;
                    Some(
                        *done
                            && n.agrees("poolId")
                            && match n.payload["role"].as_str()? {
                                "provider" => *provider,
                                "buyer" => *buyer,
                                _ => false,
                            },
                    )
                });
            }
            Rule::Verification => {
                let sources = db.by_id(
                    "SELECT share_id,expires_ms FROM token_market_verifications
                    WHERE share_id IN (SELECT value FROM json_each(?1)) AND retired_ms IS NULL AND owner=?2",
                    &ids,
                    Some(viewer.email),
                    |r| r.get::<_, i64>(1),
                );
                mark(&|n| {
                    let until = sources.get(&n.object)?;
                    let expires = positive(&n.payload["expiresMs"])?;
                    Some(expires <= now || *until > expires)
                });
            }
            Rule::Contract => {
                let contracts = db.by_id(
                    "SELECT id,status,suspended_at FROM market_platform_contracts
                    WHERE id IN (SELECT value FROM json_each(?1)) AND buyer_user_id=?2",
                    &ids,
                    user,
                    |r| Ok((r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)),
                );
                mark(&|n| {
                    let (status, since) = contracts.get(&n.object)?;
                    contract_ended(n, status, since.as_deref(), now)
                });
            }
            Rule::Topup => {
                let orders = db.by_id(
                    "SELECT id,status IN ('credited','expired','cancelled') OR refunded_at IS NOT NULL
                    FROM market_topup_orders WHERE id IN (SELECT value FROM json_each(?1)) AND user_id=?2",
                    &ids,
                    user,
                    |r| r.get::<_, bool>(1),
                );
                mark(&|n| Some(n.agrees("orderId") && *orders.get(&n.object)?));
            }
        }
    }
    if db.failed {
        tracing::warn!("notification history lookup failed; keeping unconfirmed notices current");
    }
    ended
}

// Use the original stored payload, independent of page-only copy enrichment.
// The union is disjoint: all unread candidates plus the read IDs on this page.
fn candidates(c: &Connection, viewer: &Viewer<'_>, read_ids: &[&str]) -> db::Result<Vec<Notice>> {
    let kinds = RULES.iter().map(|r| r.0).collect::<Vec<_>>();
    let mut stmt = c.prepare(&super::visible_sql(
        "SELECT id,event_kind,object_kind,object_id,payload_json,source_time,source_rowid,audience_scope,event_key
         FROM visible WHERE event_kind IN (SELECT value FROM json_each(?4))
         AND (read_at IS NULL OR id IN (SELECT value FROM json_each(?5)))"
    ))?;
    let rows = stmt.query_map(
        db::params![
            viewer.user_id,
            viewer.email,
            viewer.owner,
            serde_json::json!(kinds).to_string(),
            serde_json::json!(read_ids).to_string()
        ],
        |r| {
            let scope = r.get::<_, String>(7)?;
            let kind = r.get::<_, String>(1)?;
            let object_kind = r.get::<_, String>(2)?;
            if !rule(&scope, &kind).is_some_and(|(expected, _)| expected == object_kind) {
                return Ok(None);
            }
            let raw = r.get::<_, String>(4)?;
            let payload = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let position = match kind.as_str() {
                "client_offline"
                | "client_lease_down"
                | "token_listing_stopped"
                | "token_listing_resumed" => {
                    let rowid = r.get(6)?;
                    source_time(r.get(5)?).map(|at| (at, rowid))
                }
                _ => None,
            };
            Ok(Some(Notice {
                id: r.get(0)?,
                kind,
                object: r.get(3)?,
                payload,
                position,
                scope,
                dedupe: r.get(8)?,
            }))
        },
    )?;
    rows.filter_map(Result::transpose).collect()
}

pub(super) fn past_unread(
    c: &Connection,
    viewer: &Viewer<'_>,
    page: &mut [super::NotificationView],
    routes: Option<&crate::proxy::ProxyRegistry>,
) -> i64 {
    let read_ids = page
        .iter()
        .filter(|n| n.read_at.is_some())
        .map(|n| n.id.as_str())
        .collect::<Vec<_>>();
    let Ok(notices) = candidates(c, viewer, &read_ids) else {
        tracing::warn!("notification history unavailable; keeping notices current");
        return 0;
    };
    let mut ended = classify_page(
        c,
        viewer,
        &notices,
        c.page_time().timestamp_millis(),
        page,
        routes,
    );
    for n in page {
        n.ended = if n.read_at.is_some() {
            ended.remove(&n.id)
        } else {
            ended.contains(&n.id)
        };
    }
    ended.len() as i64
}

#[cfg(test)]
mod tests;
