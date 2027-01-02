//! Only called once routing and any continuation have failed. Never use these
//! reads to authorize a request, decide on a purchase or record an outage.
use super::*;
use crate::db::{Connection, OptionalExtension, params};
use crate::models::ShareGrantManager;

pub(super) const DAY: i64 = 86_400_000;

fn share_sql() -> String {
    format!(
        "SELECT s.subdomain,
            EXISTS(SELECT 1 FROM share_daily_offers o JOIN share_daily_policy p ON p.id=1
                   WHERE o.share_id=s.share_id AND o.status!='closed' AND o.status='active'
                     AND p.sales_enabled AND s.share_status='active' AND o.installation_id=s.installation_id
                     AND lower(o.provider_email)=lower(s.owner_email))
            OR EXISTS(SELECT 1 FROM share_market_listings listing WHERE listing.share_id=s.share_id
                      AND listing.deleted_at IS NULL AND ({})),
            (SELECT group_concat(app_type) FROM share_bindings b WHERE b.share_id=s.share_id AND
             CASE b.app_type WHEN 'claude' THEN s.enabled_claude WHEN 'codex' THEN s.enabled_codex
                             WHEN 'gemini' THEN s.enabled_gemini END),
            s.owner_email, s.user_grants_json, COALESCE(s.free_access,0)
         FROM shares s WHERE s.share_id=?1",
        crate::share_market::publicly_listed_sql("s")
    )
}

// A stopped offer can still have buyers. Use the buyer's own last grant,
// including the short interval between expiry and the worker's revocation.
const SUBSCRIPTION: &str = "
SELECT id,trial,ends,daily,paid FROM (
    SELECT id,kind='trial' AS trial,
           COALESCE(ended_ms,CASE WHEN status IN ('closing','ended') THEN updated_ms END,
                    trial_ends_ms,(period_first_day+period_days)*?3) AS ends,
           CASE WHEN kind='paid' AND whole=0 AND status='active' AND current_daily_usd>0
                     AND period_first_day<=?4/?3 THEN current_daily_usd END AS daily,
           kind='paid' AND status='active' AND period_first_day<=?4/?3 AS paid,created_ms AS started
    FROM share_daily_subscriptions
    WHERE share_id=?1 AND buyer_user_id=?2 AND status!='pending'
    UNION ALL
    SELECT s.id,t.contract_id IS NOT NULL AND t.paid_applied_at IS NULL,
           unixepoch(COALESCE(s.released_at,s.expires_at))*1000,NULL,0,unixepoch(s.created_at)*1000
    FROM share_market_subscriptions s LEFT JOIN market_share_trial_contracts t
         ON t.entitlement_id=s.entitlement_id
    WHERE s.share_id=?1 AND s.renter_user_id=?2 AND s.activated_at IS NOT NULL AND s.status!='grant_failed'
) ORDER BY ends IS NULL OR ends>?4 DESC, started DESC LIMIT 1";

// No full-history buyer index on ended daily subscriptions. Use the worker's
// (status, period_first_day) index and the original offer's API, even if paused.
const RECENT: &str = "
SELECT subdomain,ends FROM (
    SELECT s.subdomain,COALESCE(d.ended_ms,CASE WHEN d.status IN ('closing','ended') THEN d.updated_ms END,
                              (d.period_first_day+d.period_days)*?3) AS ends
    FROM share_daily_subscriptions d INDEXED BY idx_share_daily_sub_work
    JOIN share_daily_offers o ON o.id=d.offer_id JOIN shares s ON s.share_id=d.share_id
    WHERE d.status IN ('ended','closing','renewing','active') AND d.kind='paid'
      AND d.period_first_day>=?4/?3-60 AND d.buyer_user_id=?1 AND o.app_type=?2
    UNION ALL
    SELECT a.share_subdomain,unixepoch(s.released_at)*1000
    FROM share_market_subscriptions s JOIN share_market_rental_identities a ON a.id=s.id
    LEFT JOIN market_share_trial_contracts t ON t.entitlement_id=s.entitlement_id
    WHERE s.renter_user_id=?1 AND s.status='released' AND s.activated_at IS NOT NULL
      AND a.app_type=?2 AND (t.contract_id IS NULL OR t.paid_applied_at IS NOT NULL)
) WHERE ends BETWEEN ?4-30*?3 AND ?4 AND subdomain!='' ORDER BY ends DESC LIMIT 1";

