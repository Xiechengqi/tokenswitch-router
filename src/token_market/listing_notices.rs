//! One incident per seller and Share. The outbox alone cannot remember when
//! an unsent delay began. Persist only transitions, together with each notice.
use super::*;
use crate::{
    ServerState,
    models::{ShareDescriptor, ShareTokenPeriod, ShareUserPolicy},
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use supply::{Product, Snapshot, View};

const MINUTE: i64 = 60_000;
const RECOVERY: i64 = 10 * MINUTE;
const STOPPED: &str = "token_listing_stopped";
const RESUMED: &str = "token_listing_resumed";

// A wait can escalate to an action once, never the other way round. The end
// of a listing is the last step: advice such as "sign in again and it retries"
// is wrong from then on, only listing again helps.
fn rule(reason: &str) -> Option<(i64, u8)> {
    Some(match reason {
        "usage_rejected" | "suspended" => (0, 1),
        "listing_ended" | "grant_expired" | "schedule_ended" => (0, 3),
        "health" => (30 * MINUTE, 1),
        // Two refused orders or the Client's own check already prove it.
        "account_refused" => (5 * MINUTE, 2),
        "provider_unavailable"
        | "model_denied"
        | "reconfirm"
        | "no_selected_offer"
        | "model_mismatch"
        | "catalog_required"
        | "binding_missing"
        | "inactive"
        | "verification_expired"
        | "verification_revoked"
        | "source_mismatch"
        | "identity_conflict"
        | "seller_identity"
        | "upgrade_required"
        | "grant_limit" => (10 * MINUTE, 2),
        _ => return None,
    })
}

pub(crate) type ReadyShares = HashSet<String>;

#[derive(Default)]
pub(crate) struct Readiness {
    latest: Mutex<Option<(i64, Arc<ReadyShares>)>>,
}

impl Readiness {
    pub(super) fn replace(&self, ts: i64, ready: ReadyShares) {
        let next = (ts, Arc::new(ready));
        // Free the previous set after releasing the lock.
        let _previous = self
            .latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(next);
    }

    pub(crate) fn snapshot(&self, ts: i64) -> Option<Arc<ReadyShares>> {
        let latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let (at, ready) = latest.as_ref()?;
        (ts.saturating_sub(*at) <= 5 * MINUTE).then(|| Arc::clone(ready))
    }

    #[cfg(test)]
    pub(crate) fn sample(&self, ts: i64, rows: Vec<(String, &'static str)>) {
        let mut samples = Samples::default();
        samples.merge(rows);
        self.replace(ts, samples.take_ready());
    }
}

#[derive(Default)]
pub(super) struct Samples {
    reasons: HashMap<String, &'static str>,
    ready: ReadyShares,
}

fn cumulative(p: &ShareUserPolicy) -> bool {
    p.token_period == ShareTokenPeriod::Lifetime
        && !p.daily_quota
        && (p.token_limit.is_some() || p.value_quota.is_some())
}

impl Samples {
    pub(super) fn merge(&mut self, rows: Vec<(String, &'static str)>) {
        // Only selected offers are sampled. A temporary veto on one of
        // them (e.g. busy) wins over trouble with another model.
        let rank = |reason: &str| match reason {
            "ready" => 0,
            "busy" | "syncing" | "schedule_waiting" | "cooldown" => 1,
            "health" | "paused" => 2,
            _ if rule(reason).is_none() => 3,
            _ => 4,
        };
        for (share, reason) in rows {
            // Any accepting offer counts, even if another offer's cooldown
            // ties with a busy one in the notice priority above.
            if matches!(reason, "ready" | "busy") {
                self.ready.insert(share.clone());
            }
            let current = self.reasons.entry(share).or_insert(reason);
            if rank(reason) < rank(current) {
                *current = reason;
            }
        }
    }

    pub(super) fn take_ready(&mut self) -> ReadyShares {
        std::mem::take(&mut self.ready)
    }

    fn reason(
        &self,
        c: &Connection,
        market: &str,
        network: &Snapshot,
        (install, s): &(String, ShareDescriptor),
        products: &[Product],
        ts: i64,
    ) -> Result<&'static str> {
        let grant = s.user_grants.get(market);
        if let Some(&reason) = self.reasons.get(&s.share_id) {
            if reason == "grant_limit" && !grant.is_some_and(|g| cumulative(&g.policy)) {
                return Ok("quota");
            }
            return Ok(reason);
        }
        // The last matching product, API or verification may have gone
        // away. Catalog evaluation intentionally skips those combinations.
        if grant.is_some_and(|g| g.active) && admission::grant(s, market).is_none() {
            return Ok("identity_conflict");
        }
        if let Some(issue) = admission::issue(s, market, ts) {
            return Ok(issue);
        }
        if let Some(reason) = network.schedule(c, install, s, market, ts)?.reason(ts) {
            return Ok(reason);
        }
        let source = network.source(c, install, s, market)?;
        if !source.listing.current {
            return Ok("reconfirm");
        }
        Ok(match source.mismatch(s, products, ts) {
            "market_waiting" | "model_mismatch" | "verification_required" => "no_selected_offer",
            reason => reason,
        })
    }

    pub(super) async fn observe(
        self,
        state: &ServerState,
        network: Snapshot,
        shares: &[(String, ShareDescriptor)],
        products: &[Product],
        ts: i64,
    ) -> Result<()> {
        let market = state.store.market_email.as_str();
        for item in shares {
            let c = state.store.conn.lock().await;
            let Some(head) = head(&c, &item.1.share_id, market)? else {
                continue;
            };
            if head.ended.is_some() || head.applied > ts {
                continue;
            }
            let reason = self.reason(&c, market, &network, item, products, ts)?;
            observe_tx(&c, &head, reason, ts)?;
        }
        Ok(())
    }
}

struct Head {
    share: String,
    seller: String,
    label: String,
    applied: i64,
    ended: Option<String>,
}

// share_name defaults to an email. Use the subdomain in that case.
pub(crate) fn share_label(name: &str, subdomain: &str) -> String {
    [name, subdomain]
        .into_iter()
        .find(|s| !s.trim().is_empty() && !s.contains('@') && !s.contains(char::is_control))
        .map_or_else(|| "Share".to_owned(), |s| s.chars().take(80).collect())
}

fn head(c: &Connection, share: &str, market: &str) -> Result<Option<Head>> {
    Ok(c.query_row(
        "SELECT l.seller,coalesce(s.share_name,''),coalesce(s.subdomain,''),l.applied_ms,
                CASE WHEN l.retired_ms IS NOT NULL THEN coalesce(l.reason,'removed') END
         FROM token_market_listings l LEFT JOIN shares s ON s.share_id=l.share_id AND s.owner_email=l.owner
         WHERE l.share_id=?1 AND l.market=?2 AND l.applied_ms IS NOT NULL
         ORDER BY l.created_ms DESC,l.rowid DESC LIMIT 1", params![share,market],
        |r| {
            let label = share_label(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?);
            Ok(Head {share:share.into(), seller:r.get(0)?, label, applied:r.get(3)?, ended:r.get(4)?})
        },
    ).optional()?)
}

fn end_reason(ended: &str) -> Option<&'static str> {
    match ended {
        "expired" => Some("grant_expired"),
        "grant_removed" | "source_changed" | "replaced" => Some("listing_ended"),
        _ => None,
    }
}

// A removed grant may no longer appear in matching_shares. Advance the
// cursor only with the notices, skipping pre-deployment history.
pub(super) fn ended_tx(
    c: &Connection,
    market: &str,
    ts: i64,
    cursor: &mut Option<i64>,
) -> Result<()> {
    if cursor.is_none() {
        *cursor = c
            .query_row(
                "SELECT seq FROM token_market_audit WHERE subject='listing-ends'
            AND action='listing_notice_cursor' ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
    }
    if let Some(seq) = *cursor {
        let ids = c
            .prepare(
                "SELECT subject FROM token_market_audit
            WHERE seq>?1 AND action='listing_ended'",
            )?
            .query_map(params![seq], |r| r.get(0))?
            .collect::<crate::db::Result<Vec<String>>>()?;
        if ids.is_empty() {
            *cursor = c.query_row("SELECT max(seq) FROM token_market_audit", [], |r| r.get(0))?;
            return Ok(());
        }
        for id in ids {
            if let Some(h) = head(c, &id, market)?
                && let Some(reason) = h.ended.as_deref().and_then(end_reason)
            {
                observe_tx(c, &h, reason, ts)?;
            }
        }
    }
    *cursor = Some(audit(
        c,
        "router",
        "listing_notice_cursor",
        "listing-ends",
        json!({}),
        ts,
    )?);
    Ok(())
}

#[derive(Default, PartialEq, Serialize, Deserialize, Clone)]
struct Watch {
    reason: String,
    since: i64,
    sent: u8,
}

fn previous(c: &Connection, share: &str, seller: &str) -> Result<Option<(i64, Watch)>> {
    let row = c.query_row("SELECT seq,details_json FROM token_market_audit
        WHERE subject=?1 AND action='listing_state' AND details_json->>'seller'=?2 ORDER BY seq DESC LIMIT 1",
        params![share,seller], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
    row.map(|(seq, raw)| Ok((seq, decode(&raw)?))).transpose()
}

fn observe_tx(c: &Connection, h: &Head, reason: &str, ts: i64) -> Result<()> {
    let last = previous(c, &h.share, &h.seller)?;
    // Arm on a live offer, a new automatic end, or recent activity. Once
    // armed, a long outage must not age out of the 24-hour bootstrap window.
    let from = ts - 86_400_000;
    if last.is_none()
        && reason != "ready"
        && h.ended.is_none()
        && h.applied < from
        && !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM token_market_orders WHERE share_id=?1
            AND seller=?2 AND started_ms>=?3 AND status='success')",
            params![h.share, h.seller, from],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    let policy = rule(reason);
    let prior = last.map(|(_, state)| state);
    let mut state = prior.clone().unwrap_or_default();
    // Busy, offline, finance review, etc. interrupt the timer, but are
    // neither a recovery nor permission to send a second stopped notice.
    // A recovery must hold as well, or an unstable account sends pairs of
    // stopped and resumed notices all day.
    let recovering = reason == "ready" && state.sent > 0;
    let tracked = if policy.is_some() || recovering {
        reason
    } else if reason == "busy" && state.reason == "ready" {
        // Full of orders is still selling, so it keeps the recovery going.
        "ready"
    } else {
        ""
    };
    if state.reason != tracked {
        state.reason = tracked.to_owned();
        state.since = ts;
    }
    let event = if recovering && ts - state.since >= RECOVERY {
        state = Watch {
            since: ts,
            ..Default::default()
        };
        Some(RESUMED)
    } else if let Some((delay, level)) = policy
        && state.sent < level
        && ts - state.since >= delay
    {
        state.sent = level;
        Some(STOPPED)
    } else {
        None
    };
    if prior.as_ref() == Some(&state) {
        return Ok(());
    }
    atomic(c, |c| {
        let mut detail = json!(state);
        detail["seller"] = json!(h.seller);
        let seq = audit(c, "router", "listing_state", &h.share, detail, ts)?;
        if let Some(kind) = event {
            let all = reason == "suspended"
                && matches!(
                    supply::pause(c, &h.seller, &h.share, true)?,
                    Some(supply::Pause::Seller)
                );
            crate::market_notifications::enqueue_user_notification_tx(
                c,
                "provider",
                &h.seller,
                kind,
                "token_listing",
                &h.share,
                &format!("token-listing:{seq}"),
                json!({"share":h.label,"reason":reason,"allShares":all,"stateSeq":seq}),
                &time(ts)?,
            )?;
        }
        Ok(())
    })
}

/// A later incident with the same cause must not revive an older retry.
pub(crate) fn current_tx(
    c: &Connection,
    seller: &str,
    kind: &str,
    payload: &Value,
) -> Result<bool> {
    let (Some(id), Some(seq), Some(reason)) = (
        payload["notificationObjectId"].as_str(),
        payload["stateSeq"].as_i64(),
        payload["reason"].as_str(),
    ) else {
        return Ok(false);
    };
    Ok(previous(c, id, seller)?.is_some_and(|(latest, state)| {
        latest == seq
            && match kind {
                STOPPED => state.sent > 0 && state.reason == reason,
                RESUMED => state.sent == 0 && reason == "ready",
                _ => false,
            }
    }))
}

/// Recheck this Share only, including changes since the last minute sample.
/// Snapshot acquisition must precede taking the global connection.
pub(crate) async fn live(state: &ServerState, seller: &str, payload: &Value) -> Result<bool> {
    let Some(id) = payload["notificationObjectId"].as_str() else {
        return Ok(false);
    };
    let network = Snapshot::new(state).await;
    let c = state.store.conn.lock().await;
    let store = &state.store;
    let market = store.market_email.as_str();
    if !network.open(&c, store)? {
        return Ok(false);
    }
    let Some(h) = head(&c, id, market)? else {
        return Ok(false);
    };
    if h.seller != seller {
        return Ok(false);
    }
    if let Some(ended) = h.ended {
        return Ok(end_reason(&ended).is_some_and(|reason| payload["reason"] == reason));
    }
    let mut skip = HashSet::new();
    let items = crate::store::sampled_shares(&c, market, Some(id), &mut skip)?;
    if skip.contains(id) {
        return Ok(false);
    }
    let Some((install, s)) = items.first() else {
        return Ok(false);
    };
    let ts = now();
    let products = supply::products(&c)?;
    let source = network.source(&c, install, s, market)?;
    let mut samples = Samples::default();
    for (supplier, p) in products
        .iter()
        .filter(|p| p.enabled)
        .flat_map(Product::endpoints)
    {
        if source.listing.covers(s, p.api, supplier, &p.model) {
            samples.merge(
                supply::evaluate(&c, store, &network, &items, &p, ts, View::Sample)?.samples,
            );
        }
    }
    let reason = samples.reason(&c, market, &network, &items[0], &products, ts)?;
    Ok(payload["reason"] == reason
        && (reason != "suspended"
            || payload["allShares"]
                == matches!(
                    supply::pause(&c, seller, id, true)?,
                    Some(supply::Pause::Seller)
                )))
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: i64 = 1_800_000_000_000;

    #[test]
    fn readiness_counts_any_accepting_offer_once_without_changing_notice_priority() {
        let mut samples = Samples::default();
        samples.merge(vec![
            ("a".into(), "ready"),
            ("b".into(), "cooldown"),
            ("c".into(), "usage_rejected"),
            ("d".into(), "offline"),
            ("e".into(), "cooldown"),
            ("f".into(), "syncing"),
            ("g".into(), "schedule_waiting"),
        ]);
        samples.merge(vec![("a".into(), "busy"), ("b".into(), "busy")]);
        assert_eq!(
            samples.take_ready(),
            ReadyShares::from(["a".into(), "b".into()])
        );
        assert_eq!(samples.reasons["b"], "cooldown");
    }

    fn listing() -> Head {
        Head {
            share: "x".into(),
            seller: "s".into(),
            label: "studio-pro".into(),
            applied: T,
            ended: None,
        }
    }

    fn notices(c: &Connection) -> Vec<(String, Value)> {
        c.prepare("SELECT event_kind,payload_json FROM market_notification_outbox
            WHERE object_kind='token_listing' AND recipient_user_id='s' AND mandatory=0 ORDER BY rowid")
            .unwrap().query_map([],|r| Ok((r.get(0)?,serde_json::from_str(&r.get::<_,String>(1)?).unwrap())))
            .unwrap().collect::<crate::db::Result<_>>().unwrap()
    }

    #[test]
    fn global_review_and_private_blocks_are_distinct() {
        let c = crate::test_support::database().unwrap();
        crate::market_reconcile::case_tx(&c, "journal_unsealed", "journal", "j", &time(T).unwrap())
            .unwrap();
        let ready = supply::seller_finance_ready(&c, "s").unwrap();
        let review = supply::pause(&c, "s", "x", ready).unwrap().unwrap();
        assert_eq!(review.reason(), "finance_review");
        observe_tx(&c, &listing(), review.reason(), T).unwrap();
        observe_tx(&c, &listing(), "ready", T + MINUTE).unwrap();
        assert!(notices(&c).is_empty());
        c.execute(
            "INSERT INTO token_market_blocks VALUES('share','x','private note')",
            [],
        )
        .unwrap();
        let manual = supply::pause(&c, "s", "x", true).unwrap().unwrap();
        assert_eq!((manual.reason(), manual.scope()), ("suspended", "share"));
        c.execute(
            "INSERT INTO token_market_blocks VALUES('seller','s','private note')",
            [],
        )
        .unwrap();
        let seller = supply::pause(&c, "s", "x", true).unwrap().unwrap();
        assert_eq!(seller.scope(), "seller");
        observe_tx(&c, &listing(), seller.reason(), T + 2 * MINUTE).unwrap();
        let events = notices(&c);
        assert_eq!(events[0].1["allShares"], true);
        assert!(!events[0].1.to_string().contains("private note"));
    }

    #[test]
    fn only_a_total_stop_of_recent_or_previously_ready_supply_counts() {
        let c = crate::test_support::database().unwrap();
        let mut h = listing();
        h.applied -= 86_400_001;
        observe_tx(&c, &h, "grant_expired", T).unwrap();
        assert!(notices(&c).is_empty());
        let mut samples = Samples::default();
        samples.merge(vec![("x".into(), "model_denied"), ("x".into(), "ready")]);
        samples.merge(vec![("x".into(), "provider_unavailable")]);
        assert_eq!(samples.reasons["x"], "ready");
        observe_tx(&c, &h, samples.reasons["x"], T + MINUTE).unwrap();
        assert!(notices(&c).is_empty());
        observe_tx(&c, &h, "schedule_ended", T + 2 * MINUTE).unwrap();
        assert_eq!(notices(&c)[0].0, STOPPED);
        for reason in [
            "offline",
            "finance_review",
            "paused",
            "schedule_waiting",
            "busy",
            "cooldown",
            "syncing",
            "quota",
            "stopped",
            "rental",
            "free_share",
            "personal_only",
            "unknown",
        ] {
            assert_eq!(rule(reason), None);
        }
        let mut p = ShareUserPolicy {
            token_limit: Some(10),
            ..Default::default()
        };
        assert!(cumulative(&p));
        p.token_period = ShareTokenPeriod::AccountReset;
        assert!(!cumulative(&p));
    }

    #[test]
    fn uninterrupted_delays_survive_restart_and_recovery_is_emitted_once() {
        for (reason, minutes) in [
            ("account_refused", 5),
            ("provider_unavailable", 10),
            ("grant_limit", 10),
            ("health", 30),
        ] {
            let c = crate::test_support::database().unwrap();
            // Every sample starts from the database without any worker state.
            let sample = |at, why| observe_tx(&c, &listing(), why, T + at).unwrap();
            sample(0, reason);
            sample(MINUTE, "offline");
            sample(2 * MINUTE, reason);
            let due = (minutes + 2) * MINUTE;
            sample(due - 1, reason);
            assert!(notices(&c).is_empty());
            sample(due, reason);
            sample(2 * 86_400_000, reason);
            let mut old = notices(&c)[0].1.clone();
            old["notificationObjectId"] = json!("x");
            assert!(current_tx(&c, "s", STOPPED, &old).unwrap());
            assert!(!current_tx(&c, "other", STOPPED, &old).unwrap());
            sample(2 * 86_400_000 + 1, "busy");
            assert!(!current_tx(&c, "s", STOPPED, &old).unwrap());
            let back = 2 * 86_400_000 + 2;
            sample(back, "ready");
            // A short recovery is the same incident: nothing new is sent.
            sample(back + MINUTE, reason);
            sample(back + 40 * MINUTE, reason);
            sample(back + 41 * MINUTE, "ready");
            sample(back + 45 * MINUTE, "busy");
            assert_eq!(notices(&c).len(), 1);
            sample(back + 51 * MINUTE, "ready");
            sample(back + 52 * MINUTE, "ready");
            assert_eq!(
                notices(&c).iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
                [STOPPED, RESUMED]
            );
        }
    }

    #[test]
    fn waiting_can_escalate_only_once_and_stale_instructions_do_not_return() {
        let c = crate::test_support::database().unwrap();
        let sample = |minute, why| observe_tx(&c, &listing(), why, T + minute * MINUTE).unwrap();
        sample(0, "usage_rejected");
        let mut old = notices(&c)[0].1.clone();
        old["notificationObjectId"] = json!("x");
        sample(1, "provider_unavailable");
        assert!(!current_tx(&c, "s", STOPPED, &old).unwrap());
        sample(10, "provider_unavailable");
        assert_eq!(notices(&c).len(), 1);
        sample(11, "provider_unavailable");
        sample(12, "usage_rejected");
        sample(13, "listing_ended");
        assert_eq!(notices(&c).len(), 3);
        sample(14, "ready");
        sample(24, "ready");
        sample(25, "usage_rejected");
        assert!(!current_tx(&c, "s", STOPPED, &old).unwrap());
        assert_eq!(notices(&c).len(), 5);
    }

    #[test]
    fn a_listing_that_ends_while_stopped_is_told_once() {
        let c = crate::test_support::database().unwrap();
        let sample = |minute, why| observe_tx(&c, &listing(), why, T + minute * MINUTE).unwrap();
        sample(0, "account_refused");
        sample(5, "account_refused");
        // Signed in again, but the listing runs out before it counts as back.
        sample(6, "ready");
        sample(10, "grant_expired");
        sample(11, "grant_expired");
        sample(12, "listing_ended");
        let told: Vec<_> = notices(&c).iter().map(|n| n.1["reason"].clone()).collect();
        assert_eq!(told, ["account_refused", "grant_expired"]);
    }

    #[test]
    fn an_ended_listing_without_a_grant_is_not_lost_or_replayed() {
        let c = crate::test_support::database().unwrap();
        assert!(head(&c, "x", "market").unwrap().is_none());
        audit(&c, "router", "listing_ended", "x", json!({}), T - 1).unwrap();
        c.execute("INSERT INTO token_market_listings(operation,share_id,installation,owner,seller,market,pool,scope,created_ms,applied_ms,retired_ms,reason)
            VALUES('op','x','i','owner','s','market','pool','[]',1,1,2,'grant_removed')",[]).unwrap();
        ended_tx(&c, "market", T, &mut None).unwrap();
        assert!(notices(&c).is_empty());
        audit(
            &c,
            "router",
            "listing_ended",
            "x",
            json!({"operation":"op"}),
            T + 1,
        )
        .unwrap();
        ended_tx(&c, "market", T + 2, &mut None).unwrap();
        ended_tx(&c, "market", T + 3, &mut None).unwrap();
        assert_eq!(notices(&c).len(), 1);
        assert_eq!(notices(&c)[0].1["reason"], "listing_ended");
        assert_eq!(end_reason("withdrawn"), None);
    }
}
