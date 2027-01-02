//! Money and life cycle of daily quota on a real migrated database. A fake
//! Client answers the control queue; time only moves when a test says so.
use super::*;
use crate::market_provider_finance::checked_holds;
use crate::market_wallet as wallet;
use orders::Buyer;

mod access;
mod connection;
mod content_changes;
mod custom_source;
mod day_usage;
mod downtime;
mod ending;
mod entry;
mod interruptions;
mod listing_expiring;
mod listings;
mod market_reads;
mod market_uptime;
mod offline_retention;
mod order_failures;
mod performance;
mod periods;
mod plan_advice;
mod provider_offers;
mod quota_fit;
mod quota_guidance;
mod rechecks;
mod reconciliation;
mod records;
mod renewals;
mod seller_load;
mod selling;
mod spare_quota;
mod start_wait;
mod web_search;
mod whole_share;

/// 10:00 UTC on some day.
pub(crate) const T: i64 = 1_800_000_000_000 / DAY_MS * DAY_MS + 10 * HOUR_MS;
const USD: i64 = 8_640_000;
pub(crate) const SHARE: &str = "share-a";
const TERMS: offers::Terms = offers::Terms {
    total_daily_usd: 300,
    min_daily_usd: 30,
    rate_milli: 50,
    allow_seven_days: None,
    allow_web_search: None,
    trial_enabled: true,
    whole: false,
};
/// $30 a day at 0.05, for 30 days.
const MONTH: i64 = 45 * USD;

fn buyer(name: &str) -> Buyer {
    Buyer {
        id: name.into(),
        email: format!("{name}@example.org"),
    }
}

fn client_lease(c: &Connection, state: &str) {
    c.execute(
        "INSERT INTO online_client_listings(installation_id,seller_id,owner_email,state,revision,sequence,
         cycle_price_minor,updated_at,healthy,observed_at,check_json)
         VALUES('client-a','seller','seller@example.org','listed',1,1,0,unixepoch(),1,unixepoch(),
         json_object('exclusiveManagement',json('true')))",
        [],
    )
    .unwrap();
    crate::test_support::online_lease(
        c,
        "client-lease",
        "client-a",
        "seller",
        "renter",
        "2026-01-01T00:00:00Z",
    );
    c.execute(
        "UPDATE online_client_leases SET state=?1,activated_at=NULL WHERE id='client-lease'",
        params![state],
    )
    .unwrap();
}

fn client_lease_reason(error: &AppError) -> String {
    match error {
        AppError::Coded { details, .. } => {
            details["reason"].as_str().unwrap_or_default().to_owned()
        }
        _ => String::new(),
    }
}

fn user(c: &Connection, name: &str, ts: i64) {
    c.execute(
        "INSERT INTO users(id,email_normalized,created_at,last_login_at,email_verified_at) VALUES(?1,?2,?3,?3,?3)",
        params![name, format!("{name}@example.org"), time(ts).unwrap()],
    )
    .unwrap();
}

fn fund(c: &Connection, name: &str, usd: i64) {
    let order = Uuid::new_v4().to_string();
    wallet::credit_verified_topup_tx(c, name, &order, usd * 100, &order, &time(T).unwrap())
        .unwrap();
}

pub(crate) fn share(c: &Connection, id: &str) {
    let at = time(T).unwrap();
    c.execute(
        "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,subdomain,app_type,
         enabled_codex,token_limit,parallel_limit,tokens_used,requests_count,share_status,created_at,expires_at,
         user_grants_json,bindings_json,supported_user_token_periods_json,config_revision,updated_at,
         share_access_policy_version,runtime_refreshed_at)
         VALUES(?1,?1,'client-a',?1,'seller@example.org',?1,'codex',1,-1,8,0,0,'active',?2,'9999-12-31T23:59:59Z',
         '{}','{\"codex\":\"p\"}','[\"day\"]',1,?2,?3,?2)",
        params![
            id,
            at,
            i64::from(crate::models::GRANT_CAPABILITY_CONTRACT_VERSION)
        ],
    )
    .unwrap();
}

/// A seller with one Share on sale and two buyers with $1000 each.
pub(crate) fn market() -> (Connection, String) {
    let c = crate::test_support::database().unwrap();
    let offer = stock(&c);
    (c, offer)
}

pub(crate) fn stock(c: &Connection) -> String {
    for name in ["seller", "ann", "bob"] {
        user(c, name, T);
    }
    fund(c, "ann", 1000);
    fund(c, "bob", 1000);
    share(c, SHARE);
    c.execute(
        "INSERT INTO installations(id,public_key,platform,app_version,created_at,last_seen_at,control_secret_b64)
         VALUES('client-a','key','linux','1',?1,?1,'local')",
        params![time(T).unwrap()],
    )
    .unwrap();
    c.execute_batch(
        "INSERT INTO share_value_pricing_snapshots VALUES('rev','{}',1,'model-prices',1);
         INSERT INTO share_value_pricing_config VALUES(1,'rev',1);
         INSERT INTO share_value_pricing_acks VALUES('client-a','rev',1);
         UPDATE share_daily_policy SET sales_enabled=1;",
    )
    .unwrap();
    usage::supported_tx(c, "client-a", true, None, T).unwrap();
    alive(c, T);
    let seller = offers::Seller {
        id: "seller".into(),
        email: "seller@example.org".into(),
    };
    atomic(c, |c| offers::create(c, &seller, SHARE, &TERMS, T)).unwrap()
}

#[test]
fn catalog_distinguishes_credit_packs_from_official_windows() {
    let (c, _) = market();
    let mut q = crate::account_credits::spent(T)
        .codex
        .unwrap()
        .quota
        .unwrap();
    let item = |quota: &crate::models::ShareUpstreamQuota, blocked| {
        let runtime =
            json!({"codex":{"app":"codex","kind":"official","quotaBlocked":blocked,"quota":quota}});
        c.execute(
            "UPDATE shares SET app_runtimes_json=?1 WHERE share_id=?2",
            params![runtime.to_string(), SHARE],
        )
        .unwrap();
        views::catalog(&c, None, 30, None, T).unwrap()["items"][0].clone()
    };
    let candidate = |ts| {
        views::candidate(&c, SHARE.into(), false, ts)
            .unwrap()
            .unwrap()
            .view
    };
    let reset = T + HOUR_MS;
    q.blocked_until = Some(time(reset).unwrap());
    let down = item(&q, true);
    assert_eq!(down["blockedReason"], "quota_blocked");
    assert_eq!(down["creditsUsedUp"], true);
    assert_eq!(down["outageResetMs"], reset);
    let providers = json!({"codex":[{"app":"codex","id":"p","name":"test","enabled":true,
        "quotaBlocked":true,"quota":q}]});
    q.blocked_until = None;
    assert!(item(&q, true)["outageResetMs"].is_null());
    let seller = candidate(T);
    assert_eq!(seller["currentIssue"], "quota_blocked");
    assert_eq!(seller["creditsUsedUp"], true);
    let offline = candidate(T + DAY_MS);
    assert_eq!(offline["currentIssue"], "share_offline");
    assert!(offline.get("creditsUsedUp").is_none());
    q.blocked_reason = None;
    assert!(item(&q, true).get("creditsUsedUp").is_none());
    assert!(candidate(T).get("creditsUsedUp").is_none());

    // Only the bound provider observed the refusal at this timestamp.
    c.execute(
        "UPDATE shares SET app_providers_json=?1 WHERE share_id=?2",
        params![providers.to_string(), SHARE],
    )
    .unwrap();
    let bound = item(&crate::account_credits::sample(T).quota.unwrap(), false);
    assert_eq!(bound["creditsUsedUp"], true);
    assert_eq!(bound["outageResetMs"], reset);
}

#[test]
fn spent_credits_open_an_account_outage_on_a_listed_share() {
    let (c, _) = market();
    let mut apps = crate::account_credits::spent(T);
    let quota = apps.codex.as_mut().unwrap().quota.as_mut().unwrap();
    // A pack's ordinary end must never masquerade as a reset.
    quota.blocked_until = None;
    quota.tiers.remove(0);
    quota.tiers[0].label = "30d".into();
    quota.tiers[0].resets_at = Some(time(T + HOUR_MS).unwrap());
    c.execute(
        "UPDATE shares SET app_runtimes_json=?1 WHERE share_id=?2",
        params![serde_json::to_string(&apps).unwrap(), SHARE],
    )
    .unwrap();
    outage::evaluate(&c, SHARE, T + 1).unwrap();
    assert_eq!(
        outage::current(&c, SHARE).unwrap().unwrap().1,
        "quota_blocked"
    );
    let account = limits::account_limit_tx(&c, SHARE, T + 1).unwrap().unwrap();
    assert!(account.interrupted);
    assert_eq!(account.reset, None);
}

/// The Client and the route are fine at `ts`.
pub(crate) fn alive(c: &Connection, ts: i64) {
    c.execute(
        "INSERT OR REPLACE INTO share_health_checks(share_id,checked_at,is_healthy,status,reason,router_epoch)
         SELECT share_id,?1,1,'healthy','test','test' FROM shares",
        params![ts / 1000],
    )
    .unwrap();
    c.execute(
        "UPDATE shares SET runtime_refreshed_at=?1",
        params![time(ts).unwrap()],
    )
    .unwrap();
}

fn model_probe(c: &Connection, model: &str, status: &str, ts: i64) {
    let checked = ts / 1000;
    c.execute(
        "INSERT INTO share_model_health_checks(
            request_id,share_id,subdomain,app_type,requested_model,actual_model,status,checked_at,source)
         VALUES(?1,?2,?2,'codex',?3,?3,?4,?5,'test')",
        params![
            Uuid::new_v4().to_string(),
            SHARE,
            model,
            status,
            checked
        ],
    )
    .unwrap();
    let recent = rows(
        c,
        "SELECT status FROM share_model_health_checks
         WHERE share_id=?1 AND app_type='codex' AND requested_model=?2
         ORDER BY checked_at DESC,id DESC LIMIT 3",
        params![SHARE, model],
        |r| r.get::<_, String>(0),
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_model_health_state(
            share_id,app_type,requested_model,actual_model,last_status,
            last_success_at,last_failed_at,last_checked_at,recent_results_json,error_message,updated_at)
         VALUES(?1,'codex',?2,?2,?3,
            CASE WHEN ?3 IN ('success','degraded') THEN ?4 END,
            CASE WHEN ?3='failed' THEN ?4 END,
            ?4,?5,NULL,?4)
         ON CONFLICT(share_id,app_type,requested_model) DO UPDATE SET
            actual_model=excluded.actual_model,
            last_status=excluded.last_status,
            last_success_at=CASE WHEN excluded.last_status IN ('success','degraded')
                THEN excluded.last_checked_at ELSE share_model_health_state.last_success_at END,
            last_failed_at=CASE WHEN excluded.last_status='failed'
                THEN excluded.last_checked_at ELSE share_model_health_state.last_failed_at END,
            last_checked_at=excluded.last_checked_at,
            recent_results_json=excluded.recent_results_json,
            updated_at=excluded.updated_at",
        params![
            SHARE,
            model,
            status,
            checked,
            serde_json::to_string(&recent).unwrap()
        ],
    )
    .unwrap();
}

fn model_unavailable_since(c: &Connection, ts: i64) -> Option<i64> {
    crate::share_market::daily::model_unavailable_since_tx(
        c,
        SHARE,
        "codex",
        chrono::DateTime::from_timestamp_millis(ts).unwrap(),
    )
    .unwrap()
}

/// Nothing happened to the Share up to `ts`; then one maintenance pass.
fn pass(c: &Connection, ts: i64) {
    alive(c, ts);
    c.execute(
        "INSERT INTO share_daily_watch SELECT share_id,?1 FROM shares WHERE true
         ON CONFLICT(share_id) DO UPDATE SET evaluated_ms=max(evaluated_ms,excluded.evaluated_ms)",
        params![ts - 20_000],
    )
    .unwrap();
    worker::sweep_for_test(c, ts);
}

fn down(c: &Connection, from: i64, to: Option<i64>) {
    c.execute(
        "INSERT INTO share_daily_outages(share_id,started_ms,ended_ms,reason) VALUES(?1,?2,?3,'test')",
        params![SHARE, from, to],
    )
    .unwrap();
}

/// The Client answers everything in its queue, oldest first.
fn client(c: &Connection, applied: bool, ts: i64) -> Vec<String> {
    let queue: Vec<(String, String, Option<String>)> = rows(
        c,
        "SELECT id,action,policy_json FROM share_control_operations WHERE status IN ('pending','dispatched')
         ORDER BY share_sequence",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap();
    queue
        .into_iter()
        .map(|(id, action, policy)| {
            c.execute(
                "UPDATE share_control_operations SET status=?2,attempts=1,updated_at=?3 WHERE id=?1",
                params![id, if applied { "applied" } else { "rejected" }, time(ts).unwrap()],
            )
            .unwrap();
            atomic(c, |c| control::finished_tx(c, &id, ts)).unwrap();
            let limit = policy.map(|policy| {
                let policy: ShareUserPolicy = serde_json::from_str(&policy).unwrap();
                assert_eq!(policy.daily_quota, policy.value_quota.is_some());
                policy
                    .value_quota
                    .map_or("unlimited".into(), |quota| quota.limit_usd_micros)
            });
            limit.map_or(action, |limit| format!("upsert {limit}"))
        })
        .collect()
}

fn buy(c: &Connection, who: &Buyer, offer: &str, daily: i64, ts: i64) -> Result<String> {
    alive(c, ts);
    let quote = atomic(c, |c| {
        orders::quote(c, who, offer, daily, PERIOD_DAYS, false, ts)
    })?;
    let key = Uuid::new_v4().to_string();
    atomic(c, |c| orders::purchase(c, who, &quote.id, &key, ts))
}

/// Bought and confirmed.
fn subscribed(c: &Connection, who: &Buyer, offer: &str, daily: i64, ts: i64) -> String {
    let id = buy(c, who, offer, daily, ts).unwrap();
    client(c, true, ts);
    assert_eq!(status(c, &id), "active");
    id
}

fn status(c: &Connection, id: &str) -> String {
    sub(c, id).unwrap().status
}

fn wallet_of(c: &Connection, name: &str) -> (i64, i64) {
    let w = wallet::wallet_snapshot_tx(c, name).unwrap();
    (w.available_units, w.held_units)
}

fn code<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().code().unwrap_or("none").to_owned()
}

fn lots(c: &Connection, sub: &str) -> Vec<Lot> {
    rows(
        c,
        &format!(
            "SELECT {LOT} FROM share_daily_lots WHERE subscription_id=?1 ORDER BY created_ms,id"
        ),
        params![sub],
        lot_row,
    )
    .unwrap()
}

