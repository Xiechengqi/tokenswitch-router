//! A successful call is evidence of free use only in the absence of any
//! other access history. The owner's preview uses exactly this same audience.
use super::*;
use crate::models::ShareMarketEntitlement;
use crate::share_daily::{orders::Buyer, views};
use std::collections::BTreeSet;

pub(super) const ENDED: &str = "share_free_ended";
pub(super) const LISTED: &str = "share_free_listed";
const HOUR: i64 = 3_600_000;

// Seek to the next distinct caller, then to their third and most recent
// successes. Never walk a frequent caller's entire request history. During
// delivery the recipient is known, so skip even the distinct-caller walk.
pub(super) const CALLERS: &str = "
WITH RECURSIVE callers(share,addr) AS (
    SELECT value,coalesce((SELECT email_normalized FROM users WHERE id=?3),'') FROM json_each(?1)
    UNION ALL
    SELECT c.share,(SELECT user_email FROM share_request_logs INDEXED BY client_first_call
        WHERE share_id=c.share AND user_email COLLATE NOCASE>c.addr
          AND is_health_check=0 AND status_code BETWEEN 200 AND 299
        ORDER BY user_email COLLATE NOCASE LIMIT 1)
    FROM callers c WHERE ?3 IS NULL AND c.addr IS NOT NULL
)
SELECT c.share,u.id,u.email_normalized,
    (SELECT created_at FROM share_request_logs INDEXED BY client_first_call
     WHERE share_id=c.share AND user_email COLLATE NOCASE=c.addr AND created_at<=?2
       AND is_health_check=0 AND status_code BETWEEN 200 AND 299
     ORDER BY created_at DESC LIMIT 1)
FROM callers c CROSS JOIN users u ON u.email_normalized=lower(c.addr)
WHERE c.addr!='' AND u.status='active' AND u.email_verified_at IS NOT NULL
  AND EXISTS(SELECT 1 FROM share_request_logs INDEXED BY client_first_call
      WHERE share_id=c.share AND user_email COLLATE NOCASE=c.addr AND created_at BETWEEN ?2-30*86400 AND ?2
        AND is_health_check=0 AND status_code BETWEEN 200 AND 299 LIMIT 1 OFFSET 2)
  AND NOT EXISTS(SELECT 1 FROM share_daily_subscriptions WHERE share_id=c.share
      AND (buyer_user_id=u.id OR buyer_email=c.addr COLLATE NOCASE))
  AND NOT EXISTS(SELECT 1 FROM share_daily_pool_members m JOIN share_daily_pools p ON p.id=m.pool_id
      JOIN share_daily_offers o ON o.id=p.offer_id WHERE o.share_id=c.share
      AND (m.buyer_user_id=u.id OR m.buyer_email=c.addr COLLATE NOCASE))
  AND NOT EXISTS(SELECT 1 FROM market_share_trial_scopes WHERE share_id=c.share AND buyer_user_id=u.id)
  AND NOT EXISTS(SELECT 1 FROM share_market_subscriptions WHERE share_id=c.share
      AND (renter_user_id=u.id OR renter_email=c.addr COLLATE NOCASE))
  AND NOT EXISTS(SELECT 1 FROM share_market_rental_identities WHERE share_id=c.share
      AND (buyer_user_id=u.id OR buyer_email=c.addr COLLATE NOCASE))
  AND NOT EXISTS(SELECT 1 FROM token_market_orders WHERE share_id=c.share AND buyer=u.id)
  AND NOT EXISTS(SELECT 1 FROM token_market_attempts a JOIN token_market_orders o ON o.id=a.order_id
      WHERE a.share_id=c.share AND o.buyer=u.id)
ORDER BY c.share";

enum Scope<'a> {
    Scan,
    Preview(&'a str),
    Delivery(&'a str, &'a Value),
}

struct Caller {
    buyer: Buyer,
    id: String,
    name: String,
    last: i64,
}

fn callers_tx(c: &Connection, now: i64, scope: Scope<'_>) -> Result<Vec<Caller>, AppError> {
    let (ids, recipient, preview) = match scope {
        Scope::Scan => (None, None, false),
        Scope::Preview(id) => (Some(json!([id])), None, true),
        Scope::Delivery(user, shares) => (Some(share_ids(shares)), Some(user), false),
    };
    let mut stmt = c.prepare("SELECT share_id,coalesce(subdomain,''),owner_email,user_grants_json,market_entitlements_json
        FROM shares WHERE (?1 IS NULL OR share_id IN (SELECT value FROM json_each(?1)))
        AND (?2 OR (free_access=0 AND share_status NOT IN ('deleted','expired')
            AND julianday(expires_at)>julianday(?3/1000.0,'unixepoch')))")?;
    let mut shares = BTreeMap::new();
    let mut invalid = false;
    for row in stmt.query_map(params![ids.map(|v| v.to_string()), preview, now], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })? {
        let (id, label, owner, grants, market) = row?;
        let (Ok(grants), Ok(market)) = (
            serde_json::from_str::<BTreeMap<String, ShareUserGrant>>(&grants),
            serde_json::from_str::<BTreeMap<String, ShareMarketEntitlement>>(&market),
        ) else {
            invalid = true;
            continue;
        };
        let excluded: BTreeSet<_> = grants
            .iter()
            .flat_map(|(key, g)| [key, &g.email])
            .chain(market.values().map(|m| &m.email))
            .map(|email| email.trim().to_ascii_lowercase())
            .collect();
        shares.insert(id, (name(&label).to_owned(), owner, excluded));
    }
    if invalid {
        tracing::warn!("invalid Share grants skipped during free use check");
    }
    let mut callers = Vec::new();
    if shares.is_empty() {
        return Ok(callers);
    }
    let keys = json!(shares.keys().collect::<Vec<_>>()).to_string();
    for row in c
        .prepare(CALLERS)?
        .query_map(params![keys, now / 1000, recipient], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Buyer {
                    id: r.get(1)?,
                    email: r.get(2)?,
                },
                r.get::<_, i64>(3)?,
            ))
        })?
    {
        let (id, buyer, last) = row?;
        let (name, owner, excluded) = &shares[&id];
        if !is_share_owner(owner.as_deref(), Some(&buyer.email)) && !excluded.contains(&buyer.email)
        {
            callers.push(Caller {
                buyer,
                id,
                name: name.clone(),
                last,
            });
        }
    }
    Ok(callers)
}