pub(super) fn recent(c: &Connection, user: &str, app: &str, now: i64) -> Option<(String, i64)> {
    c.query_row(RECENT, params![user, app, DAY, now], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
    .ok()
    .flatten()
}

#[derive(Default)]
pub(super) struct Facts {
    pub name: Option<String>,
    pub listed: bool,
    pub subscription: Option<String>,
    pub daily: Option<i64>,
    pub quota_user: QuotaUser,
    /// The caller owns the Share, even if they also subscribe to it.
    pub own: bool,
    /// Web search is included, so a refused tool was another one.
    pub search: bool,
    pub access: Refusal,
}

pub(super) fn facts(
    c: &Connection,
    hint: &Hint,
    share: &str,
    cause: Cause,
    now: i64,
) -> Result<Facts, AppError> {
    let (name, listed, apps, allowed, quota_user) =
        c.query_row(&share_sql(), params![share], |r| {
            let owner: Option<String> = r.get(3)?;
            let owner =
                crate::share_account_identity::is_share_owner(owner.as_deref(), Some(&hint.email));
            let free: bool = r.get(5)?;
            let grant = if owner || (free && !matches!(cause, Cause::Quota)) {
                None
            } else {
                let grant = crate::store::share_grant_manager(r.get(4)?, &hint.email, now);
                if free {
                    grant.unwrap_or_default()
                } else {
                    grant?
                }
            };
            Ok((
                r.get(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Option<String>>(2)?,
                // The seller and people the seller invited can already see it.
                free || owner || grant.is_some(),
                match grant {
                    _ if owner => QuotaUser::Owner,
                    Some(ShareGrantManager::Manual) => QuotaUser::Invited,
                    Some(ShareGrantManager::RouterShareMarket) => QuotaUser::Subscriber,
                    _ => QuotaUser::Other,
                },
            ))
        })?;
    let sub = c
        .query_row(SUBSCRIPTION, params![share, hint.buyer, DAY, now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<bool>>(4)?.unwrap_or(false),
            ))
        })
        .optional()?;
    // This gate precedes even checking for a whole rental or an API mismatch.
    if !listed && !allowed && sub.is_none() {
        return Ok(Facts::default());
    }
    let has_subscription = sub.is_some();
    let mut facts = Facts {
        name,
        listed,
        own: matches!(quota_user, QuotaUser::Owner),
        quota_user,
        ..Default::default()
    };
    if let Some((id, trial, end, quota, paid)) = sub {
        // An expired trial or rental must not override a current invite or ownership.
        if end.is_none_or(|end| end > now) {
            facts.quota_user = QuotaUser::Subscriber;
        }
        if let Some(end) = end.filter(|&end| end <= now && !allowed) {
            facts.access = if trial {
                Refusal::TrialEnded
            } else {
                Refusal::Ended(end)
            };
            return Ok(facts);
        }
        facts.search = matches!(cause, Cause::Tools) && crate::share_daily::search::usable(c, &id)?;
        facts.subscription = paid.then_some(id);
        facts.daily = quota;
    }
    if !matches!(cause, Cause::Access) {
        return Ok(facts);
    }
    let apps: Vec<_> = apps.iter().flat_map(|s| s.split(',')).collect();
    if crate::share_daily::whole::refused_tx(c, share, &hint.email)? {
        facts.access = Refusal::Rented;
    } else if (allowed || has_subscription)
        && !apps.is_empty()
        && !apps.contains(&hint.app.as_str())
    {
        facts.access = Refusal::Mismatch(apps.into_iter().map(label).collect::<Vec<_>>().join("/"));
    }
    Ok(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_queries_seek_the_share_and_subscription_indexes() {
        let c = crate::test_support::database().unwrap();
        for (sql, args, seeks) in [
            (
                share_sql(),
                params!["s"],
                &["SEARCH s ", "SEARCH o ", "SEARCH listing ", "SEARCH b "][..],
            ),
            (
                SUBSCRIPTION.to_owned(),
                params!["s", "buyer", DAY, 0],
                &[
                    "SEARCH share_daily_subscriptions ",
                    "SEARCH s ",
                    "SEARCH t ",
                ][..],
            ),
            (
                RECENT.to_owned(),
                params!["buyer", "codex", DAY, 0],
                &[
                    "SEARCH d USING INDEX idx_share_daily_sub_work",
                    "SEARCH o ",
                    "SEARCH a ",
                    "renter_user_id=?",
                ][..],
            ),
        ] {
            let plan = c
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(args, |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<crate::db::Result<Vec<_>>>()
                .unwrap()
                .join("\n");
            for seek in seeks {
                assert!(plan.contains(seek), "missing {seek} in {plan}");
            }
            assert!(
                !plan
                    .lines()
                    .any(|s| s.starts_with("SCAN ") && !s.starts_with("SCAN (subquery-")),
                "{plan}"
            );
        }
    }
}