fn total(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn note_count(c: &Connection, user: &str, kind: &str) -> i64 {
    c.query_row(
        "SELECT COUNT(*) FROM market_notification_outbox WHERE recipient_user_id=?1 AND event_kind=?2",
        params![user, kind],
        |r| r.get(0),
    )
    .unwrap()
}

fn assert_paid_end(c: &Connection, buyer: &str, reason: &str, refund: i64) {
    let kind = "share_daily_ended";
    for (user, role) in [(buyer, "buyer"), ("seller", "provider")] {
        assert_eq!(note_count(c, user, kind), 1);
        let p = interruptions::payload(c, user, kind);
        assert_eq!(p["role"], role);
        assert_eq!(p["reason"], reason);
        assert!(p.get("amountUnits").is_none());
        if refund == 0 {
            assert!(p.get("refundUnits").is_none());
            let copy = crate::market_notifications::localized_copy(kind, &p).unwrap();
            assert!(copy.zh.ends_with("这份订阅不会再扣续订费。"));
            assert!(
                copy.en
                    .ends_with("There will be no further renewal charges.")
            );
        } else {
            assert_eq!(p["refundUnits"], units(refund));
        }
    }
}

fn projection(
    s: &Sub,
    used_picos: i128,
    ts: i64,
    watermark: u64,
) -> crate::share_value_pricing::ValueQuotaStatus {
    let day = day_of(ts);
    crate::share_value_pricing::ValueQuotaStatus {
        email: s.email.clone(),
        policy_epoch: "test".into(),
        window_id: format!("Day:{day}:{}", day + 1),
        window_starts_at_ms: day * DAY_MS,
        resets_at_ms: Some((day + 1) * DAY_MS),
        metered_from_ms: day * DAY_MS,
        active_pricing_revision: "rev".into(),
        usage_pricing_revisions_digest: "digest".into(),
        usage_watermark: watermark,
        limit_usd_micros: Some((s.current * 1_000_000).to_string()),
        used_picos: used_picos.to_string(),
        observed_picos: "0".into(),
        manual_offset_picos: "0".into(),
        pending_risk_picos: "0".into(),
        metering_status: "ok".into(),
        synced_at_ms: ts,
        unpriced_requests: None,
        unpriced_tokens: None,
        unpriced_models: None,
    }
}

fn snapshot(c: &Connection, id: &str, used_picos: i128, ts: i64, watermark: u64) {
    let s = sub(c, id).unwrap();
    usage::snapshot_at_tx(
        c,
        &s.share,
        Some(&s.entitlement),
        &projection(&s, used_picos, ts, watermark),
        ts,
    )
    .unwrap();
}

/// Money: every lot holds what it owes, and the ledger audit finds nothing.
fn sound(c: &Connection) {
    assert_eq!(
        rows(c, "SELECT id FROM share_daily_mismatches", [], |r| r
            .get::<_, String>(0))
        .unwrap(),
        Vec::<String>::new()
    );
    let at = time(T + 400 * DAY_MS).unwrap();
    assert_eq!(
        crate::market_reconcile::audit_finance_tx(c, &at).unwrap(),
        0
    );
    assert_eq!(
        total(
            c,
            "SELECT COALESCE(SUM(signed_units),0) FROM market_journal_postings"
        ),
        0
    );
}

fn statement(c: &Connection, id: &str, day: i64, usd: i64) -> Value {
    let s = sub(c, id).unwrap();
    usage::statement_tx(
        c,
        "client-a",
        &usage::Statement {
            share_id: s.share,
            entitlement_id: s.entitlement,
            day,
            used_picos: quota_picos(usd).to_string(),
            usage_watermark: 9,
            unpriced_requests: 0,
        },
    )
    .unwrap()
}

/// A finished day with this usage, without the real clock's "not over yet".
fn used(c: &Connection, id: &str, day: i64, usd: i64, last: bool) {
    c.execute(
        "INSERT INTO share_daily_usage VALUES(?1,?2,?3,1,?4,0,?5)",
        params![id, day, quota_picos(usd).to_string(), last, T],
    )
    .unwrap();
}

#[test]
fn overflow_requires_consent_and_a_live_paid_subscription_for_this_buyer() {
    use crate::token_market::{KeyVault, overflow};
    use usage::Reason;
    let (c, offer) = market();
    let who = buyer("ann");
    let id = subscribed(&c, &who, &offer, 30, T);
    let vault = KeyVault::for_test();
    let configure = |limit: Option<i64>, consent: bool, revision: i64, outage: Option<bool>| {
        let input = serde_json::from_value(
            json!({"limitUsd":limit, "revision":revision, "acceptPaidThirdParty":consent,"outage":outage}),
        )
        .unwrap();
        atomic(&c, |c| {
            overflow::configure_tx(
                c,
                &vault,
                "ann",
                &id,
                sub(c, &id)?.overflow_key.as_deref(),
                input,
                T,
            )
        })
    };
    let set = |limit, consent, revision| configure(limit, consent, revision, None);
    let get = |at| {
        usage::overflow_tx(&c, SHARE, "ann", &who.email, Reason::Quota, at)
            .unwrap()
            .grant
    };
    let offline = || {
        usage::overflow_tx(&c, SHARE, "ann", &who.email, Reason::Outage, T)
            .unwrap()
            .grant
    };
    c.execute("UPDATE token_market_settings SET enabled=0", [])
        .unwrap();
    assert!(set(Some(5), true, 0).is_err());
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    assert!(set(Some(5), false, 0).is_err());
    assert!(set(Some(0), true, 0).is_err());
    assert!(get(T).is_none());
    assert_eq!(total(&c, "SELECT count(*) FROM token_market_keys"), 0);
    set(Some(5), true, 0).unwrap();
    pause_rentals(&c);
    let grant = get(T).unwrap();
    assert!(!grant.exhausted);
    let first = offline().unwrap();
    assert_eq!(first.key, grant.key);
    first.verify(&c, T).unwrap();
    // Simulate an existing 0205 Key with the migration's default.
    c.execute("UPDATE share_daily_subscriptions SET overflow_outage=0", [])
        .unwrap();
    assert!(offline().is_none());
    assert!(first.verify(&c, T).is_err());
    grant.verify(&c, T).unwrap();
    assert!(
        usage::overflow_tx(&c, SHARE, "bob", &who.email, Reason::Outage, T)
            .unwrap()
            .grant
            .is_none()
    );
    assert!(
        usage::overflow_tx(&c, SHARE, "ann", &buyer("bob").email, Reason::Quota, T)
            .unwrap()
            .grant
            .is_none()
    );
    let mut s = sub(&c, &id).unwrap();
    s.whole = true;
    assert!(!s.can_continue(T));
    s.whole = false;
    s.trial = true;
    assert!(!s.can_continue(T));
    assert!(get((day_of(T) + PERIOD_DAYS) * DAY_MS).is_none());
    snapshot(&c, &id, quota_picos(30), T, 1);
    assert_eq!(
        total(
            &c,
            "SELECT json_extract(payload_json,'$.overflowLimitUsd') FROM market_notification_outbox WHERE event_kind='share_daily_quota_used'"
        ),
        5
    );
    let midnight = (day_of(T) + 1) * DAY_MS;
    assert!(get(midnight - 1).unwrap().exhausted);
    assert!(!get(midnight).unwrap().exhausted);
    assert!(grant.verify(&c, midnight).is_err());
    assert_eq!(
        code(orders::expansion_quote(&c, &who, &id, 60, T)),
        "MARKET_RENTALS_PAUSED"
    );
    c.execute("UPDATE market_finance_control SET new_orders_paused=0", [])
        .unwrap();
    let quote = orders::expansion_quote(&c, &who, &id, 60, T).unwrap();
    orders::expand(&c, &who, &id, &quote.id, "key-grow-overflow", None, T).unwrap();
    client(&c, true, T);
    assert!(!get(T).unwrap().exhausted);
    assert!(grant.verify(&c, T).is_err());
    set(Some(12), false, 1).unwrap();
    assert!(offline().is_none());
    configure(Some(12), false, 2, Some(true)).unwrap();
    let outage = offline().unwrap();
    assert_eq!(outage.key, grant.key);
    set(Some(12), false, 3).unwrap();
    outage.verify(&c, T).unwrap();
    configure(Some(12), false, 4, Some(false)).unwrap();
    assert!(offline().is_none());
    assert!(outage.verify(&c, T).is_err());
    let key = get(T).unwrap().key;
    assert_eq!(key, grant.key);
    assert_eq!(
        overflow::view(&c, "ann", &id, Some(&key), T).unwrap()["limitUsd"],
        12
    );
    overflow::revoke_tx(&c, "bob", &key, T).unwrap();
    assert!(get(T).is_some());
    overflow::revoke_tx(&c, "ann", &key, T).unwrap();
    assert!(get(T).is_none());
    set(Some(5), true, 0).unwrap();
    set(None, false, 1).unwrap();
    assert!(!sub(&c, &id).unwrap().overflow_outage);
    assert!(offline().is_none());
    assert!(get(T).is_none());
    set(Some(5), true, 0).unwrap();
    renewal::close(&c, &sub(&c, &id).unwrap(), "test", T).unwrap();
    assert!(get(T).is_none());
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM token_market_keys WHERE revoked_ms IS NULL"
        ),
        0
    );
}

#[test]
fn quota_warnings_are_once_per_day_and_quota_amount() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let quota = quota_picos(30);
    snapshot(&c, &id, quota * 79 / 100, T, 1);
    snapshot(&c, &id, quota * 4 / 5, T, 2);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 1);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_used"), 0);
    snapshot(&c, &id, quota * 4 / 5, T, 3);
    snapshot(&c, &id, quota - 1, T, 4);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 1);
    snapshot(&c, &id, quota, T, 5);
    snapshot(&c, &id, quota, T, 6);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 1);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_used"), 1);
    let payload: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE recipient_user_id='ann' AND event_kind='share_daily_quota_used'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["dailyUsd"], 30);
    assert_eq!(payload["day"], day_of(T));
    assert_eq!(payload["resetsAtMs"], (day_of(T) + 1) * DAY_MS);
    assert_eq!(payload["usedPicos"], quota.to_string());

    // Crossing straight to 100% sends only the exhausted notice.
    let bob = buyer("bob");
    let direct = subscribed(&c, &bob, &offer, 30, T);
    snapshot(&c, &direct, quota, T, 1);
    assert_eq!(note_count(&c, "bob", "share_daily_quota_low"), 0);
    assert_eq!(note_count(&c, "bob", "share_daily_quota_used"), 1);

    // After an expansion the same day has a new quota in its dedupe key.
    let quote = orders::expansion_quote(&c, &ann, &id, 60, T).unwrap();
    orders::expand(&c, &ann, &id, &quote.id, "key-grow-notice", None, T).unwrap();
    assert_eq!(client(&c, true, T), ["upsert 60000000"]);
    snapshot(&c, &id, quota, T, 7);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 1);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_used"), 1);
    snapshot(&c, &id, quota_picos(48), T, 8);
    snapshot(&c, &id, quota_picos(60), T, 9);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 2);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_used"), 2);

    // A new UTC day starts a new pair.
    snapshot(&c, &id, quota_picos(48), T + DAY_MS, 10);
    snapshot(&c, &id, quota_picos(60), T + DAY_MS, 11);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 3);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_used"), 3);
}

#[test]
fn quota_warnings_skip_other_products_inactive_rows_and_old_days() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let quota = quota_picos(30);
    // Yesterday's total, reported today.
    let s = sub(&c, &id).unwrap();
    usage::snapshot_at_tx(
        &c,
        &s.share,
        Some(&s.entitlement),
        &projection(&s, quota, T - DAY_MS, 1),
        T,
    )
    .unwrap();
    c.execute(
        "UPDATE share_daily_subscriptions SET whole=1 WHERE id=?1",
        params![id],
    )
    .unwrap();
    snapshot(&c, &id, quota, T, 2);
    c.execute(
        "UPDATE share_daily_subscriptions SET whole=0,status='ended' WHERE id=?1",
        params![id],
    )
    .unwrap();
    snapshot(&c, &id, quota, T, 3);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_low"), 0);
    assert_eq!(note_count(&c, "ann", "share_daily_quota_used"), 0);

    user(&c, "cat", T);
    let trial = orders::trial(&c, &buyer("cat"), &offer, T).unwrap();
    snapshot(&c, &trial, quota, T, 1);
    assert_eq!(note_count(&c, "cat", "share_daily_quota_low"), 0);
    assert_eq!(note_count(&c, "cat", "share_daily_quota_used"), 0);
}

#[test]
fn a_month_is_held_taken_on_confirmation_and_paid_out_day_by_day() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = buy(&c, &ann, &offer, 30, T).unwrap();
    assert_eq!(status(&c, &id), "pending");
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, MONTH));
    sound(&c);
    assert_eq!(client(&c, true, T + 1000), ["upsert 30000000"]);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
    sound(&c);
    // Cancelled at once: the paid period still runs to its end.
    let s = sub(&c, &id).unwrap();
    orders::set_next(&c, &ann, &id, 0, None, s.revision, T + 2000).unwrap();
    for day in 1..=29 {
        pass(&c, T + day * DAY_MS);
        assert_eq!(status(&c, &id), "active");
    }
    pass(&c, T + 30 * DAY_MS);
    assert_eq!(status(&c, &id), "closing");
    assert_paid_end(&c, "ann", "cancelled", 0);
    assert_eq!(client(&c, true, T + 30 * DAY_MS), ["revoke"]);
    assert_eq!(status(&c, &id), "ended");
    // The first days are out of escrow, the last week is not.
    let paid = total(
        &c,
        "SELECT COUNT(*) FROM share_daily_settlements WHERE payout='credited'",
    );
    assert_eq!(paid, 23);
    sound(&c);
    pass(&c, T + 38 * DAY_MS);
    let cut = total(
        &c,
        "SELECT SUM(commission_units) FROM share_daily_settlements",
    );
    assert_eq!(wallet_of(&c, "seller"), (MONTH - cut, 0));
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH);
    assert_eq!(lots(&c, &id)[0].status, "closed");
    sound(&c);
}

#[test]
fn a_repeated_request_buys_once_and_a_reused_key_is_refused() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let first = orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T).unwrap();
    let id = orders::purchase(&c, &ann, &first.id, "key-00000001", T).unwrap();
    // Also after the quote has expired.
    let again = orders::purchase(&c, &ann, &first.id, "key-00000001", T + HOUR_MS).unwrap();
    assert_eq!(id, again);
    assert_eq!(wallet_of(&c, "ann").1, MONTH);
    assert_eq!(
        code(orders::purchase(&c, &ann, "sdq_other", "key-00000001", T)),
        "DAILY_REQUEST_KEY_REUSED"
    );
    assert_eq!(
        code(orders::purchase(&c, &ann, &first.id, "key-00000002", T)),
        "DAILY_QUOTE_STALE"
    );
    assert_eq!(
        code(orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T)),
        "DAILY_ALREADY_SUBSCRIBED"
    );
    sound(&c);
}

#[test]
fn installation_sales_are_private_and_count_paid_buyers_before_an_outage() {
    let (c, offer) = market();
    let owner = seller().email;
    let candidates = |id| views::candidates(&c, &owner, Some(id), T).unwrap();
    assert!(candidates("client-b").is_empty());
    let sale = || views::client_sale(&c, &candidates("client-a")[0], &policy(&c).unwrap()).unwrap();
    let id = subscribed(&c, &buyer("ann"), &offer, 45, T);
    let active = sale();
    assert_eq!(active["daily"]["status"], "active");
    assert_eq!(active["daily"]["soldDailyUsd"], 45);
    assert_eq!(active["daily"]["totalDailyUsd"], 300);
    assert_eq!(active["daily"]["startingPriceCents"], 4500);
    assert_eq!(active["affectedBuyers"], 1);
    assert!(!active.to_string().contains("ann"));
    assert!(!active.to_string().contains(&id));
    offers::set_status(&c, "seller", &offer, "paused", T).unwrap();
    assert_eq!(sale()["daily"]["status"], "paused");
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    assert_eq!(sale()["daily"]["status"], "unlisted");
    assert_eq!(sale()["affectedBuyers"], 1);
    assert_eq!(sale()["daily"]["canList"], true);
    c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
        .unwrap();
    assert_eq!(sale()["daily"]["canList"], false);
    assert_eq!(sale()["daily"]["blockedReason"], "DAILY_SALES_DISABLED");
}