pub(crate) fn count_tx(c: &Connection, id: &str, now: i64) -> Result<usize, AppError> {
    Ok(callers_tx(c, now, Scope::Preview(id))?.len())
}

struct Change {
    key: Key,
    kind: &'static str,
    share: Value,
}

fn changes_tx(c: &Connection, now: i64, scope: Scope<'_>) -> Result<Vec<Change>, AppError> {
    let scanning = matches!(scope, Scope::Scan);
    let callers = callers_tx(c, now, scope)?;
    if callers.is_empty() {
        return Ok(Vec::new());
    }
    let requested = callers.iter().map(|a| a.id.as_str()).collect();
    let prices = views::starting_prices(c, now, &requested)?;
    let paused = crate::market_payments::rentals_paused_tx(c).ok();
    let mut changes = Vec::new();
    for Caller {
        buyer,
        id,
        name,
        last,
    } in callers
    {
        if !safe_id(&buyer.id) || !safe_id(&id) {
            continue;
        }
        let (kind, share) = if let Some(price) = prices.get(&id) {
            // A pause is not a withdrawal. Do not turn a listing into an ending.
            if paused == Some(true) || (scanning && paused.is_none()) {
                continue;
            }
            let Some(trial) = price.for_new_buyer(c, &buyer, now)? else {
                continue;
            };
            if !safe_id(&price.id) {
                continue;
            }
            (
                LISTED,
                json!({"id":id,"name":name,"offerId":price.id,"dailyUnits":price.daily_units,"trial":trial && paused == Some(false)}),
            )
        } else if last >= (now - 14 * DAY) / 1000 {
            (
                ENDED,
                json!({"id":id,"name":name,"marketAvailable":paused == Some(false) && !prices.is_empty()}),
            )
        } else {
            continue;
        };
        changes.push(Change {
            key: (buyer.id, id),
            kind,
            share,
        });
    }
    Ok(changes)
}

impl Monitor<Option<String>> {
    pub(in crate::market_notifications) fn tick_free(
        &mut self,
        c: &Connection,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let now = at.timestamp_millis();
        let changes = changes_tx(c, now, Scope::Scan)?;
        self.observe_states(
            changes.iter().map(|a| {
                (
                    a.key.clone(),
                    a.share["offerId"].as_str().map(str::to_owned),
                )
            }),
            now,
        );
        let mut due: Vec<_> = changes
            .iter()
            .filter(|a| self.since(&a.key, now, HOUR).is_some())
            .collect();
        if due.is_empty() {
            return Ok(());
        }

        let mut ended = BTreeSet::new();
        let mut listed = BTreeSet::new();
        visit_history_tx(c, [ENDED, LISTED], None, |key, kind, stamp, pending| {
            // A listing supersedes an ending, even if the offer is later withdrawn.
            if kind == LISTED {
                ended.insert(key.clone());
            }
            if pending || stamp > now - 30 * DAY {
                if kind == LISTED {
                    listed.insert(key);
                } else {
                    ended.insert(key);
                }
            }
        })?;
        due.retain(|a| !(if a.kind == LISTED { &listed } else { &ended }).contains(&a.key));
        if due.is_empty() {
            return Ok(());
        }
        let mut groups = Groups::new();
        for a in due {
            groups
                .entry((&a.key.0, a.kind))
                .or_default()
                .push(a.share.clone());
        }
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        enqueue_groups_tx(&tx, groups, at)?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn current_tx(
    c: &Connection,
    item: &Claimed,
    old: &Value,
    now: i64,
) -> Result<Vec<Value>, AppError> {
    let user = &item.recipient_user_id;
    let mut live = changes_tx(c, now, Scope::Delivery(user, old))?;
    // A delayed ending can outlive both the listing notice and the offer.
    if item.event_kind == ENDED && !live.is_empty() {
        visit_history_tx(c, [ENDED, LISTED], Some(user), |key, kind, _, pending| {
            if kind == LISTED && !pending {
                live.retain(|a| a.key != key);
            }
        })?;
    }
    Ok(live
        .into_iter()
        .filter(|a| {
            a.kind == item.event_kind
                && old.as_array().is_some_and(|shares| {
                    shares
                        .iter()
                        .any(|s| s["id"] == a.share["id"] && s["offerId"] == a.share["offerId"])
                })
        })
        .map(|a| a.share)
        .collect())
}