#[tokio::test]
async fn dashboard_paid_counts_exclude_trials_and_ended_orders_and_are_private() {
    use crate::store::tests::{insert_installation, insert_share, test_config};

    let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
    let config = test_config("dashboard-paid-counts");
    insert_installation(&store, "client-a").await;
    for id in [SHARE, "plain"] {
        insert_share(&store, "client-a", id, id, "active").await;
    }
    {
        let c = store.conn.lock().await;
        c.execute(
            "INSERT INTO share_daily_offers(id,share_id,installation_id,provider_user_id,provider_email,
             app_type,provider_type,total_daily_usd,min_daily_usd,rate_milli,status,created_ms,updated_ms)
             VALUES('offer',?1,'client-a','seller','owner@example.com','codex','openai',100,5,1,'closed',1,1)",
            params![SHARE],
        ).unwrap();
        for (id, kind, status, installation) in [
            ("ann", "paid", "active", "client-a"),
            ("bob", "paid", "renewing", "client-a"),
            ("cat", "trial", "active", "client-a"),
            ("dan", "paid", "ended", "client-a"),
            ("eve", "paid", "active", "former-client"),
        ] {
            c.execute(
                "INSERT INTO share_daily_subscriptions(id,kind,offer_id,share_id,installation_id,buyer_user_id,
                 buyer_email,provider_user_id,entitlement_id,status,created_ms,updated_ms)
                 VALUES(?1,?2,'offer',?3,?4,?1,?5,'seller',?1,?6,1,1)",
                params![id, kind, SHARE, installation, format!("{id}@example.com"), status],
            ).unwrap();
        }
    }
    let geo = crate::ServerGeo {
        lat: None,
        lon: None,
    };
    let proxy = crate::proxy::ProxyRegistry::default();
    for (email, admin, visible) in [
        (Some("owner@example.com"), false, true),
        (Some("admin@example.com"), true, true),
        (Some("ann@example.com"), false, false),
        (Some("visitor@example.com"), false, false),
        (None, false, false),
    ] {
        let page = store
            .dashboard_snapshot_for_viewer(
                &config,
                &geo,
                &proxy,
                email,
                None,
                admin,
                &crate::store::BoardHistoryCache::default(),
            )
            .await
            .unwrap();
        for (id, count) in [(SHARE, 2), ("plain", 0)] {
            let view = page.shares.iter().find(|s| s.share_id == id).unwrap();
            let wire = serde_json::to_value(view).unwrap();
            assert_eq!(wire.get("affectedBuyers"), visible.then_some(&json!(count)));
        }
    }
}

#[test]
fn the_last_quota_is_sold_once_and_no_unsellable_remainder_is_left() {
    let (c, offer) = market();
    let (ann, bob) = (buyer("ann"), buyer("bob"));
    assert_eq!(
        code(orders::quote(&c, &ann, &offer, 280, PERIOD_DAYS, false, T)),
        "DAILY_REMAINDER_TOO_SMALL"
    );
    assert_eq!(
        code(orders::quote(&c, &ann, &offer, 25, PERIOD_DAYS, false, T)),
        "DAILY_QUOTA_INVALID"
    );
    let mine = orders::quote(&c, &ann, &offer, 270, PERIOD_DAYS, false, T).unwrap();
    let theirs = orders::quote(&c, &bob, &offer, 200, PERIOD_DAYS, false, T).unwrap();
    orders::purchase(&c, &ann, &mine.id, "key-ann-0001", T).unwrap();
    assert_eq!(
        code(orders::purchase(&c, &bob, &theirs.id, "key-bob-0001", T)),
        "DAILY_CAPACITY_CHANGED"
    );
    assert_eq!(wallet_of(&c, "bob"), (1000 * USD, 0));
    buy(&c, &bob, &offer, 30, T).unwrap();
    assert_eq!(sold(&c, SHARE).unwrap(), 300);
    sound(&c);
}

#[test]
fn a_price_change_makes_open_quotes_stale() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let quote = orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T).unwrap();
    let dearer = offers::Terms {
        rate_milli: 60,
        ..TERMS
    };
    offers::update(&c, "seller", &offer, &dearer, 1, T).unwrap();
    assert_eq!(
        code(orders::purchase(&c, &ann, &quote.id, "key-ann-0001", T)),
        "DAILY_QUOTE_STALE"
    );
    assert_eq!(
        code(offers::update(&c, "seller", &offer, &TERMS, 1, T)),
        "DAILY_REVISION_CHANGED"
    );
    assert_eq!(
        code(orders::quote(
            &c,
            &buyer("seller"),
            &offer,
            30,
            PERIOD_DAYS,
            false,
            T
        )),
        "DAILY_OWN_SHARE"
    );
}

#[test]
fn a_refusal_or_silence_gives_the_money_back() {
    let (c, offer) = market();
    let id = buy(&c, &buyer("ann"), &offer, 30, T).unwrap();
    client(&c, false, T + 1000);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    assert_eq!(status(&c, &id), "closing");
    // It had been sent, so it is also undone at the Client.
    assert_eq!(client(&c, true, T + 2000), ["revoke"]);
    assert_eq!(status(&c, &id), "ended");

    let silent = buy(&c, &buyer("bob"), &offer, 30, T).unwrap();
    pass(&c, T + 9 * MINUTE_MS);
    assert_eq!(status(&c, &silent), "pending");
    pass(&c, T + 10 * MINUTE_MS);
    assert_eq!(wallet_of(&c, "bob"), (1000 * USD, 0));
    // Never sent: there is nothing to undo.
    assert_eq!(status(&c, &silent), "ended");
    assert_eq!(sold(&c, SHARE).unwrap(), 0);
    sound(&c);
}

#[test]
fn crossing_midnight_moves_a_purchase_and_shortens_an_expansion() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let midnight = (day_of(T) + 1) * DAY_MS;
    let id = buy(&c, &ann, &offer, 30, midnight - 5000).unwrap();
    client(&c, true, midnight + 5000);
    let s = sub(&c, &id).unwrap();
    assert_eq!(s.first_day, Some(day_of(midnight)));
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH);

    // Ten days in, twenty left; one of them passes before the Client answers.
    let late = midnight + 11 * DAY_MS - 5000;
    pass(&c, late);
    let quote = orders::expansion_quote(&c, &ann, &id, 60, late).unwrap();
    assert_eq!((quote.days, quote.daily_usd), (20, 30));
    orders::expand(&c, &ann, &id, &quote.id, "key-grow-001", None, late).unwrap();
    assert_eq!(wallet_of(&c, "ann").1, MONTH / 30 * 20);
    assert_eq!(client(&c, true, late + 10_000), ["upsert 60000000"]);
    assert_eq!(
        wallet_of(&c, "ann"),
        (1000 * USD - MONTH - MONTH / 30 * 19, 0)
    );
    let s = sub(&c, &id).unwrap();
    assert_eq!(
        (s.current, settle::quota_on(&c, &id, day_of(late)).unwrap()),
        (60, 30)
    );
    assert_eq!(settle::quota_on(&c, &id, day_of(late) + 1).unwrap(), 60);
    sound(&c);

    // On the last day an expansion costs that one day.
    let last = midnight + 29 * DAY_MS + HOUR_MS;
    alive(&c, last);
    let quote = orders::expansion_quote(&c, &ann, &id, 90, last).unwrap();
    assert_eq!(quote.days, 1);
    assert_eq!(quote.amount_units, units(MONTH / 30));
}

#[test]
fn an_expansion_uses_the_lower_price_and_a_failed_one_restores_the_quota() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 30, T);
    let set = |rate: i64, revision: i64| {
        let terms = offers::Terms {
            rate_milli: rate,
            ..TERMS
        };
        offers::update(&c, "seller", &offer, &terms, revision, T).unwrap();
    };
    set(80, 1);
    let quote = orders::expansion_quote(&c, &ann, &id, 45, T).unwrap();
    assert_eq!((quote.rate_milli, quote.days), (50, 30));
    set(40, 2);
    assert_eq!(
        code(orders::expand(
            &c,
            &ann,
            &id,
            &quote.id,
            "key-grow-001",
            None,
            T
        )),
        "DAILY_QUOTE_STALE"
    );
    let quote = orders::expansion_quote(&c, &ann, &id, 45, T).unwrap();
    assert_eq!(quote.rate_milli, 40);
    orders::expand(&c, &ann, &id, &quote.id, "key-grow-002", None, T).unwrap();
    assert_eq!(
        code(orders::expansion_quote(&c, &ann, &id, 60, T)),
        "DAILY_CHANGE_PENDING"
    );
    client(&c, false, T + 1000);
    assert_eq!(client(&c, true, T + 2000), ["upsert 30000000"]);
    assert_eq!(sub(&c, &id).unwrap().current, 30);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
    sound(&c);
}

#[test]
fn a_bad_day_is_refunded_by_downtime_or_unused_quota_whichever_is_less() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, day_of(T) * DAY_MS);
    let fee = MONTH / 30;
    let (first, day) = (day_of(T), DAY_MS);
    // Down half the day with 60% used: 40% was left, so 40% comes back.
    down(
        &c,
        first * day + 6 * HOUR_MS,
        Some(first * day + 18 * HOUR_MS),
    );
    used(&c, &id, first, 18, true);
    // Down a quarter of the day with nothing used: a quarter.
    down(&c, (first + 1) * day, Some((first + 1) * day + 6 * HOUR_MS));
    used(&c, &id, first + 1, 0, true);
    // Down for hours after the whole quota was used: nothing.
    down(
        &c,
        (first + 2) * day + HOUR_MS,
        Some((first + 2) * day + 9 * HOUR_MS),
    );
    used(&c, &id, first + 2, 30, true);
    // Down all day: everything, whatever little was metered at first.
    down(&c, (first + 3) * day, Some((first + 4) * day));
    used(&c, &id, first + 3, 0, true);
    pass(&c, (first + 4) * day + HOUR_MS);
    let refunds: Vec<i64> = rows(
        &c,
        "SELECT refund_units FROM share_daily_settlements ORDER BY day",
        [],
        |r| r.get(0),
    )
    .unwrap();
    assert_eq!(refunds, [fee * 4 / 10, fee / 4, 0, fee]);
    assert_eq!(
        wallet_of(&c, "ann").0,
        1000 * USD - MONTH + refunds.iter().sum::<i64>()
    );
    // Commission is only taken from what the seller keeps.
    let cut = total(
        &c,
        "SELECT SUM(commission_units) FROM share_daily_settlements WHERE refund_units>0",
    );
    assert!(cut <= (fee * 6 / 10 + fee * 3 / 4) / 5);
    // The first two days have partial refunds. Compare the view to real credits.
    let lot = &lots(&c, &id)[0].id;
    for service_day in [first, first + 1] {
        atomic(&c, |c| {
            settle::pay(c, lot, service_day, (first + 11) * day + HOUR_MS)
        })
        .unwrap();
    }
    let credited = total(
        &c,
        "SELECT sum(net_amount_units-reversed_units) FROM market_provider_display_income
         WHERE provider_user_id='seller' AND income_kind='share_daily' AND converted_units>0",
    );
    assert_eq!(credited, fee * 6 / 10 + fee * 3 / 4 - cut);
    assert_eq!(credited, wallet_of(&c, "seller").0);
    sound(&c);
}

#[test]
fn a_missing_statement_is_waited_for_and_then_the_last_figure_counts() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, day_of(T) * DAY_MS);
    let first = day_of(T);
    down(&c, first * DAY_MS, Some(first * DAY_MS + 12 * HOUR_MS));
    used(&c, &id, first, 27, false);
    let end = (first + 1) * DAY_MS;
    let settled = || {
        rows(
            &c,
            "SELECT usage_source,refund_units FROM share_daily_settlements WHERE day=?1",
            params![first],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap()
    };
    pass(&c, end + 71 * HOUR_MS);
    assert_eq!(settled(), []);
    pass(&c, end + 72 * HOUR_MS);
    assert_eq!(settled(), [("snapshot".to_owned(), MONTH / 300)]);
    sound(&c);
}

#[test]
fn a_statement_is_accepted_once_and_only_for_a_known_finished_day() {
    let (c, offer) = market();
    // Real time: the statement check compares with the clock on the wall.
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let yesterday = day_of(now()) - 1;
    assert_eq!(statement(&c, &id, yesterday, 12)["ok"], true);
    assert_eq!(statement(&c, &id, yesterday, 12)["ok"], true);
    let other = statement(&c, &id, yesterday, 13);
    assert_eq!(
        (&other["ok"], &other["retry"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(
        usage::on(&c, &id, yesterday).unwrap(),
        Some((quota_picos(12), true))
    );
    let early = statement(&c, &id, yesterday + 1, 1);
    assert_eq!(
        (&early["ok"], &early["retry"]),
        (&json!(false), &json!(true))
    );
}

#[test]
fn renewal_takes_the_next_month_without_touching_the_access() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    pause_rentals(&c);
    c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
        .unwrap();
    pass(&c, T + 26 * DAY_MS);
    assert_eq!(sub(&c, &id).unwrap().renewal_rate, None);
    pass(&c, T + 27 * DAY_MS);
    assert_eq!(sub(&c, &id).unwrap().renewal_rate, Some(50));
    let midnight = (day_of(T) + 30) * DAY_MS;
    pass(&c, midnight + 20_000);
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.status.as_str(), s.seq), ("active", 2));
    assert_eq!(s.first_day, Some(day_of(midnight)));
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - 2 * MONTH);
    assert_eq!(client(&c, true, midnight), Vec::<String>::new());
    pass(&c, midnight + 40_000);
    assert_eq!(lots(&c, &id).len(), 2, "one renewal per period");
    sound(&c);
}

#[test]
fn a_planned_cut_applies_at_the_renewal_and_not_before() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = subscribed(&c, &ann, &offer, 60, T);
    let revision = sub(&c, &id).unwrap().revision;
    assert_eq!(
        code(orders::set_next(&c, &ann, &id, 65, None, revision, T)),
        "DAILY_QUOTA_INVALID"
    );
    assert_eq!(
        code(orders::set_next(&c, &ann, &id, 25, None, revision, T)),
        "DAILY_QUOTA_INVALID"
    );
    orders::set_next(&c, &ann, &id, 30, None, revision, T).unwrap();
    assert_eq!(sub(&c, &id).unwrap().current, 60);
    pass(&c, T + 29 * DAY_MS);
    pass(&c, (day_of(T) + 30) * DAY_MS + 1000);
    let s = sub(&c, &id).unwrap();
    assert_eq!((s.current, s.next), (30, None));
    assert_eq!(client(&c, true, T + 30 * DAY_MS), ["upsert 30000000"]);
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - 3 * MONTH);
    sound(&c);
}

#[test]
fn a_dearer_renewal_needs_the_buyers_word() {
    for confirmed in [false, true] {
        let (c, offer) = market();
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &offer, 30, T);
        let terms = offers::Terms {
            rate_milli: 60,
            ..TERMS
        };
        offers::update(&c, "seller", &offer, &terms, 1, T).unwrap();
        pass(&c, T + 28 * DAY_MS);
        // A change after the price was fixed belongs to the period after.
        let terms = offers::Terms {
            rate_milli: 90,
            ..TERMS
        };
        offers::update(&c, "seller", &offer, &terms, 2, T).unwrap();
        assert_eq!(
            code(orders::confirm_renewal(&c, &ann, &id, 90, &[], None, T)),
            "DAILY_REVISION_CHANGED"
        );
        if confirmed {
            orders::confirm_renewal(&c, &ann, &id, 60, &[], None, T + 28 * DAY_MS).unwrap();
        }
        pass(&c, T + 30 * DAY_MS);
        let s = sub(&c, &id).unwrap();
        if confirmed {
            assert_eq!((s.status.as_str(), s.locked_rate), ("active", Some(60)));
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH - MONTH * 6 / 5);
        } else {
            assert_eq!(s.end_reason.as_deref(), Some("price_not_confirmed"));
            assert_paid_end(&c, "ann", "price_not_confirmed", 0);
            assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH);
        }
        sound(&c);
    }
}

#[test]
fn a_short_balance_pauses_for_a_day_and_the_quota_stays_reserved() {
    for topped_up in [false, true] {
        let (c, offer) = market();
        let ann = buyer("ann");
        user(&c, "cat", T);
        fund(&c, "cat", 50);
        let cat = buyer("cat");
        let id = subscribed(&c, &cat, &offer, 30, T);
        let end = T + 30 * DAY_MS;
        pass(&c, T + 29 * DAY_MS);
        pass(&c, end);
        assert_eq!(status(&c, &id), "renewing");
        assert_eq!(client(&c, true, end), ["revoke"]);
        assert_eq!(
            code(orders::quote(
                &c,
                &ann,
                &offer,
                300,
                PERIOD_DAYS,
                false,
                end
            )),
            "DAILY_CAPACITY_CHANGED"
        );
        if topped_up {
            fund(&c, "cat", 100);
            pass(&c, end + 23 * HOUR_MS);
            assert_eq!(client(&c, true, end + 23 * HOUR_MS), ["upsert 30000000"]);
            let s = sub(&c, &id).unwrap();
            assert_eq!((s.status.as_str(), s.seq), ("active", 2));
            assert_eq!(
                total(
                    &c,
                    "SELECT count(*) FROM market_notification_outbox
                WHERE event_kind IN ('share_daily_started','share_daily_sold')
                AND payload_json->>'renewed'=1 AND payload_json NOT LIKE '%cat@example.org%'
                AND (audience='buyer' OR payload_json->>'shareId'='share-a')"
                ),
                2
            );
            // Paid from the day it runs again.
            assert_eq!(s.first_day, Some(day_of(end + 23 * HOUR_MS)));
            assert_eq!(wallet_of(&c, "cat"), (150 * USD - 2 * MONTH, 0));
        } else {
            pass(&c, end + 23 * HOUR_MS);
            assert_eq!(status(&c, &id), "renewing");
            pass(&c, end + 24 * HOUR_MS);
            assert_eq!(sub(&c, &id).unwrap().end_reason.as_deref(), Some("balance"));
            assert_paid_end(&c, "cat", "balance", 0);
            assert_eq!(wallet_of(&c, "cat"), (50 * USD - MONTH, 0));
        }
        sound(&c);
    }
}

#[test]
fn a_router_that_slept_for_days_does_not_charge_for_them() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, day_of(T) * DAY_MS);
    pass(&c, T + 28 * DAY_MS);
    // Silent from day 28 to day 33.
    let back = T + 33 * DAY_MS;
    alive(&c, back);
    worker::sweep_for_test(&c, back);
    let s = sub(&c, &id).unwrap();
    assert_eq!(
        (s.status.as_str(), s.first_day),
        ("active", Some(day_of(back)))
    );
    // The last day of the old period was not usable through this Router.
    pass(&c, back + 4 * DAY_MS);
    let gap: i64 = c
        .query_row(
            "SELECT refund_units FROM share_daily_settlements WHERE day=?1",
            params![day_of(T) + 29],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(gap, MONTH / 30);
    sound(&c);
}

#[test]
fn two_bad_days_let_the_buyer_go_with_the_rest_of_the_money() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let start = day_of(T) * DAY_MS;
    let id = subscribed(&c, &ann, &offer, 30, start);
    pass(&c, start + 5 * DAY_MS);
    let broken = start + 5 * DAY_MS;
    down(&c, broken, None);
    let early = broken + 47 * HOUR_MS;
    assert_eq!(
        code(settle::exit(&c, &ann, &id, early)),
        "DAILY_EXIT_NOT_ALLOWED"
    );
    let at = broken + 48 * HOUR_MS;
    let before = wallet_of(&c, "ann").0;
    atomic(&c, |c| settle::exit(c, &ann, &id, at)).unwrap();
    assert_eq!(status(&c, &id), "closing");
    let refund = wallet_of(&c, "ann").0 - before;
    assert_eq!(refund, MONTH / 30 * 23);
    // Five good days are owed. Days six and seven settle by statement.
    pass(&c, at + 80 * HOUR_MS);
    assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH / 30 * 5);
    // Pressing the button twice changes nothing.
    settle::exit(&c, &ann, &id, at + 1).unwrap();
    assert_paid_end(&c, "ann", "exit", refund);
    pass(&c, at + 20 * DAY_MS);
    assert_eq!(lots(&c, &id)[0].status, "closed");
    let cut = total(
        &c,
        "SELECT SUM(commission_units) FROM share_daily_settlements",
    );
    assert_eq!(wallet_of(&c, "seller").0, MONTH / 30 * 5 - cut);
    let record = records::history(&c, start + 31 * DAY_MS);
    assert_eq!(record["deliveredDays"], 5);
    assert_eq!(record["renewals"]["completed"], 0);
    sound(&c);
}

/// A second Share of the same seller, $30 a day for $36 a month.
fn another(c: &Connection, ts: i64) -> String {
    share(c, "share-b");
    alive(c, ts);
    let seller = offers::Seller {
        id: "seller".into(),
        email: "seller@example.org".into(),
    };
    let terms = offers::Terms {
        rate_milli: 40,
        ..TERMS
    };
    atomic(c, |c| offers::create(c, &seller, "share-b", &terms, ts)).unwrap()
}

#[test]
fn switching_pays_for_the_new_share_with_the_refund_of_the_broken_one() {
    let (c, offer) = market();
    user(&c, "cat", T);
    fund(&c, "cat", 50);
    let cat = buyer("cat");
    let start = day_of(T) * DAY_MS;
    let old = subscribed(&c, &cat, &offer, 30, start);
    pass(&c, start + 5 * DAY_MS);
    let broken = start + 5 * DAY_MS;
    down(&c, broken, None);
    let better = another(&c, broken);
    assert_eq!(
        code(switch::quote(
            &c,
            &cat,
            &old,
            &better,
            30,
            None,
            broken + 47 * HOUR_MS
        )),
        "DAILY_EXIT_NOT_ALLOWED"
    );
    let at = broken + 48 * HOUR_MS;
    alive(&c, at);
    // 23 days at $1.50 come back; with the $5 left that covers $36.
    let asked = switch::quote(&c, &cat, &old, &better, 30, None, at).unwrap();
    let back = MONTH / 30 * 23;
    assert_eq!(asked.refund_units, units(back));
    assert_eq!(asked.quote.amount_units, units(36 * USD));
    assert_eq!(asked.quote.funding["shortfallUnits"], "0");
    assert_eq!(asked.quote.funding["availableUnits"], units(5 * USD + back));
    // Asking changed nothing.
    assert_eq!(status(&c, &old), "active");
    assert_eq!(wallet_of(&c, "cat"), (5 * USD, 0));
    let key = "key-switch-1";
    let order = |ts| {
        atomic(&c, |c| {
            switch::order(c, &cat, &old, &asked.quote.id, key, ts)
        })
    };
    let new = order(at).unwrap();
    assert_eq!(status(&c, &old), "closing");
    assert_eq!(status(&c, &new), "pending");
    assert_eq!(wallet_of(&c, "cat"), (5 * USD + back - 36 * USD, 36 * USD));
    assert_eq!(order(at + 1).unwrap(), new);
    // Two Shares, two queues: either may answer first.
    let mut done = client(&c, true, at + 1000);
    done.sort();
    assert_eq!(done, ["revoke", "upsert 30000000"]);
    assert_eq!(status(&c, &old), "ended");
    assert_eq!(status(&c, &new), "active");
    assert_eq!(wallet_of(&c, "cat"), (5 * USD + back - 36 * USD, 0));
    assert_eq!(
        records::history(&c, start + 30 * DAY_MS)["renewals"]["completed"],
        0
    );
    sound(&c);
}

#[test]
fn a_switch_that_cannot_be_ordered_leaves_the_old_subscription_alone() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let start = day_of(T) * DAY_MS;
    let old = subscribed(&c, &ann, &offer, 30, start);
    let broken = start + 5 * DAY_MS;
    pass(&c, broken);
    down(&c, broken, None);
    let better = another(&c, broken);
    let at = broken + 48 * HOUR_MS;
    alive(&c, at);
    let before = wallet_of(&c, "ann");
    assert_eq!(
        code(switch::quote(&c, &ann, &old, &offer, 30, None, at)),
        "DAILY_SHARE_UNAVAILABLE"
    );
    let asked = switch::quote(&c, &ann, &old, &better, 30, None, at).unwrap();
    c.execute(
        "UPDATE share_daily_offers SET revision=revision+1 WHERE id=?1",
        params![better],
    )
    .unwrap();
    assert_eq!(
        code(atomic(&c, |c| switch::order(
            c,
            &ann,
            &old,
            &asked.quote.id,
            "key-switch-2",
            at
        ))),
        "DAILY_QUOTE_STALE"
    );
    assert_eq!(status(&c, &old), "active");
    assert_eq!(wallet_of(&c, "ann"), before);
    // A Client that never answers costs nothing either: all of it is back.
    let asked = switch::quote(&c, &ann, &old, &better, 30, None, at).unwrap();
    let new = atomic(&c, |c| {
        switch::order(c, &ann, &old, &asked.quote.id, "key-switch-3", at)
    })
    .unwrap();
    client(&c, false, at + 1000);
    assert!(matches!(status(&c, &new).as_str(), "closing" | "ended"));
    assert_eq!(wallet_of(&c, "ann"), (before.0 + MONTH / 30 * 23, 0));
    sound(&c);
}

#[test]
fn a_deleted_share_returns_every_day_that_was_not_delivered() {
    let (c, offer) = market();
    let (ann, bob) = (buyer("ann"), buyer("bob"));
    let start = day_of(T) * DAY_MS;
    let id = subscribed(&c, &ann, &offer, 30, start);
    let waiting = buy(&c, &bob, &offer, 30, start + 10 * DAY_MS).unwrap();
    pass(&c, start + 10 * DAY_MS);
    let before = wallet_of(&c, "ann").0;
    atomic(&c, |c| {
        c.execute("DELETE FROM shares WHERE share_id=?1", params![SHARE])?;
        retire_share_tx(
            c,
            SHARE,
            "share_deleted",
            start + 10 * DAY_MS + 12 * HOUR_MS,
        )
    })
    .unwrap();
    assert_eq!(status(&c, &id), "ended");
    assert_eq!(status(&c, &waiting), "ended");
    assert_eq!(note_count(&c, "ann", "share_daily_ended"), 1);
    assert_eq!(note_count(&c, "seller", "share_daily_ended"), 1);
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM market_notification_outbox
        WHERE event_kind='share_daily_ended' AND audience='provider'
        AND payload_json->>'shareId'='share-a' AND payload_json NOT LIKE '%ann@example.org%'"
        ),
        1
    );
    assert_eq!(note_count(&c, "bob", "share_daily_ended"), 0);
    // Half of today was served and is paid for like any other half day.
    let kept = 1000 * USD - wallet_of(&c, "ann").0;
    assert_eq!(kept, MONTH / 30 * 11);
    assert_paid_end(&c, "ann", "share_deleted", wallet_of(&c, "ann").0 - before);
    assert_eq!(wallet_of(&c, "bob"), (1000 * USD, 0));
    assert!(!occupies_share_tx(&c, SHARE).unwrap());
    sound(&c);
}

#[test]
fn a_failed_increase_says_whether_the_subscription_goes_on() {
    for deleted in [false, true] {
        let (c, offer) = market();
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &offer, 30, T);
        let before = wallet_of(&c, "ann").0;
        let quote = orders::expansion_quote(&c, &ann, &id, 45, T).unwrap();
        orders::expand(&c, &ann, &id, &quote.id, "key-grow-kept", None, T).unwrap();
        if deleted {
            atomic(&c, |c| retire_share_tx(c, SHARE, "share_deleted", T + 1000)).unwrap();
            // Measure from before the hold so its release is not a refund.
            assert_paid_end(&c, "ann", "share_deleted", wallet_of(&c, "ann").0 - before);
        } else {
            client(&c, false, T + 1000);
        }
        let failed: (bool, bool) = c
            .query_row(
                "SELECT payload_json->>'expanded',payload_json->>'kept' FROM market_notification_outbox
                 WHERE recipient_user_id='ann' AND event_kind='share_daily_failed'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(failed, (true, !deleted));
    }
}

fn trial_notice(c: &Connection, id: &str, reason: &str) -> Value {
    assert_eq!(note_count(c, "ann", "share_daily_ended"), 1);
    assert_eq!(note_count(c, "seller", "share_daily_ended"), 0);
    let raw: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE audience='buyer'
         AND object_id=?1 AND dedupe_key=?2",
            params![id, format!("share_daily:{id}:share_daily_ended:end")],
            |r| r.get(0),
        )
        .unwrap();
    let p: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(p["trial"], true);
    assert_eq!(p["reason"], reason);
    assert_eq!(p["shareId"], SHARE);
    for key in ["amountMinor", "amountUnits", "payMinor"] {
        assert!(p.get(key).is_none());
    }
    p
}

#[test]
fn a_trial_costs_nothing_ends_by_itself_and_makes_way_for_a_purchase() {
    let (c, offer) = market();
    let (ann, bob) = (buyer("ann"), buyer("bob"));
    let id = orders::trial(&c, &ann, &offer, T).unwrap();
    assert_eq!(orders::trial(&c, &ann, &offer, T).unwrap(), id);
    assert_eq!(client(&c, true, T), ["upsert 1000000"]);
    pass(&c, T + 23 * HOUR_MS);
    assert_eq!(status(&c, &id), "active");
    pass(&c, T + 24 * HOUR_MS);
    assert_eq!(client(&c, true, T + 24 * HOUR_MS), ["revoke"]);
    assert_eq!(status(&c, &id), "ended");
    atomic(&c, |c| renewal::trial(c, &id, T + 24 * HOUR_MS)).unwrap();
    let p = trial_notice(&c, &id, "trial_over");
    // Policy length may differ from this trial's; the notice never states it.
    assert!(p.get("trialHours").is_none());
    assert_eq!(p["offerId"], offer);
    assert_eq!(p["minDailyUsd"], 30);
    assert_eq!(p["startingPriceCents"], 4500);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    alive(&c, T + 25 * HOUR_MS);
    assert_eq!(
        code(orders::trial(&c, &ann, &offer, T + 25 * HOUR_MS)),
        "DAILY_TRIAL_USED"
    );

    let at = T + 26 * HOUR_MS;
    alive(&c, at);
    let trial = orders::trial(&c, &bob, &offer, at).unwrap();
    client(&c, true, at);
    let paid = buy(&c, &bob, &offer, 30, at).unwrap();
    // The trial leaves the Client before the paid access arrives.
    assert_eq!(client(&c, true, at), ["revoke", "upsert 30000000"]);
    assert_eq!(
        (status(&c, &trial), status(&c, &paid)),
        ("ended".into(), "active".into())
    );
    assert_eq!(note_count(&c, "bob", "share_daily_ended"), 0);
    assert_eq!(note_count(&c, "seller", "share_daily_ended"), 0);
    sound(&c);
}

#[test]
fn spent_trial_uses_the_policy_and_offer_at_close_once() {
    let (c, offer) = market();
    let id = orders::trial(&c, &buyer("ann"), &offer, T).unwrap();
    client(&c, true, T);
    let s = sub(&c, &id).unwrap();
    let at = T + 75_000;
    c.execute_batch(
        "UPDATE share_daily_policy SET trial_usd_micros=1250000;
        UPDATE share_daily_offers SET min_daily_usd=15,rate_milli=40;",
    )
    .unwrap();
    let mut usage = projection(&s, 1_250_000_000_000, at, 1);
    usage.window_id = "Trial".into();
    usage.limit_usd_micros = Some("1250000".into());
    c.execute(
        "INSERT INTO share_value_quota_projections(installation_id,share_id,email,policy_epoch,window_id,usage_watermark,payload_json,synced_at_ms)
         VALUES('client-a',?1,?2,'test','Trial',1,?3,?4)",
        params![SHARE, s.email, json!(usage).to_string(), at],
    ).unwrap();
    for _ in 0..2 {
        atomic(&c, |c| renewal::trial(c, &id, at)).unwrap();
    }
    let p = trial_notice(&c, &id, "trial_spent");
    assert_eq!(p["trialUsdMicros"], 1_250_000);
    assert_eq!(p["minDailyUsd"], 15);
    assert_eq!(p["startingPriceCents"], 1800);
    let copy = crate::market_notifications::localized_copy("share_daily_ended", &p).unwrap();
    assert!(copy.zh.contains("$1.25") && copy.en.contains("$1.25"));
    assert!(copy.zh.contains("每天 $15 额度，30 天 $18.00") && copy.en.contains("$18.00"));
}

#[test]
fn paused_closed_and_disabled_sales_do_not_quote_a_trial_price() {
    for state in ["paused", "closed", "disabled"] {
        let (c, offer) = market();
        let id = orders::trial(&c, &buyer("ann"), &offer, T).unwrap();
        client(&c, true, T);
        match state {
            "closed" => atomic(&c, |c| retire_share_tx(c, SHARE, "share_deleted", T + 1)).unwrap(),
            "paused" => c
                .execute_batch("UPDATE share_daily_offers SET status='paused'")
                .unwrap(),
            _ => c
                .execute_batch("UPDATE share_daily_policy SET sales_enabled=0")
                .unwrap(),
        }
        atomic(&c, |c| renewal::trial(c, &id, T + DAY_MS)).unwrap();
        let p = trial_notice(
            &c,
            &id,
            if state == "closed" {
                "share_deleted"
            } else {
                "trial_over"
            },
        );
        for key in ["offerId", "minDailyUsd", "startingPriceCents"] {
            assert!(p.get(key).is_none(), "{state}: {key}");
        }
        let copy = crate::market_notifications::localized_copy("share_daily_ended", &p).unwrap();
        assert!(!copy.zh.contains('$') && !copy.en.contains('$'));
    }
}

#[test]
fn a_trial_that_never_ran_can_be_tried_again_and_slots_are_limited() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = orders::trial(&c, &ann, &offer, T).unwrap();
    client(&c, false, T);
    client(&c, true, T);
    assert_eq!(trial_notice(&c, &id, "trial_failed")["canRetry"], true);
    orders::trial(&c, &ann, &offer, T + 1).unwrap();
    orders::trial(&c, &buyer("bob"), &offer, T + 1).unwrap();
    user(&c, "cat", T);
    assert_eq!(
        code(orders::trial(&c, &buyer("cat"), &offer, T + 1)),
        "DAILY_TRIAL_BUSY"
    );
}

#[test]
fn owner_claim_signal_names_the_day_and_keeps_the_conversation_private() {
    for manual in [false, true] {
        let (c, offer) = market();
        let day = day_of(T);
        let ts = (day + 2) * DAY_MS;
        let ann = buyer("ann");
        let sub = subscribed(&c, &ann, &offer, 30, day * DAY_MS);
        pass(&c, (day + 1) * DAY_MS + HOUR_MS);
        if manual {
            c.execute("UPDATE users SET status='disabled' WHERE id='seller'", [])
                .unwrap();
        }
        let id = claims::open(
            &c,
            &ann,
            &sub,
            day,
            "slow",
            "private-claim ann@example.org",
            ts,
        )
        .unwrap();
        if !manual {
            Share
                .respond(
                    &c,
                    &id,
                    "seller",
                    market_claims::Action::Decline,
                    "private-reply seller@example.org",
                    ts + 1,
                )
                .unwrap();
        }
        let copy = crate::notification_compose::check_owner_signal(
            &c,
            "market_share_daily_claim",
            &id,
            "$1.50",
            "share-a 1 月 15 日（UTC）「太慢」",
            "share-a on Jan 15 (UTC), citing “Too slow”",
        );
        assert!(copy.summary_zh.contains(if manual {
            "等你裁决。"
        } else {
            "卖家不同意退款。"
        }));
        assert!(copy.summary_en.contains(if manual {
            "Your decision is needed."
        } else {
            "The seller declined the refund."
        }));
    }
}

#[test]
fn missing_share_keeps_the_claim_and_owner_signal_but_a_failed_query_is_an_error() {
    let (c, offer) = market();
    let day = day_of(T);
    let ts = (day + 2) * DAY_MS;
    let ann = buyer("ann");
    let sub = subscribed(&c, &ann, &offer, 30, day * DAY_MS);
    pass(&c, (day + 1) * DAY_MS + HOUR_MS);
    let id = claims::open(&c, &ann, &sub, day, "slow", "private-claim", ts).unwrap();
    // Hide only the optional Share lookup without touching the actual listing.
    c.execute_batch("CREATE TEMP VIEW shares AS SELECT * FROM main.shares WHERE 0")
        .unwrap();
    atomic(&c, |c| {
        Share.respond(
            c,
            &id,
            "seller",
            market_claims::Action::Decline,
            "private-reply",
            ts + 1,
        )
    })
    .unwrap();
    let raw: String = c.query_row(
        "SELECT details_json FROM operator_alert_signal_outbox WHERE kind='market_share_daily_claim' AND entity_id=?1",
        params![id],|r| r.get(0)).unwrap();
    let facts: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(facts["shareId"], SHARE);
    assert_eq!(facts["subscriptionId"], sub);
    let copy =
        crate::notification_compose::alert_copy("market_share_daily_claim", "", "firing", &facts);
    assert_eq!(
        copy.summary_zh,
        format!("有一笔每日额度申诉等你裁决。编号 {id}。")
    );
    assert_eq!(
        copy.summary_en,
        format!("A daily quota claim needs your decision. ID {id}.")
    );
    c.execute_batch(
        "DROP VIEW temp.shares; CREATE TEMP VIEW shares AS SELECT * FROM missing_table",
    )
    .unwrap();
    assert!(claims::escalate(&c, &id, ts + 2).is_err());
}

#[test]
fn a_disputed_day_is_not_paid_out_until_someone_decides() {
    for refund in [true, false] {
        let (c, offer) = market();
        let ann = buyer("ann");
        let start = day_of(T) * DAY_MS;
        let id = subscribed(&c, &ann, &offer, 30, start);
        pass(&c, start + DAY_MS + HOUR_MS);
        let day = day_of(T);
        let claim = claims::open(
            &c,
            &ann,
            &id,
            day,
            "unavailable",
            "it never answered",
            start + 2 * DAY_MS,
        )
        .unwrap();
        assert_eq!(
            code(claims::open(
                &c,
                &ann,
                &id,
                day,
                "unavailable",
                "it never answered",
                start + 2 * DAY_MS
            )),
            "DAILY_CLAIM_EXISTS"
        );
        atomic(&c, |c| {
            Share.respond(
                c,
                &claim,
                "seller",
                market_claims::Action::Decline,
                "service worked",
                start + 2 * DAY_MS + 1,
            )
        })
        .unwrap();
        pass(&c, start + 9 * DAY_MS + 2 * HOUR_MS);
        let state: String = c
            .query_row(
                "SELECT payout FROM share_daily_settlements WHERE day=?1",
                params![day],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "disputed");
        let at = start + 9 * DAY_MS + 3 * HOUR_MS;
        atomic(&c, |c| {
            claims::resolve(c, "admin", &claim, refund, "checked", "declined", at)
        })
        .unwrap();
        let back = if refund { MONTH / 30 } else { 0 };
        assert_eq!(wallet_of(&c, "ann").0, 1000 * USD - MONTH + back);
        pass(&c, at + 1000);
        assert_eq!(
            code(claims::open(
                &c,
                &ann,
                &id,
                day + 1,
                "unavailable",
                "too late for this",
                start + 20 * DAY_MS
            )),
            "DAILY_CLAIM_CLOSED"
        );
        sound(&c);
    }
}

#[test]
fn daily_quota_sells_next_to_the_token_market_but_a_whole_share_does_not() {
    let (c, offer) = market();
    c.execute(
        "UPDATE shares SET user_grants_json=json_object('market@example.org',
            json_object('email','market@example.org','role','token_market','active',json('true'))) WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    let obstacle = |offer: Option<&str>, whole: bool| {
        offers::obstacle(&c, SHARE, "client-a", offer, whole).unwrap()
    };
    assert_eq!(obstacle(Some(&offer), false), None);
    subscribed(&c, &buyer("ann"), &offer, 30, T);
    assert!(!whole::occupies(&c, SHARE).unwrap(), "both keep selling");
    assert_eq!(obstacle(None, true), Some("account_in_use"));
    sound(&c);
}

#[test]
fn seats_and_daily_quota_exclude_each_other() {
    let (c, offer) = market();
    assert!(occupies_share_tx(&c, SHARE).unwrap());
    share(&c, "share-b");
    alive(&c, T);
    let at = time(T).unwrap();
    c.execute(
        "INSERT INTO share_market_listings(id,share_id,installation_id,owner_user_id,owner_email,status,created_at,updated_at)
         VALUES('seats','share-b','client-a','seller','seller@example.org','active',?1,?1)",
        params![at],
    )
    .unwrap();
    assert_eq!(
        offers::obstacle(&c, "share-b", "client-a", None, false).unwrap(),
        Some("seat_listing")
    );
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    offers::set_status(&c, "seller", &offer, "closed", T).unwrap();
    assert!(occupies_share_tx(&c, SHARE).unwrap(), "a buyer is left");
    pass(&c, T + 30 * DAY_MS);
    assert_eq!(
        sub(&c, &id).unwrap().end_reason.as_deref(),
        Some("offer_closed")
    );
    client(&c, true, T + 30 * DAY_MS);
    assert!(!occupies_share_tx(&c, SHARE).unwrap());
}

#[test]
fn nothing_can_be_sold_until_sales_are_switched_on() {
    let (c, offer) = market();
    c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
        .unwrap();
    let ann = buyer("ann");
    assert_eq!(
        code(orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T)),
        "DAILY_SALES_DISABLED"
    );
    assert_eq!(
        code(orders::trial(&c, &ann, &offer, T)),
        "DAILY_SALES_DISABLED"
    );
}

#[test]
fn a_refused_revocation_is_repeated_and_does_not_block_other_buyers() {
    let (c, offer) = market();
    let (ann, bob) = (buyer("ann"), buyer("bob"));
    let id = subscribed(&c, &ann, &offer, 30, T);
    orders::set_next(&c, &ann, &id, 0, None, sub(&c, &id).unwrap().revision, T).unwrap();
    let end = T + 30 * DAY_MS;
    pass(&c, T + 29 * DAY_MS);
    pass(&c, end);
    client(&c, false, end);
    assert_eq!(status(&c, &id), "closing");
    subscribed(&c, &bob, &offer, 30, end + MINUTE_MS);
    pass(&c, end + 11 * MINUTE_MS);
    assert_eq!(client(&c, true, end + 11 * MINUTE_MS), ["revoke"]);
    assert_eq!(status(&c, &id), "ended");
}

#[test]
fn failed_model_probes_keep_one_outage_open_until_a_success() {
    let (c, offer) = market();
    let slot = 30 * MINUTE_MS;
    for step in 0..3 {
        model_probe(&c, "gpt-5", "failed", T + step * slot);
    }
    pass(&c, T + 2 * slot);
    let current = || outage::current(&c, SHARE).unwrap();
    assert_eq!(current(), Some((T, "model_unavailable".to_owned())));
    for minutes in [21, 25, 29] {
        let at = T + 2 * slot + minutes * MINUTE_MS;
        pass(&c, at);
        assert_eq!(current(), Some((T, "model_unavailable".to_owned())));
        assert_eq!(
            code(orders::trial(&c, &buyer("ann"), &offer, at)),
            "DAILY_SHARE_UNAVAILABLE"
        );
    }
    model_probe(&c, "gpt-5", "failed", T + 3 * slot);
    pass(&c, T + 3 * slot);
    assert_eq!(
        outage::spans(&c, SHARE, 0).unwrap(),
        [Span { from: T, to: None }]
    );

    let fixed = T + 3 * slot + MINUTE_MS;
    model_probe(&c, "gpt-5", "success", fixed);
    pass(&c, fixed);
    assert_eq!(
        outage::spans(&c, SHARE, 0).unwrap(),
        [Span {
            from: T,
            to: Some(fixed)
        }]
    );
    assert!(buy(&c, &buyer("ann"), &offer, 30, fixed).is_ok());
}

#[test]
fn model_unavailable_starts_at_the_later_first_failure_after_a_usable_answer() {
    let (c, _) = market();
    let slot = 30 * MINUTE_MS;
    for (model, status, at) in [
        ("alpha", "failed", T - 4 * slot),
        ("beta", "success", T - 5 * slot),
        ("alpha", "degraded", T - 3 * slot),
        ("beta", "failed", T - 3 * slot),
        ("alpha", "failed", T - 2 * slot),
        ("beta", "failed", T - 2 * slot),
        ("alpha", "failed", T - slot),
        ("beta", "failed", T - slot),
        ("alpha", "failed", T),
    ] {
        model_probe(&c, model, status, at);
    }
    let first = T - 2 * slot;
    assert_eq!(model_unavailable_since(&c, T), Some(first));

    let worked = T - slot;
    outage::judge_with_probe_for_test(&c, SHARE, Some(first), worked, T);
    assert_eq!(
        outage::current(&c, SHARE).unwrap(),
        Some((worked, "model_unavailable".into()))
    );
    outage::judge_for_test(&c, SHARE, None, None, worked, T + 1);
    assert!(!outage::open(&c, SHARE).unwrap());
    outage::judge_with_probe_for_test(&c, SHARE, Some(first), 0, T + 2);
    assert_eq!(
        outage::current(&c, SHARE).unwrap(),
        Some((T + 1, "model_unavailable".into()))
    );
}

#[test]
fn a_served_request_counts_against_failed_model_probes() {
    let (c, _) = market();
    let slot = 30 * MINUTE_MS;
    let down = |ts: i64| {
        pass(&c, ts);
        outage::current(&c, SHARE).unwrap()
    };
    for step in 0..3 {
        model_probe(&c, "gpt-5", "failed", T + step * slot);
    }
    // The model's own results know nothing about this request.
    c.execute(
        "INSERT INTO share_request_health_evidence(
            share_id,scope_key,last_success_at,last_request_id,last_app_type,last_source,updated_at)
         VALUES(?1,'scope',?2,'r','codex','router_proxy',?2)",
        params![SHARE, (T + 2 * slot + MINUTE_MS) / 1000],
    )
    .unwrap();
    assert_eq!(down(T + 2 * slot + MINUTE_MS), None);
    for step in 3..5 {
        model_probe(&c, "gpt-5", "failed", T + step * slot);
        assert_eq!(down(T + step * slot), None);
    }
    model_probe(&c, "gpt-5", "failed", T + 5 * slot);
    assert_eq!(
        down(T + 5 * slot),
        Some((T + 3 * slot, "model_unavailable".to_owned()))
    );
}

#[test]
fn model_probe_evidence_expires_after_two_missed_slots() {
    let (c, _) = market();
    let slot = 30 * MINUTE_MS;
    for step in 0..3 {
        model_probe(&c, "gpt-5", "failed", T + step * slot);
    }
    let last = T + 2 * slot;
    for (minutes, wanted) in [(64, Some("model_unavailable")), (66, None)] {
        let at = last + minutes * MINUTE_MS;
        alive(&c, at);
        assert_eq!(
            crate::share_market::daily::blocking_reason_tx(
                &c,
                SHARE,
                "codex",
                chrono::DateTime::from_timestamp_millis(at).unwrap(),
            )
            .unwrap()
            .as_deref(),
            wanted
        );
    }
}

#[test]
fn probes_every_slot_keep_the_exit_clock_running() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let slot = 30 * MINUTE_MS;
    for step in 0..=96 {
        let at = T + step * slot;
        model_probe(&c, "gpt-5", "failed", at);
        pass(&c, at);
    }
    assert_eq!(
        outage::spans(&c, SHARE, 0).unwrap(),
        [Span { from: T, to: None }]
    );
    let end = T + 96 * slot;
    let clock = settle::exit_view(&c, &sub(&c, &id).unwrap(), end)
        .unwrap()
        .unwrap();
    assert_eq!(clock.continuous_ms, 48 * HOUR_MS);
    assert!(clock.allowed());
}

#[test]
fn outages_follow_reports_failed_requests_and_the_routers_own_silence() {
    let (c, _) = market();
    let m = MINUTE_MS;
    let judge = |reported, failing, worked, ts| {
        outage::judge_for_test(&c, SHARE, reported, failing, worked, ts)
    };
    let spans = || outage::spans(&c, SHARE, 0).unwrap();
    judge(None, None, 0, T);
    // A failing streak counts from its first failure.
    judge(None, Some(T + m), 0, T + 2 * m);
    assert_eq!(
        spans(),
        [Span {
            from: T + m,
            to: None
        }]
    );
    // A restart forgets the streak, not the outage.
    judge(None, None, 0, T + 3 * m);
    assert!(outage::open(&c, SHARE).unwrap());
    judge(None, None, T + 3 * m + 1, T + 4 * m);
    assert_eq!(
        spans(),
        [Span {
            from: T + m,
            to: Some(T + 4 * m)
        }]
    );
    judge(Some("quota_blocked"), None, 0, T + 5 * m);
    judge(None, None, 0, T + 6 * m);
    assert_eq!(
        spans()[1],
        Span {
            from: T + 5 * m,
            to: Some(T + 6 * m)
        }
    );
    // Nobody was watching for ten minutes.
    judge(None, None, 0, T + 16 * m);
    assert_eq!(
        spans()[2],
        Span {
            from: T + 6 * m,
            to: Some(T + 16 * m)
        }
    );
    // The cause may only be known later. It does not move the start.
    judge(None, Some(T + 17 * m), 0, T + 18 * m);
    judge(Some("share_offline"), Some(T + 17 * m), 0, T + 19 * m);
    judge(Some("quota_blocked"), Some(T + 17 * m), 0, T + 20 * m);
    assert_eq!(
        outage::current(&c, SHARE).unwrap(),
        Some((T + 17 * m, "share_offline".into()))
    );
}

#[test]
fn an_offer_is_open_to_everybody_the_seller_has_not_turned_away() {
    let (c, offer) = market();
    let (ann, bob) = (buyer("ann"), buyer("bob"));
    let blocked = |who: &Buyer| {
        let list = views::catalog(&c, Some(who), 30, None, T).unwrap();
        list["items"][0]["blockedReason"].clone()
    };
    assert!(blocked(&ann).is_null());

    let now = time(T).unwrap();
    c.execute(
        "INSERT INTO market_counterparties(id,supplier_user_id,supplier_email,buyer_user_id,buyer_email,status,created_at,updated_at)
         VALUES('ann','seller','seller@example.org','ann','ann@example.org','active',?1,?1)",
        params![now],
    )
    .unwrap();
    c.execute(
        "INSERT INTO market_counterparty_access_rules VALUES('ann','share','paid','deny',?1,?1)",
        params![now],
    )
    .unwrap();
    assert_eq!(blocked(&ann), "not_for_you");
    assert_eq!(
        code(orders::quote(&c, &ann, &offer, 30, PERIOD_DAYS, false, T)),
        "DAILY_NOT_FOR_THIS_BUYER"
    );
    assert!(blocked(&bob).is_null());

    // A seller who approves buyers first keeps that right.
    c.execute(
        "INSERT INTO market_supplier_access_policies(supplier_user_id,supplier_email,product_kind,pricing_kind,mode,
         revision,created_at,updated_at) VALUES('seller','seller@example.org','share','paid','whitelist',1,?1,?1)",
        params![now],
    )
    .unwrap();
    assert_eq!(blocked(&bob), "not_for_you");
}

#[test]
fn the_shop_shows_the_sold_parts_and_seven_days_of_uptime() {
    let (c, offer) = market();
    let bought = |who: &str, daily: i64, ts: i64| {
        let who = buyer(who);
        let quote = atomic(&c, |c| {
            orders::quote(c, &who, &offer, daily, PERIOD_DAYS, false, ts)
        })
        .unwrap();
        atomic(&c, |c| orders::purchase(c, &who, &quote.id, &quote.id, ts)).unwrap()
    };
    bought("ann", 60, T);
    bought("bob", 30, T + 1);
    let later = T + 3 * DAY_MS;
    alive(&c, later);
    down(&c, later - 12 * HOUR_MS, Some(later - 6 * HOUR_MS));
    let item = views::catalog(&c, None, 30, None, later).unwrap()["items"][0].clone();
    assert_eq!(item["soldParts"], json!([60, 30]));
    assert_eq!(item["availableDailyUsd"], 210);
    assert_eq!(
        item["uptimeDays"],
        json!([null, null, null, null, 1000, 1000, 750])
    );
    assert_eq!(item["providerIdentity"]["category"], "unknown");
}

#[test]
fn new_seats_stop_while_daily_quota_is_on_sale() {
    let (c, _) = market();
    assert_eq!(code(ensure_seats_open_tx(&c)), "SHARE_SEATS_RETIRED");
    c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
        .unwrap();
    ensure_seats_open_tx(&c).unwrap();
}

#[test]
fn a_reported_capacity_becomes_dollars_a_day_for_its_own_share() {
    let (c, _) = market();
    let report = |installation: &str, used_milli, observed_ms, meter| {
        let item = usage::Capacity {
            share_id: SHARE.into(),
            window_days: 7,
            used_milli,
            // $840 for 40 % of a week: $300 a day.
            metered_picos: quota_picos(840).to_string(),
            observed_ms,
            meter,
        };
        usage::capacity_tx(&c, installation, &item).unwrap()
    };
    let at = now();
    // An older Client may have counted each request several times.
    for meter in [None, Some(1)] {
        assert!(!report("client-a", 400, at, meter));
    }
    assert_eq!(usage::capacity(&c, SHARE, at).unwrap(), Value::Null);
    assert_eq!(total(&c, "SELECT COUNT(*) FROM share_daily_readings"), 0);
    assert!(!report("someone-else", 400, at, Some(2)));
    assert!(!report("client-a", 0, at, Some(2)));
    assert!(!report("client-a", 400, at + 2 * HOUR_MS, Some(2)));
    assert_eq!(usage::capacity(&c, SHARE, at).unwrap(), Value::Null);
    assert!(report("client-a", 400, at, Some(2)));
    assert_eq!(usage::capacity(&c, SHARE, at).unwrap()["dailyUsd"], 300);
    // An old figure says nothing about the account today.
    assert_eq!(
        usage::capacity(&c, SHARE, at + 4 * DAY_MS).unwrap(),
        Value::Null
    );
}

#[test]
fn a_tenants_bound_share_cannot_sell_prepaid_daily_or_whole_quota() {
    let (c, _) = market();
    client_lease(&c, "active");
    c.execute(
        "UPDATE online_client_leases SET grant_until=unixepoch()+3600",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO online_client_share_bindings VALUES(?1,'client-lease')",
        params![SHARE],
    )
    .unwrap();
    c.execute(
        "UPDATE shares SET owner_email='renter@example.test' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    assert!(crate::online_client_market::allow_traffic(&c, "client-a", SHARE).unwrap());
    for whole in [false, true] {
        assert_eq!(
            offers::obstacle(&c, SHARE, "client-a", None, whole).unwrap(),
            Some("client_lease")
        );
    }
}

#[test]
fn a_starting_client_lease_refuses_daily_purchase_trial_and_group_binding() {
    let (c, offer) = market();
    user(&c, "renter", T);
    let ann = buyer("ann");
    let quote = atomic(&c, |c| {
        orders::quote(c, &ann, &offer, 30, PERIOD_DAYS, false, T)
    })
    .unwrap();
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &pool, 30, T).unwrap();
    join(&c, "bob", &pool, 60, T).unwrap();
    assert_eq!(pool_state(&c, &pool).0, "reached");
    delivered(&c, "share-b", "ChatGPT Pro 20x", T);

    client_lease(&c, "starting");
    let purchase = atomic(&c, |c| {
        orders::purchase(c, &ann, &quote.id, "purchase-during-client-lease", T)
    })
    .unwrap_err();
    assert_eq!(purchase.code(), Some("DAILY_SHARE_UNAVAILABLE"));
    assert_eq!(client_lease_reason(&purchase), "client_lease");
    let trial = atomic(&c, |c| orders::trial(c, &buyer("bob"), &offer, T)).unwrap_err();
    assert_eq!(trial.code(), Some("DAILY_SHARE_UNAVAILABLE"));
    assert_eq!(client_lease_reason(&trial), "client_lease");
    let bound = atomic(&c, |c| pools::bind(c, &seller(), &pool, "share-b", None, T)).unwrap_err();
    assert_eq!(bound.code(), Some("DAILY_SHARE_NOT_SELLABLE"));
    assert_eq!(client_lease_reason(&bound), "client_lease");

    c.execute(
        "UPDATE online_client_leases SET state='released',released_at=unixepoch() WHERE id='client-lease'",
        [],
    )
    .unwrap();
    atomic(&c, |c| {
        orders::purchase(c, &ann, &quote.id, "purchase-after-client-lease", T)
    })
    .unwrap();
}

fn seller() -> offers::Seller {
    offers::Seller {
        id: "seller".into(),
        email: "seller@example.org".into(),
    }
}

fn group() -> pools::Input {
    pools::Input {
        plan: "chatgpt_pro_20x".into(),
        terms: TERMS,
        target_daily_usd: 90,
        close_in_days: 3,
    }
}

fn join(c: &Connection, who: &str, pool: &str, daily: i64, ts: i64) -> Result<()> {
    let key = Uuid::new_v4().to_string();
    atomic(c, |c| pools::join(c, &buyer(who), pool, daily, &key, ts))
}

/// The Share the seller brings, on the subscription its Client reports.
fn delivered(c: &Connection, id: &str, level: &str, ts: i64) {
    share(c, id);
    let provider = json!({"codex": [{"id": "p", "app": "codex", "name": "p", "kind": "official", "enabled": true,
        "providerType": "codex_oauth", "subscriptionLevel": level, "providerIdentity": {"schemaVersion": 1,
            "familyId": "family.openai_oauth", "category": "openai", "displayName": "OpenAI", "icon": "openai",
            "catalogVersion": "1", "revision": 1}}]});
    c.execute(
        "UPDATE shares SET app_providers_json=?2 WHERE share_id=?1",
        params![id, provider.to_string()],
    )
    .unwrap();
    alive(c, ts);
}

fn pool_state(c: &Connection, id: &str) -> (String, Option<String>) {
    c.query_row(
        "SELECT status,end_reason FROM share_daily_pools WHERE id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn pause_rentals(c: &Connection) {
    c.execute("UPDATE market_finance_control SET new_orders_paused=1", [])
        .unwrap();
}

#[test]
fn rental_pause_blocks_only_new_orders_before_touching_money() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let q = orders::quote(&c, &ann, &offer, 30, 30, false, T).unwrap();
    let purchase = || orders::purchase(&c, &ann, &q.id, "paid-before", T);
    let id = purchase().unwrap();
    client(&c, true, T);
    let grow = orders::expansion_quote(&c, &ann, &id, 60, T).unwrap();
    let expand = |key| orders::expand(&c, &ann, &id, &grow.id, key, None, T);
    assert_eq!(expand("grow-before").unwrap(), id);
    client(&c, true, T);
    let bob = buyer("bob");
    let pool = pools::create(&c, &seller(), &group(), T).unwrap();
    let replay = || pools::join(&c, &ann, &pool, 30, "join-before", T);
    replay().unwrap();
    let trial = || orders::trial(&c, &bob, &offer, T);
    let trial_id = trial().unwrap();
    let before = (wallet_of(&c, "ann"), wallet_of(&c, "bob"));
    pause_rentals(&c);
    assert_eq!(purchase().unwrap(), id);
    assert_eq!(expand("grow-before").unwrap(), id);
    assert_eq!(trial().unwrap(), trial_id);
    replay().unwrap();
    let other = another(&c, T);
    offers::set_status(&c, "seller", &other, "paused", T).unwrap();
    offers::set_status(&c, "seller", &other, "active", T).unwrap();
    for error in [
        code(orders::quote(&c, &ann, &other, 30, 30, false, T)),
        code(orders::purchase(&c, &ann, &q.id, "new-purchase", T)),
        code(orders::expansion_quote(&c, &ann, &id, 90, T)),
        code(expand("new-expansion")),
        code(orders::trial(&c, &ann, &other, T)),
        code(pools::create(&c, &seller(), &group(), T)),
        code(pools::quote(&c, &bob, &pool, 30, T)),
        code(join(&c, "bob", &pool, 30, T)),
    ] {
        assert_eq!(error, "MARKET_RENTALS_PAUSED");
    }
    assert_eq!((wallet_of(&c, "ann"), wallet_of(&c, "bob")), before);
    assert!(policy(&c).unwrap().sales_enabled);
    sound(&c);
}

#[test]
fn rental_pause_blocks_switch_but_keeps_the_separate_exit_and_refund() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let start = day_of(T) * DAY_MS;
    let old = subscribed(&c, &ann, &offer, 30, start);
    let broken = start + 5 * DAY_MS;
    pass(&c, broken);
    down(&c, broken, None);
    let better = another(&c, broken);
    let at = broken + 48 * HOUR_MS;
    alive(&c, at);
    let quote = || switch::quote(&c, &ann, &old, &better, 30, None, at);
    let asked = quote().unwrap();
    let before = wallet_of(&c, "ann");
    pause_rentals(&c);
    assert_eq!(code(quote()), "MARKET_RENTALS_PAUSED");
    assert_eq!(
        code(atomic(&c, |c| switch::order(
            c,
            &ann,
            &old,
            &asked.quote.id,
            "new-switch",
            at
        ))),
        "MARKET_RENTALS_PAUSED"
    );
    assert_eq!(status(&c, &old), "active");
    assert_eq!(wallet_of(&c, "ann"), before);
    atomic(&c, |c| settle::exit(c, &ann, &old, at)).unwrap();
    assert_eq!(wallet_of(&c, "ann"), (before.0 + MONTH / 30 * 23, 0));
    sound(&c);
}

#[test]
fn reviews_still_block_purchases_expansions_and_group_joins() {
    for (reason, who) in [
        ("wallet_projection_mismatch", "ann"),
        ("journal_unsealed", "journal"),
    ] {
        let (c, offer) = market();
        let ann = buyer("ann");
        let id = subscribed(&c, &ann, &offer, 30, T);
        let grow = orders::expansion_quote(&c, &ann, &id, 60, T).unwrap();
        let other = another(&c, T);
        let q = orders::quote(&c, &ann, &other, 30, PERIOD_DAYS, false, T).unwrap();
        let pool = pools::create(&c, &seller(), &group(), T).unwrap();
        let before = wallet_of(&c, "ann");
        crate::market_reconcile::case_tx(&c, reason, "test", who, &time(T).unwrap()).unwrap();
        assert_eq!(
            code(atomic(&c, |c| orders::purchase(
                c,
                &ann,
                &q.id,
                "review-buy-01",
                T
            ))),
            "MARKET_FINANCE_HOLD"
        );
        assert_eq!(
            code(atomic(&c, |c| orders::expand(
                c,
                &ann,
                &id,
                &grow.id,
                "review-grow-01",
                None,
                T
            ))),
            "MARKET_FINANCE_HOLD"
        );
        assert_eq!(code(join(&c, "ann", &pool, 30, T)), "MARKET_FINANCE_HOLD");
        assert_eq!(wallet_of(&c, "ann"), before);
    }
}

#[test]
fn a_group_reserves_money_and_gives_it_back_when_the_target_is_missed() {
    let (c, _) = market();
    let id = pools::create(&c, &seller(), &group(), T).unwrap();
    let key = "key-ann-0001";
    pools::join(&c, &buyer("ann"), &id, 30, key, T).unwrap();
    // The same request again joins once; the key means nothing else.
    pools::join(&c, &buyer("ann"), &id, 30, key, T + 1).unwrap();
    assert_eq!(
        code(pools::join(&c, &buyer("ann"), &id, 60, key, T + 1)),
        "DAILY_REQUEST_KEY_REUSED"
    );
    assert_eq!(code(join(&c, "ann", &id, 30, T)), "DAILY_POOL_JOINED");
    assert_eq!(code(join(&c, "seller", &id, 30, T)), "DAILY_OWN_SHARE");
    assert_eq!(code(join(&c, "bob", &id, 25, T)), "DAILY_QUOTA_INVALID");
    assert_eq!(
        code(join(&c, "bob", &id, 255, T)),
        "DAILY_REMAINDER_TOO_SMALL"
    );
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, MONTH));
    sound(&c);
    // Leaving is free while the target is open, and so is coming back.
    pools::leave(&c, &buyer("ann"), &id, T + 2).unwrap();
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    sound(&c);
    join(&c, "ann", &id, 30, T + 3).unwrap();
    join(&c, "bob", &id, 30, T + 3).unwrap();
    sound(&c);
    pass(&c, T + 3 * DAY_MS - 1);
    assert_eq!(pool_state(&c, &id).0, "open");
    pass(&c, T + 3 * DAY_MS);
    assert_eq!(
        pool_state(&c, &id),
        ("failed".into(), Some("target_missed".into()))
    );
    for user in ["ann", "bob", "seller"] {
        assert_eq!(note_count(&c, user, "share_pool_failed"), 1);
    }
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    sound(&c);
    // Missing the target is nobody's fault.
    pools::create(&c, &seller(), &group(), T + 3 * DAY_MS).unwrap();
}

#[test]
fn a_reached_group_becomes_ordinary_subscriptions_that_start_at_the_next_reset() {
    let (c, _) = market();
    let id = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &id, 30, T).unwrap();
    delivered(&c, "share-b", "ChatGPT Pro 20x", T);
    assert_eq!(
        code(atomic(&c, |c| pools::bind(
            c,
            &seller(),
            &id,
            "share-b",
            None,
            T
        ))),
        "DAILY_POOL_NOT_REACHED"
    );
    join(&c, "bob", &id, 60, T).unwrap();
    assert_eq!(pool_state(&c, &id).0, "reached");
    pause_rentals(&c);
    for user in ["ann", "bob", "seller"] {
        assert_eq!(note_count(&c, user, "share_pool_reached"), 1);
    }
    let todo = |user| crate::market_todos::find(&c, user, false, T, "pool_bind");
    assert_eq!(todo("seller")["objectId"], id);
    assert_eq!(todo("seller")["deadlineMs"], T + DAY_MS);
    assert!(todo("ann").is_null());
    // The seller may already be paying for the account.
    assert_eq!(
        code(pools::leave(&c, &buyer("ann"), &id, T)),
        "DAILY_POOL_REACHED"
    );
    // A Plus account cannot stand in for the promised one.
    delivered(&c, "share-c", "plus", T);
    let bind = |share: &str, ts| atomic(&c, |c| pools::bind(c, &seller(), &id, share, None, ts));
    assert_eq!(code(bind("share-c", T)), "DAILY_POOL_WRONG_PLAN");
    // Nor one that is already on sale.
    delivered(&c, "share-d", "pro", T);
    atomic(&c, |c| offers::create(c, &seller(), "share-d", &TERMS, T)).unwrap();
    assert_eq!(code(bind("share-d", T)), "DAILY_OFFER_EXISTS");
    // No new sales does not stop what buyers already paid in for.
    c.execute("UPDATE share_daily_policy SET sales_enabled=0", [])
        .unwrap();
    let held = (wallet_of(&c, "ann"), wallet_of(&c, "bob"));
    // The seller must deliver a working Share even though it is checked again at reset.
    let later = T + HOUR_MS;
    assert_eq!(code(bind("share-b", later)), "DAILY_SHARE_UNAVAILABLE");
    assert_eq!(pool_state(&c, &id).0, "reached");
    alive(&c, later);
    bind("share-b", later).unwrap();
    assert!(todo("seller").is_null());
    assert_eq!(pool_state(&c, &id).0, "bound");
    for user in ["ann", "bob"] {
        assert_eq!(note_count(&c, user, "share_pool_bound"), 1);
    }
    assert_eq!(note_count(&c, "seller", "share_pool_bound"), 0);
    assert!(!pools::due(&c, T + 19 * HOUR_MS).unwrap().contains(&id));
    assert_eq!((wallet_of(&c, "ann"), wallet_of(&c, "bob")), held);
    // Both orders are of the same moment, so only their sizes are certain.
    let mut parts = sold_parts(&c, "share-b").unwrap();
    parts.sort();
    assert_eq!(parts, [30, 60]);
    sound(&c);
    assert_eq!(code(bind("share-b", T + HOUR_MS)), "DAILY_POOL_CLOSED");
    // Nothing starts, and nothing is charged, before the next reset.
    pass(&c, T + 2 * HOUR_MS);
    assert!(client(&c, true, T + 2 * HOUR_MS).is_empty());
    let midnight = (day_of(T) + 1) * DAY_MS;
    pass(&c, midnight + 1000);
    let mut granted = client(&c, true, midnight + 2000);
    granted.sort();
    assert_eq!(granted, ["upsert 30000000", "upsert 60000000"]);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - MONTH, 0));
    let sub_id: String = c
        .query_row(
            "SELECT subscription_id FROM share_daily_pool_members WHERE buyer_user_id='ann'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let s = sub(&c, &sub_id).unwrap();
    assert_eq!((s.days, s.next_days), (30, 30));
    assert_eq!(
        code(orders::set_next(
            &c,
            &buyer("ann"),
            &sub_id,
            30,
            Some(7),
            s.revision,
            midnight + 3000
        )),
        "DAILY_PERIOD_INVALID"
    );
    assert_eq!(
        (s.status.as_str(), s.first_day, s.current),
        ("active", Some(day_of(T) + 1), 30)
    );
    sound(&c);
    // From here on it settles like any other: the first day is paid out a week
    // after it was settled.
    pass(&c, midnight + DAY_MS + HOUR_MS);
    assert_eq!(
        records::history(&c, midnight + DAY_MS + HOUR_MS)["deliveredDays"],
        2
    );
    assert_eq!(wallet_of(&c, "seller"), (0, 0));
    pass(&c, midnight + 8 * DAY_MS + HOUR_MS);
    assert!(wallet_of(&c, "seller").0 > 0);
    sound(&c);
    crate::market_reconcile::case_tx(&c, "journal_unsealed", "journal", "j", &time(T).unwrap())
        .unwrap();
    let due = midnight + PERIOD_DAYS * DAY_MS;
    pass(&c, due);
    assert_eq!(sub(&c, &sub_id).unwrap().seq, 2);
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD - 2 * MONTH, 0));
    assert!(!client(&c, true, due).contains(&"revoke".to_string()));
}

#[test]
fn only_the_seller_gets_one_six_hour_reminder() {
    let (c, _) = market();
    let id = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &id, 90, T).unwrap();
    join(&c, "bob", &id, 30, T + HOUR_MS).unwrap();
    let boundary = T + 18 * HOUR_MS;
    pass(&c, boundary - 1);
    pass(&c, boundary);
    for user in ["ann", "bob", "seller"] {
        assert_eq!(note_count(&c, user, "share_pool_reached"), 1);
    }
    pass(&c, boundary + 1);
    assert!(!pools::due(&c, boundary + 2).unwrap().contains(&id));
    pass(&c, boundary + 2);
    assert_eq!(note_count(&c, "seller", "share_pool_reached"), 2);
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM market_notification_outbox
        WHERE payload_json->>'reminder'=1 AND recipient_user_id='seller'
        AND dedupe_key LIKE '%:reminder'"
        ),
        1
    );
    for user in ["ann", "bob"] {
        assert_eq!(note_count(&c, user, "share_pool_reached"), 1);
    }
}

#[test]
fn cancelled_pools_notify_only_buyers_and_never_remind() {
    for daily in [30, 60] {
        let (c, _) = market();
        let id = pools::create(&c, &seller(), &group(), T).unwrap();
        join(&c, "ann", &id, 30, T).unwrap();
        join(&c, "bob", &id, daily, T).unwrap();
        pools::cancel(&c, "seller", &id, T + 1).unwrap();
        pass(&c, T + 19 * HOUR_MS);
        for user in ["ann", "bob"] {
            assert_eq!(note_count(&c, user, "share_pool_failed"), 1);
        }
        assert_eq!(note_count(&c, "seller", "share_pool_failed"), 0);
        assert_eq!(
            total(
                &c,
                "SELECT count(*) FROM market_notification_outbox
            WHERE payload_json->>'reminder'=1"
            ),
            0
        );
    }
}

#[test]
fn a_seller_who_does_not_deliver_returns_everything_and_has_to_wait() {
    let (c, _) = market();
    let id = pools::create(&c, &seller(), &group(), T).unwrap();
    join(&c, "ann", &id, 90, T).unwrap();
    // There is still room, so others may come while the seller shops.
    join(&c, "bob", &id, 30, T + HOUR_MS).unwrap();
    pass(&c, T + DAY_MS - 1);
    assert_eq!(pool_state(&c, &id).0, "reached");
    delivered(&c, "share-b", "pro", T + DAY_MS);
    let late = atomic(&c, |c| {
        pools::bind(c, &seller(), &id, "share-b", None, T + DAY_MS)
    });
    assert_eq!(code(late), "DAILY_POOL_CLOSED");
    pass(&c, T + DAY_MS);
    assert_eq!(
        pool_state(&c, &id),
        ("failed".into(), Some("not_delivered".into()))
    );
    for user in ["ann", "bob", "seller"] {
        assert_eq!(note_count(&c, user, "share_pool_failed"), 1);
    }
    for name in ["ann", "bob"] {
        assert_eq!(wallet_of(&c, name), (1000 * USD, 0));
    }
    sound(&c);
    let again = |ts| pools::create(&c, &seller(), &group(), ts);
    assert_eq!(code(again(T + 8 * DAY_MS - 1)), "DAILY_POOL_BLOCKED");
    let next = again(T + 8 * DAY_MS).unwrap();
    // Giving up counts the same, only the money is free at once.
    join(&c, "ann", &next, 90, T + 8 * DAY_MS).unwrap();
    atomic(&c, |c| pools::cancel(c, "seller", &next, T + 8 * DAY_MS)).unwrap();
    assert_eq!(wallet_of(&c, "ann"), (1000 * USD, 0));
    assert_eq!(code(again(T + 9 * DAY_MS)), "DAILY_POOL_BLOCKED");
    let seen = pools::one(&c, &buyer("ann"), &next).unwrap();
    assert_eq!(
        (&seen["missedBefore"], &seen["deliveredBefore"]),
        (&json!(2), &json!(0))
    );
    sound(&c);
}

#[test]
fn a_group_that_could_fill_up_without_reaching_its_target_is_refused() {
    let (c, _) = market();
    let refused = |change: &dyn Fn(&mut pools::Input)| {
        let mut input = group();
        change(&mut input);
        code(pools::create(&c, &seller(), &input, T))
    };
    // Ten buyers of $15 make $150.
    let small = refused(&|input| {
        input.terms.min_daily_usd = 15;
        input.target_daily_usd = 155;
    });
    assert_eq!(small, "DAILY_POOL_MINIMUM_TOO_SMALL");
    for change in [
        (|input| input.target_daily_usd = 305) as fn(&mut pools::Input),
        |input| input.target_daily_usd = 25,
        |input| input.close_in_days = 8,
        |input| input.plan = "custom".into(),
    ] {
        assert_eq!(refused(&change), "DAILY_POOL_TERMS_INVALID");
    }
    for _ in 0..3 {
        pools::create(&c, &seller(), &group(), T).unwrap();
    }
    assert_eq!(refused(&|_| ()), "DAILY_POOL_LIMIT");
    // Nobody who is not involved sees more than sizes.
    let seen = pools::list(&c, None, T).unwrap();
    assert_eq!(seen["items"].as_array().unwrap().len(), 3);
    assert!(!seen.to_string().contains("example.org"));
}

#[test]
fn quote_expansion_and_buyer_and_seller_views_count_each_paid_quota_once() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let bob = buyer("bob");
    let a = subscribed(&c, &ann, &offer, 90, T);
    let q = orders::quote(&c, &bob, &offer, 30, PERIOD_DAYS, false, T).unwrap();
    assert_eq!((q.parallel_limit, q.min_parallel), (Some(5), Some(2)));
    let b = subscribed(&c, &bob, &offer, 30, T);
    let expansion = orders::expansion_quote(&c, &bob, &b, 90, T).unwrap();
    assert_eq!(expansion.min_parallel, Some(4));
    let day = day_of(T);
    let sub = sub(&c, &b).unwrap();
    assert_eq!(
        views::mine(&c, &bob, T).unwrap()["items"][0]["minParallel"],
        2
    );
    assert_eq!(
        views::mine(&c, &ann, T).unwrap()["items"][0]["minParallel"],
        6
    );
    assert!(concurrency::today(&c, &sub, day).unwrap().is_null());
    let ends = sub.period_end().unwrap() * DAY_MS;
    let left = |ts| concurrency::remaining(&c, &sub.entitlement, ts).unwrap();
    assert_eq!(left(ends - 5000), Some(5000));
    assert_eq!(left(ends + 1), Some(1000));
    let other = views::buyer_sub(&c, &ann.id, &a).unwrap();
    let key = format!("daily-queue:{SHARE}:{day}");
    let misses = std::collections::BTreeMap::from([(T / 1000, 1)]);
    event(
        &c,
        &key,
        &sub.entitlement,
        "concurrency",
        json!({"queued":3,"longest_ms":8000,"misses":misses}),
        T,
    )
    .unwrap();
    // The buyer's own limit is told to the buyer, not to the seller.
    event(
        &c,
        &key,
        &sub.entitlement,
        "concurrency",
        json!({"queued":1,"longest_ms":10,"misses":{},"own":2}),
        T,
    )
    .unwrap();
    assert_eq!(
        concurrency::today(&c, &sub, day).unwrap(),
        json!({"queued":4,"longestMs":8000,"missed":3})
    );
    assert!(concurrency::today(&c, &other, day).unwrap().is_null());
    assert!(concurrency::today(&c, &sub, day + 1).unwrap().is_null());
    let pressure = views::selling(&c, "seller", T).unwrap()["items"][0]["pressure"].clone();
    assert_eq!(pressure, json!({"missed":1,"sold":13,"total":8}));
    assert!(
        concurrency::pressure(&c, SHARE, Some(8), &[90, 30], T + DAY_MS)
            .unwrap()
            .is_null()
    );
}

#[test]
fn seller_sees_only_this_buyers_day_and_returns_only_the_unrefunded_part() {
    use market_claims::Action::*;
    let (c, offer) = market();
    let day = day_of(T);
    let start = day * DAY_MS;
    let id = subscribed(&c, &buyer("ann"), &offer, 30, start);
    c.execute(
        "UPDATE shares SET share_name='private@example.org',subdomain='public' WHERE share_id=?1",
        params![SHARE],
    )
    .unwrap();
    down(&c, start, Some(start + 6 * HOUR_MS));
    used(&c, &id, day, 0, true);
    for (i, status) in [200, 200, 503, 503, 401, 504, 599].into_iter().enumerate() {
        let req = format!("request-{i}");
        day_usage::log(&c, &req, T + i as i64, "actual", 1);
        c.execute(
            "UPDATE share_request_logs SET status_code=?2,first_token_ms=?3 WHERE request_id=?1",
            params![req, status, [Some(10), Some(30)].get(i).copied().flatten()],
        )
        .unwrap();
    }
    day_usage::log(&c, "other", T, "other", 1);
    c.execute(
        "UPDATE share_request_logs SET user_email='bob@example.org' WHERE request_id='other'",
        [],
    )
    .unwrap();
    day_usage::log(&c, "late", start + DAY_MS, "late", 1);
    let ts = start + DAY_MS + HOUR_MS;
    pass(&c, ts);
    let open = |name: &str, kind: &str| {
        atomic(&c, |c| {
            claims::open(c, &buyer(name), &id, day, kind, "", ts)
        })
    };
    assert!(matches!(open("bob", "slow"), Err(AppError::NotFound(_))));
    assert!(open("ann", "other").is_err());
    let claim = open("ann", "unavailable").unwrap();
    let holds = checked_holds(&c, "seller");
    assert_eq!(holds[0]["claimId"], claim);
    assert_eq!(holds[0]["label"], "public");
    assert!(!json!(holds).to_string().contains('@'));
    assert_eq!(note_count(&c, "seller", "share_daily_claim"), 1);
    assert_eq!(Share.selling(&c, "bob").unwrap()["items"], json!([]));
    day_usage::log(&c, "after-submission", T + 22, "other", 1);
    let row = &Share.selling(&c, "seller").unwrap()["items"][0];
    assert_eq!(row["share"], "public");
    let todo = |user| crate::market_todos::find(&c, user, false, ts + 1, "share_claim");
    assert_eq!(todo("seller")["label"], "public");
    assert_eq!(todo("seller")["objectId"], claim);
    assert!(todo("bob").is_null());
    assert!(
        crate::market_todos::find(&c, "seller", false, ts + 3 * DAY_MS, "share_claim").is_null()
    );
    assert!(!row.to_string().contains("private"));
    let f = &row["facts"];
    assert_eq!(f["requests"], 7);
    assert_eq!(f["failed"], 5);
    assert_eq!(
        f["errors"],
        json!([{"code":503,"count":2},{"code":401,"count":1},{"code":504,"count":1}])
    );
    assert_eq!(f["models"], json!(["actual"]));
    assert_eq!(f["firstMs"].as_f64(), Some(20.));
    assert_eq!(f["downSeconds"], 21600);
    let fee = MONTH / 30;
    assert_eq!(f["autoRefundUnits"], units(fee / 4));
    let before = wallet_of(&c, "ann").0;
    let auto = note_count(&c, "ann", "share_daily_refunded");
    let respond =
        |uid: &str, action| atomic(&c, |c| Share.respond(c, &claim, uid, action, "", ts + 1));
    assert!(matches!(respond("bob", Refund), Err(AppError::NotFound(_))));
    assert!(matches!(
        respond("seller", Withdraw),
        Err(AppError::NotFound(_))
    ));
    respond("seller", Refund).unwrap();
    assert!(checked_holds(&c, "seller").is_empty());
    assert!(todo("seller").is_null());
    assert!(respond("seller", Refund).is_err());
    assert!(respond("ann", Withdraw).is_err());
    assert!(
        atomic(&c, |c| claims::resolve(
            c,
            "admin",
            &claim,
            true,
            "",
            "waiting",
            ts + 2
        ))
        .is_err()
    );
    atomic(&c, |c| Share.tick(c, &claim, ts + 4 * DAY_MS)).unwrap();
    assert_eq!(wallet_of(&c, "ann").0 - before, fee * 3 / 4);
    assert_eq!(note_count(&c, "ann", "share_daily_refunded"), auto);
    assert_eq!(note_count(&c, "ann", "share_daily_claim"), 1);
    assert_eq!(note_count(&c, "seller", "share_daily_claim"), 2);
    assert_eq!(total(&c, "SELECT count(*) FROM market_notification_outbox
        WHERE event_kind='share_daily_claim' AND audience='provider' AND payload_json->>'stage' IN ('refund','reject')
        AND payload_json->>'shareId'='share-a' AND payload_json NOT LIKE '%ann@example.org%'"), 1);
    sound(&c);
}

#[test]
fn manual_claim_only_informs_an_active_seller_on_a_new_filing() {
    let (c, offer) = market();
    let day = day_of(T);
    let sub = subscribed(&c, &buyer("ann"), &offer, 30, day * DAY_MS);
    let ts = (day + 3) * DAY_MS + HOUR_MS;
    pass(&c, ts);
    for i in 1..=3 {
        c.execute("INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms,resolved_ms,resolution)
            VALUES('rejected-'||?1,?2,'ann',?3-?1,'old',?4-2,?4-1,'reject')", params![i,sub,day,ts]).unwrap();
    }
    let open = |day| {
        atomic(&c, |c| {
            claims::open(c, &buyer("ann"), &sub, day, "slow", "", ts)
        })
        .unwrap()
    };
    let id = open(day);
    // A pre-upgrade claim has no snapshot or seller notification yet.
    c.execute(
        "UPDATE share_daily_settlements SET payout='disputed' WHERE day=?1",
        params![day + 1],
    )
    .unwrap();
    c.execute(
        "INSERT INTO share_daily_claims(id,subscription_id,buyer_user_id,day,reason,opened_ms)
        VALUES('old',?1,'ann',?2,'old body',?3)",
        params![sub, day + 1, ts],
    )
    .unwrap();
    c.execute(
        "INSERT INTO market_claim_feedback(market,claim_id,seller,deadline_ms)
        VALUES('share','old','seller',?1)",
        params![ts + 3 * DAY_MS],
    )
    .unwrap();
    for key in [&*id, "old"] {
        atomic(&c, |c| Share.tick(c, key, ts + 1)).unwrap();
        atomic(&c, |c| Share.tick(c, key, ts + 2 * DAY_MS)).unwrap();
    }
    assert!(crate::market_todos::find(&c, "seller", false, ts + 2, "share_claim").is_null());
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM market_claim_feedback WHERE response='manual' AND notified=0"
        ),
        2
    );
    let payload: String = c
        .query_row(
            "SELECT payload_json FROM market_notification_outbox
        WHERE recipient_user_id='seller' AND dedupe_key=?1",
            params![format!("share_daily_claim:{id}:manual")],
            |r| r.get(0),
        )
        .unwrap();
    let notice: Value = serde_json::from_str(&payload).unwrap();
    let holds = checked_holds(&c, "seller");
    let hold = holds.iter().find(|h| h["claimId"] == id).unwrap();
    assert_eq!(notice["stage"], "manual");
    assert_eq!(notice["amountUnits"], hold["heldUnits"]);
    assert!(notice.get("deadlineMs").is_none());
    c.execute("UPDATE users SET status='disabled' WHERE id='seller'", [])
        .unwrap();
    open(day + 2);
    assert_eq!(note_count(&c, "seller", "share_daily_claim"), 1);
}

#[test]
fn daily_withdrawal_timeout_and_disagreement_are_exclusive() {
    use market_claims::Action::*;
    let (c, offer) = market();
    let first = day_of(T);
    let id = subscribed(&c, &buyer("ann"), &offer, 30, first * DAY_MS);
    let ts = (first + 3) * DAY_MS + HOUR_MS;
    pass(&c, ts);
    let open = |day| {
        atomic(&c, |c| {
            claims::open(c, &buyer("ann"), &id, day, "slow", "", ts)
        })
    };
    let withdrawn = open(first).unwrap();
    assert_eq!(checked_holds(&c, "seller")[0]["claimId"], withdrawn);
    atomic(&c, |c| {
        Share.respond(c, &withdrawn, "ann", Withdraw, "", ts + 1)
    })
    .unwrap();
    assert!(open(first).is_err());
    assert!(checked_holds(&c, "seller").is_empty());
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_settlements WHERE payout='pending'"
        ),
        3
    );
    let manual = open(first + 1).unwrap();
    atomic(&c, |c| {
        Share.respond(c, &manual, "seller", Decline, "working as agreed", ts + 1)
    })
    .unwrap();
    assert!(
        atomic(&c, |c| claims::resolve(
            c,
            "admin",
            &manual,
            true,
            "",
            "waiting",
            ts + 2
        ))
        .is_err()
    );
    assert!(
        atomic(&c, |c| Share.respond(
            c,
            &manual,
            "ann",
            Withdraw,
            "",
            ts + 2
        ))
        .is_err()
    );
    let queue = |owner| crate::market_todos::find(&c, "admin", owner, ts + 2, "owner_claims");
    assert!(queue(false).is_null());
    assert_eq!(queue(true)["market"], "share");
    assert_eq!(queue(true)["count"], 1);
    let timeout = open(first + 2).unwrap();
    assert_eq!(checked_holds(&c, "seller").len(), 2);
    // A claim filed before the upgrade had alerted the owner. The first check
    // hands it to the seller and closes that alert once.
    c.execute(
        "UPDATE market_claim_feedback SET notified=0 WHERE claim_id=?1",
        params![timeout],
    )
    .unwrap();
    for _ in 0..2 {
        atomic(&c, |c| Share.tick(c, &timeout, ts + 1)).unwrap();
    }
    let closed: i64 = c
        .query_row(
            "SELECT count(*) FROM operator_alert_signal_outbox WHERE entity_id=?1 AND transition='resolved'",
            params![timeout],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(closed, 1);
    let before = wallet_of(&c, "ann").0;
    for _ in 0..2 {
        atomic(&c, |c| Share.tick(c, &timeout, ts + 3 * DAY_MS)).unwrap();
    }
    assert_eq!(
        total(
            &c,
            "SELECT count(*) FROM share_daily_claims WHERE resolved_by='timeout' AND resolution='refund'"
        ),
        1
    );
    assert_eq!(wallet_of(&c, "ann").0 - before, MONTH / 30);
    let remaining = checked_holds(&c, "seller");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["claimId"], manual);
    assert_eq!(remaining[0]["stage"], "owner");
    atomic(&c, |c| {
        claims::resolve(
            c,
            "admin",
            &manual,
            false,
            "checked",
            "declined",
            ts + 4 * DAY_MS,
        )
    })
    .unwrap();
    assert!(queue(true).is_null());
    assert!(checked_holds(&c, "seller").is_empty());
    sound(&c);
}

pub(super) fn maintenance_market() -> (Connection, i64) {
    let (c, _) = renewals::purchases(2, 0);
    c.execute(
        "UPDATE installations SET owner_email='seller@example.org',owner_verified_at=created_at",
        [],
    )
    .unwrap();
    share(&c, "old-seat");
    client_lease(&c, "active");
    c.execute(
        "UPDATE online_client_leases SET grant_until=?1,activated_at=?2",
        params![(T + 30 * DAY_MS) / 1000, T / 1000],
    )
    .unwrap();
    (c, T)
}

#[test]
fn notice_can_add_matches_a_five_dollar_quote_and_preserves_error_precedence() {
    for (case, expected) in [
        ("open", None),
        ("paused", Some("MARKET_RENTALS_PAUSED")),
        ("disabled", Some("DAILY_SALES_DISABLED")),
        ("closed", Some("DAILY_OFFER_CLOSED")),
        ("full", Some("DAILY_CAPACITY_CHANGED")),
        ("three_left", Some("DAILY_CAPACITY_CHANGED")),
        ("outage", Some("DAILY_SHARE_UNAVAILABLE")),
        ("pending", Some("DAILY_CHANGE_PENDING")),
    ] {
        let (c, offer) = market();
        let who = buyer("ann");
        let id = subscribed(&c, &who, &offer, 30, T);
        let mut p = json!({"subscriptionId":id,"overflowLimitUsd":10,"canAdd":false});
        let sql = match case {
            "paused" => {
                "UPDATE market_finance_control SET new_orders_paused=1; UPDATE share_daily_policy SET sales_enabled=0"
            }
            "disabled" => {
                "UPDATE share_daily_policy SET sales_enabled=0; UPDATE share_daily_offers SET status='paused'"
            }
            "closed" => "UPDATE share_daily_offers SET status='closed'",
            "full" => "UPDATE share_daily_offers SET total_daily_usd=30",
            "three_left" => {
                "UPDATE share_daily_offers SET total_daily_usd=35; UPDATE share_daily_subscriptions SET current_daily_usd=32"
            }
            "outage" => {
                down(&c, T, None);
                ""
            }
            "pending" => {
                let q = orders::expansion_quote(&c, &who, &id, 35, T).unwrap();
                orders::expand(&c, &who, &id, &q.id, "notice-growth", None, T).unwrap();
                "UPDATE share_daily_offers SET status='paused'"
            }
            _ => "",
        };
        c.execute_batch(sql).unwrap();
        let current = sub(&c, &id).unwrap().current;
        let before = total(&c, "SELECT count(*) FROM share_daily_quotes");
        orders::quota_advice(&c.page(), "ann", &mut p, T);
        assert_eq!(total(&c, "SELECT count(*) FROM share_daily_quotes"), before);
        let q = orders::expansion_quote(&c, &who, &id, current + STEP_USD, T);
        assert_eq!(p["canAdd"], q.is_ok(), "{case}");
        assert_eq!(q.err().and_then(|e| e.code()), expected, "{case}");
        let amount_error = code(orders::expansion_quote(&c, &who, &id, current + 1, T));
        assert_eq!(
            amount_error,
            expected
                .filter(|e| *e != "DAILY_CAPACITY_CHANGED")
                .unwrap_or("DAILY_QUOTA_INVALID"),
            "{case}"
        );
    }
}

#[test]
fn quota_advice_rechecks_independent_switches_and_drops_failed_reads() {
    let (c, offer) = market();
    let id = subscribed(&c, &buyer("ann"), &offer, 30, T);
    let event = "share_daily_quota_used";
    c.execute("UPDATE token_market_settings SET enabled=1", [])
        .unwrap();
    snapshot(&c, &id, quota_picos(30), T, 1);
    let raw = || {
        c.query_row(
            "SELECT payload_json FROM market_notification_outbox WHERE event_kind=?1",
            params![event],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let saved = raw();
    let checked = || {
        let mut p = serde_json::from_str(&saved).unwrap();
        crate::market_notifications::recheck_advice(&c, "ann", event, &mut p, T);
        p
    };
    assert_eq!(checked()["overflowLimitUsd"], 0);
    assert_eq!(checked()["canAdd"], true);
    c.execute_batch(
        "UPDATE market_finance_control SET new_orders_paused=1;
        INSERT INTO token_market_blocks VALUES('buyer','ann','private owner note')",
    )
    .unwrap();
    let p = checked();
    assert_eq!(p["canAdd"], false);
    assert!(p.get("overflowLimitUsd").is_none());
    assert!(!p.to_string().contains("private owner note"));
    c.execute_batch(
        "UPDATE market_finance_control SET new_orders_paused=0; DELETE FROM token_market_blocks",
    )
    .unwrap();
    assert_eq!(checked()["canAdd"], true);
    assert_eq!(checked()["overflowLimitUsd"], 0);
    c.execute_batch("ALTER TABLE market_finance_control RENAME TO missing_finance")
        .unwrap();
    let p = checked();
    assert!(p.get("canAdd").is_none());
    assert_eq!(p["overflowLimitUsd"], 0);
    c.execute_batch("ALTER TABLE token_market_settings RENAME TO missing_settings")
        .unwrap();
    let p = checked();
    assert!(p.get("canAdd").is_none() && p.get("overflowLimitUsd").is_none());
    assert_eq!(raw(), saved);
}

#[test]
fn trial_notice_refreshes_the_price_and_ignores_only_temporary_downtime() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = orders::trial(&c, &ann, &offer, T).unwrap();
    client(&c, true, T);
    let at = T + DAY_MS;
    pass(&c, at);
    client(&c, true, at);
    let saved = trial_notice(&c, &id, "trial_over");
    let checked = || {
        let mut p = saved.clone();
        crate::market_notifications::recheck_advice(&c, "ann", "share_daily_ended", &mut p, at);
        p
    };
    c.execute(
        "UPDATE share_daily_offers SET total_daily_usd=45,rate_milli=40",
        [],
    )
    .unwrap();
    down(&c, at, None);
    let p = checked();
    assert_eq!(p["offerId"], offer);
    assert_eq!(p["minDailyUsd"], 45);
    assert_eq!(p["startingPriceCents"], 5400);
    c.execute_batch("UPDATE share_daily_offers SET status='paused'")
        .unwrap();
    assert!(checked().get("offerId").is_none());
    c.execute_batch("UPDATE share_daily_offers SET status='active'; UPDATE share_daily_policy SET sales_enabled=0").unwrap();
    assert!(checked().get("startingPriceCents").is_none());
    c.execute_batch("UPDATE share_daily_policy SET sales_enabled=1; UPDATE market_finance_control SET new_orders_paused=1").unwrap();
    let paused = checked();
    assert_eq!(paused["rentalsPaused"], true);
    assert!(paused.get("minDailyUsd").is_none());
    c.execute_batch("UPDATE market_finance_control SET new_orders_paused=0; UPDATE share_daily_outages SET ended_ms=started_ms+1").unwrap();
    subscribed(&c, &ann, &offer, 45, at + 2);
    assert!(checked().get("offerId").is_none());
}

#[test]
fn failed_trial_retry_requires_a_new_trial_to_still_be_possible() {
    let (c, offer) = market();
    let ann = buyer("ann");
    let id = orders::trial(&c, &ann, &offer, T).unwrap();
    client(&c, false, T);
    client(&c, true, T);
    let saved = trial_notice(&c, &id, "trial_failed");
    let check = |can_retry: bool| {
        let mut p = saved.clone();
        crate::market_notifications::recheck_advice(
            &c.page(),
            "ann",
            "share_daily_ended",
            &mut p,
            T + 1,
        );
        assert_eq!(p["canRetry"] == true, can_retry);
        let copy = crate::market_notifications::localized_copy("share_daily_ended", &p).unwrap();
        assert_eq!(copy.zh.contains("可以再试"), can_retry);
        assert_eq!(copy.en.contains("You can try again"), can_retry);
    };
    check(true);
    c.execute("UPDATE share_daily_offers SET trial_enabled=0", [])
        .unwrap();
    check(false);
    c.execute("UPDATE share_daily_offers SET trial_enabled=1", [])
        .unwrap();
    check(true);
    orders::trial(&c, &ann, &offer, T + 1).unwrap();
    check(false);
}
