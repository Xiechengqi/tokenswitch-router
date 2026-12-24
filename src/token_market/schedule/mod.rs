//! One private schedule per Share. A combined edit writes a new, closed
//! revision before the grant can reach the Client. Only its own ACK can
//! activate that revision. A missing or corrupt revision cannot mean 24/7.
use super::*;
use crate::market_finance_auth as auth;
use crate::models::{AuthSession, ShareDescriptor, ShareEditView};
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use calendar::{FOREVER, Plan, Span};

mod calendar;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Edit {
    pub expected_schedule_revision: i64,
    pub plan: Plan,
}

// Missing means preserve. In particular, null is never a way to opt out.
pub(crate) fn present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Edit>, D::Error> {
    Edit::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Window {
    pub revision: i64,
    pub start: Option<i64>,
    pub end: Option<i64>,
}
impl Window {
    pub(super) fn deadline(self, order: i64) -> i64 {
        self.end.map_or(order, |end| order.min(end))
    }
}

#[derive(Clone)]
pub(super) struct StateView {
    revision: i64,
    plan: Option<Plan>,
    spans: Vec<Span>,
    expiry: i64,
    pub(super) problem: Option<&'static str>,
}
impl StateView {
    pub(super) fn restricted(&self) -> bool {
        !matches!(self.plan, Some(Plan::Always {}))
    }
    pub(super) fn window(&self, ts: i64) -> Option<Window> {
        let w = self.spans.first()?;
        if self.problem.is_some() || ts < w.start_ms || ts >= w.end_ms {
            return None;
        }
        Some(Window {
            revision: self.revision,
            start: (w.start_ms > 0).then_some(w.start_ms),
            end: (w.end_ms != FOREVER).then_some(w.end_ms),
        })
    }
    pub(super) fn transition(&self, ts: i64) -> Option<i64> {
        let w = self.spans.first()?;
        if w.start_ms > ts {
            Some(w.start_ms)
        } else {
            (w.end_ms != FOREVER).then_some(w.end_ms)
        }
    }
    pub(super) fn reason(&self, ts: i64) -> Option<&'static str> {
        if self.expiry <= ts {
            return Some("grant_limit");
        }
        if let Some(reason) = self.problem {
            return Some(reason);
        }
        if self.spans.is_empty() {
            return Some("schedule_ended");
        }
        if self.window(ts).is_none() {
            return Some("schedule_waiting");
        }
        None
    }
    pub(super) fn summary(&self, ts: i64) -> Value {
        let windows: Vec<_> = self
            .spans
            .iter()
            .map(|s| {
                json!({
                    "startMs": s.start_ms,
                    "endMs": (s.end_ms != FOREVER).then_some(s.end_ms),
                    "clipped": s.clipped,
                })
            })
            .collect();
        json!({"scheduleRevision":self.revision,"plan":self.plan,"problem":self.problem,
            "windows":windows,"expiresAt":(self.expiry!=FOREVER).then_some(self.expiry),
            "open":self.window(ts).is_some(),"nextTransitionMs":self.transition(ts)})
    }
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Limits {
    pub(crate) grant: Option<i64>,
    pub(crate) share: Option<i64>,
}

fn limit(s: &ShareDescriptor, limits: Limits) -> i64 {
    let provider = s
        .app_providers
        .codex
        .iter()
        .find(|p| Some(&p.id) == s.bindings.get("codex"));
    let end = provider
        .and_then(|p| p.subscription_expires_at.as_deref())
        .and_then(supply::date);
    let period = provider
        .and_then(|p| p.quota.as_ref())
        .and_then(|q| q.subscription_period_end.as_deref())
        .and_then(supply::date);
    [
        limits.grant,
        limits.share.or_else(|| supply::date(&s.expires_at)),
        end,
        period,
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(FOREVER)
}

fn digest(
    raw: &str,
    share: &str,
    rev: i64,
    install: &str,
    pool: &str,
    seller: &str,
    market: &str,
) -> String {
    hash(json!([raw, share, rev, install, pool, seller, market]).to_string())
}

pub(super) fn read(
    c: &Connection,
    install: &str,
    s: &ShareDescriptor,
    market: &str,
    ts: i64,
) -> Result<StateView> {
    let grant = s.user_grants.get(market).filter(|g| g.active);
    let expiry = limit(
        s,
        Limits {
            grant: grant.and_then(|g| g.policy.expires_at),
            share: None,
        },
    );
    // Cross-check the marker and latest version independently. A missing
    // head must not silently resurrect an older, more permissive revision.
    let owner = s.owner_email.as_deref().unwrap_or("");
    let row=c.query_row("WITH latest AS (SELECT * FROM token_market_schedule_versions
      WHERE share_id=?1 AND retired_ms IS NULL ORDER BY revision DESC LIMIT 1)
      SELECT coalesce(v.revision,h.revision),h.digest,v.plan_json,v.seller,
        v.installation=?2 AND v.pool=?3 AND v.owner=?4 AND v.market=?5 AND EXISTS(
          SELECT 1 FROM users WHERE id=v.seller AND email_normalized=?4 AND email_verified_at IS NOT NULL AND status='active'),
        v.applied_ms IS NOT NULL, v.revision=h.revision AND v.rule_version=1 AND v.superseded_ms IS NULL,
        EXISTS(SELECT 1 FROM share_edit_requests WHERE id=v.operation AND status='pending' AND retired_at IS NULL)
      FROM (SELECT 1) LEFT JOIN latest v ON true LEFT JOIN token_market_schedules h ON h.share_id=?1
      WHERE v.revision IS NOT NULL OR h.revision IS NOT NULL",
      params![s.share_id,install,s.capacity_pool_id,owner,market],
      |r|Ok((r.get::<_,i64>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?,
        r.get::<_,Option<bool>>(4)?,r.get::<_,bool>(5)?,r.get::<_,Option<bool>>(6)?,r.get::<_,bool>(7)?))).optional()?;
    let mut view = StateView {
        revision: 0,
        plan: Some(Plan::Always {}),
        expiry,
        problem: None,
        spans: vec![],
    };
    if let Some((rev, check, raw, seller, identity, applied, valid, pending)) = row {
        view.revision = rev;
        view.plan = None;
        if identity != Some(true) {
            view.problem = Some("schedule_identity");
        } else if let (Some(raw), Some(seller), Some(check), Some(true)) =
            (raw, seller, check, valid)
            && check
                == digest(
                    &raw,
                    &s.share_id,
                    rev,
                    install,
                    &s.capacity_pool_id,
                    &seller,
                    market,
                )
        {
            view.plan = serde_json::from_str(&raw).ok();
            if !applied {
                view.problem = Some(if pending {
                    "syncing"
                } else {
                    "schedule_unconfirmed"
                })
            }
        }
    }
    if let Some(plan) = &view.plan
        && let Ok(w) = plan.spans(ts, expiry)
    {
        view.spans = w;
    } else {
        view.plan = None;
        view.problem.get_or_insert("schedule_invalid");
    }
    Ok(view)
}

fn changed() -> AppError {
    AppError::coded_conflict("schedule_changed", "schedule_changed", json!({}))
}

// An older editor can renew the grant without sending a calendar. Keep
// that calendar, and for a new enrollment check the proposed expiry
// against it in the same transaction as the grant.
pub(crate) fn check_preserved(
    c: &Connection,
    id: &str,
    owner: &str,
    market: &str,
    expires: Limits,
) -> Result<()> {
    let ts = now();
    let (install, share) = crate::store::select_shares(c, Some(owner), None, Some(id))?
        .pop()
        .ok_or_else(changed)?;
    let previous = read(c, &install, &share, market, ts)?;
    if previous.problem.is_some() {
        return Err(changed());
    }
    let plan = previous.plan.ok_or_else(changed)?;
    if plan.spans(ts, limit(&share, expires))?.is_empty() {
        return Err(invalid("schedule_no_coverage"));
    }
    Ok(())
}

// A failed edit must never auto-restore a broader schedule. Offer the
// last confirmed calendar only as a draft, scoped to this exact account.
pub(super) fn previous_plan(
    c: &Connection,
    installation: &str,
    share: &ShareDescriptor,
    seller: &AuthSession,
    market: &str,
) -> Result<Option<Plan>> {
    let raw = c
        .query_row(
            "SELECT plan_json FROM token_market_schedule_versions
          WHERE share_id=?1 AND installation=?2 AND pool=?3 AND owner=?4 AND seller=?5 AND market=?6
            AND rule_version=1 AND retired_ms IS NULL AND applied_ms IS NOT NULL
          ORDER BY revision DESC LIMIT 1",
            params![
                share.share_id,
                installation,
                share.capacity_pool_id,
                seller.email,
                seller.user_id,
                market
            ],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(raw
        .and_then(|s| serde_json::from_str::<Plan>(&s).ok())
        .filter(|plan| plan.spans(now(), FOREVER).is_ok()))
}

fn owned(
    c: &Connection,
    user: &AuthSession,
    id: &str,
    ts: i64,
) -> Result<(String, ShareDescriptor)> {
    auth::require_live_session_tx(c, user, &time(ts)?)?;
    if !c.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1 AND email_normalized=?2 AND email_verified_at IS NOT NULL AND status='active')",
        params![user.user_id,user.email],|r|r.get::<_,bool>(0))? {return Err(AppError::Forbidden("verified seller required".into()))}
    let item = crate::store::select_shares(c, Some(&user.email), None, Some(id))?
        .pop()
        .ok_or_else(|| AppError::Forbidden("Share owner required".into()))?;
    if item.1.contract_version < 16 || item.1.capacity_pool_id.is_empty() {
        return Err(invalid("TOKEN_MARKET_UPGRADE_REQUIRED"));
    }
    if c.query_row("SELECT EXISTS(SELECT 1 FROM online_client_leases WHERE installation_id=?1 AND released_at IS NULL)",params![item.0],|r|r.get::<_,bool>(0))? {
        return Err(AppError::Forbidden("leased Client".into()))
    }
    Ok(item)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Update {
    operation_id: Uuid,
    config_revision: u64,
    grant_revision: u64,
    schedule_edit: Edit,
}

fn stage(
    c: &Connection,
    user: &AuthSession,
    id: &str,
    market: &str,
    request: &Update,
    grant_expiry: Option<Limits>,
) -> Result<Value> {
    let ts = now();
    let (install, s) = owned(c, user, id, ts)?;
    let op = request.operation_id.to_string();
    let grant_edit = grant_expiry.is_some();
    let fingerprint = hash(encode(&(
        id,
        &install,
        &s.capacity_pool_id,
        market,
        &user.user_id,
        request,
        grant_edit,
        grant_expiry,
    ))?);
    if let Some((fp, revision)) = c
        .query_row(
            "SELECT fingerprint,revision FROM token_market_schedule_versions WHERE operation=?1",
            params![op],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?
    {
        if fingerprint != fp || grant_edit {
            return Err(changed());
        }
        return Ok(json!({"status":"applied","operationId":op,"scheduleRevision":revision}));
    }
    if c.query_row(
        "SELECT EXISTS(SELECT 1 FROM share_edit_requests WHERE id=?1)
        OR EXISTS(SELECT 1 FROM token_market_stop_operations WHERE operation=?1)
        OR EXISTS(SELECT 1 FROM share_settings_edit_tombstones WHERE share_id=?2 AND edit_id=?1)",
        params![op, id],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(changed());
    }
    let grant = s.user_grants.get(market);
    if s.config_revision != request.config_revision
        || grant.map_or(0, |g| g.revision) != request.grant_revision
        || crate::store::get_active_share_edit(c, id)?.is_some()
    {
        return Err(changed());
    }
    if !grant_edit
        && (!grant.is_some_and(|g| g.active && g.role == "token_market")
            || authority::state(c, &install, id, &user.email, market)?.is_some())
    {
        return Err(changed());
    }
    let edit = &request.schedule_edit;
    let old = read(c, &install, &s, market, ts)?;
    if old.revision != edit.expected_schedule_revision {
        return Err(changed());
    }
    let expiry = grant_expiry.map_or(old.expiry, |expires| limit(&s, expires));
    if edit.plan.spans(ts, expiry)?.is_empty() {
        return Err(invalid("schedule_no_coverage"));
    }
    let raw = encode(&edit.plan)?;
    let revision=c.query_row("SELECT coalesce(max(revision),0)+1 FROM token_market_schedule_versions WHERE share_id=?1",params![id],|r|r.get::<_,i64>(0))?.max(old.revision+1);
    let check = digest(
        &raw,
        id,
        revision,
        &install,
        &s.capacity_pool_id,
        &user.user_id,
        market,
    );
    c.execute("UPDATE token_market_schedule_versions SET superseded_ms=?2 WHERE share_id=?1 AND superseded_ms IS NULL AND retired_ms IS NULL",params![id,ts])?;
    c.execute("INSERT INTO token_market_schedule_versions(operation,share_id,revision,installation,market,owner,seller,pool,
       plan_json,tzdb,rule_version,fingerprint,grant_edit,created_ms,applied_ms)
       VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,1,?11,?12,?13,?14)",
       params![op,id,revision,install,market,user.email,user.user_id,s.capacity_pool_id,raw,jiff_tzdb::VERSION,fingerprint,grant_edit,ts,(!grant_edit).then_some(ts)])?;
    c.execute(
        "INSERT INTO token_market_schedules(share_id,revision,digest) VALUES(?1,?2,?3)
        ON CONFLICT(share_id) DO UPDATE SET revision=excluded.revision,digest=excluded.digest",
        params![id, revision, check],
    )?;
    audit(
        c,
        &user.user_id,
        if grant_edit {
            "schedule_pending"
        } else {
            "schedule_applied"
        },
        id,
        json!({"operation":op,"previous":old.revision,"revision":revision}),
        ts,
    )?;
    Ok(
        json!({"status":if grant_edit{"pending"}else{"applied"},"operationId":op,"scheduleRevision":revision}),
    )
}

pub(crate) fn stage_grant(
    c: &Connection,
    user: &AuthSession,
    id: &str,
    market: &str,
    input: Update,
    expiry: Limits,
) -> Result<()> {
    stage(c, user, id, market, &input, Some(expiry))?;
    Ok(())
}

impl Update {
    pub(crate) fn new(
        operation_id: Uuid,
        config_revision: u64,
        grant_revision: u64,
        schedule_edit: Edit,
    ) -> Self {
        Self {
            operation_id,
            config_revision,
            grant_revision,
            schedule_edit,
        }
    }
}

/// Called in both the direct RPC and delayed receipt transactions, after
/// descriptor validation. A superseded, stopped or mismatched edit stays closed.
pub(crate) fn acknowledge(c: &Connection, edit: &ShareEditView, market: &str) -> Result<()> {
    let Some((seller,rev))=c.query_row("SELECT v.seller,v.revision FROM token_market_schedule_versions v
        JOIN token_market_schedules h ON h.share_id=v.share_id AND h.revision=v.revision
        JOIN shares s ON s.share_id=v.share_id AND s.installation_id=v.installation AND s.capacity_pool_id=v.pool AND s.owner_email=v.owner COLLATE NOCASE
        JOIN users u ON u.email_normalized=v.owner AND u.id=v.seller AND u.email_verified_at IS NOT NULL AND u.status='active'
        WHERE v.operation=?1 AND v.installation=?2 AND v.share_id=?3 AND v.market=?4 AND v.owner=?5 AND v.grant_edit=1
        AND v.applied_ms IS NULL AND v.retired_ms IS NULL AND v.superseded_ms IS NULL",
        params![edit.id,edit.installation_id,edit.share_id,market,edit.created_by_email],|r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))).optional()? else {return Ok(())};
    if authority::state(
        c,
        &edit.installation_id,
        &edit.share_id,
        &edit.created_by_email,
        market,
    )?
    .is_some()
    {
        return Ok(());
    }
    let Some((_, s)) = crate::store::matching_share(c, &edit.share_id, market)?.pop() else {
        return Ok(());
    };
    if crate::store::validate_returned_share_against_patch(&edit.patch, &s).is_err()
        || s.contract_version < 16
    {
        return Ok(());
    }
    let ts = now();
    c.execute(
        "UPDATE token_market_schedule_versions SET applied_ms=?2 WHERE operation=?1",
        params![edit.id, ts],
    )?;
    audit(
        c,
        &seller,
        "schedule_applied",
        &edit.share_id,
        json!({"operation":edit.id,"revision":rev}),
        ts,
    )?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Preview {
    plan: Plan,
    expires_at: Option<i64>,
    share_expires_at_ms: Option<i64>,
    #[serde(default)]
    use_grant: bool,
}

pub(super) async fn preview(
    State(s): State<crate::ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(draft): Json<Preview>,
) -> Result<Json<Value>> {
    let user = auth::write_session(&s, &h).await?;
    let c = s.store.conn.lock().await;
    let ts = now();
    let (_, share) = owned(&c, &user, &id, ts)?;
    let expires = if draft.use_grant {
        share
            .user_grants
            .get(s.store.market_email.as_str())
            .and_then(|g| g.policy.expires_at)
    } else {
        draft.expires_at
    };
    let expiry = limit(
        &share,
        Limits {
            grant: expires,
            share: draft.share_expires_at_ms,
        },
    );
    let spans = draft.plan.spans(ts, expiry)?;
    let mut data = StateView {
        revision: 0,
        plan: Some(draft.plan),
        expiry,
        problem: None,
        spans,
    }
    .summary(ts);
    data["serverNowMs"] = json!(ts);
    Ok(Json(data))
}

pub(super) async fn update(
    State(s): State<crate::ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Update>,
) -> Result<Json<Value>> {
    let user = auth::write_session(&s, &h).await?;
    let result = {
        let c = s.store.conn.lock().await;
        atomic(&c, |c| {
            stage(c, &user, &id, &s.store.market_email, &input, None)
        })?
    };
    *s.store.token_market_catalog.lock().await = None;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Grant {
    patch: crate::models::ShareSettingsPatch,
    base_config_revision: u64,
    operation_id: Uuid,
    schedule_edit: Edit,
}

// A distinct endpoint prevents older Routers ignoring a restrictive field.
pub(super) async fn grant(
    State(s): State<crate::ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Grant>,
) -> Result<Json<crate::models::ShareSettingsUpdateResponse>> {
    let user = auth::write_session(&s, &h).await?;
    let result = crate::api::update_share_with_schedule(
        &s,
        &id,
        &user.email,
        crate::models::ShareSettingsUpdateRequest {
            patch: input.patch,
            base_config_revision: Some(input.base_config_revision),
            operation_id: Some(input.operation_id),
        },
        Some((&user, input.schedule_edit)),
    )
    .await?;
    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    const MARKET: &str = "token@router.test";
    const AT: i64 = 1_800_000_000_000;
    fn sample() -> ShareDescriptor {
        serde_json::from_value(json!({"shareId":"a","shareName":"A","ownerEmail":"owner@example.test",
          "subdomain":"a--b","capacityPoolId":"p","contractVersion":16,"appType":"codex","tokenLimit":-1,
          "tokensUsed":0,"requestsCount":0,"shareStatus":"active","createdAt":"2026-01-01T00:00:00Z","expiresAt":"2099-01-01T00:00:00Z"})).unwrap()
    }
    #[test]
    fn joint_changes_use_the_proposed_share_and_grant_deadlines() {
        let mut share = sample();
        share.expires_at = time(AT).unwrap();
        for (grant, proposed, expected) in [
            (None, None, AT),
            (Some(AT + 100), Some(AT + 200), AT + 100),
            (Some(AT + 100), Some(AT - 200), AT - 200),
            (None, Some(AT + 200), AT + 200),
        ] {
            assert_eq!(
                limit(
                    &share,
                    Limits {
                        grant,
                        share: proposed
                    }
                ),
                expected
            );
        }
    }
    #[test]
    fn malformed_or_unconfirmed_schedules_cannot_fall_back_to_unrestricted_supply() {
        let c = crate::test_support::database().unwrap();
        auth::test_session(&c, "owner");
        let mut share = sample();
        let read_at = |s: &ShareDescriptor, ts| read(&c, "i", s, MARKET, ts).unwrap();
        assert_eq!(read_at(&share, AT).window(AT).unwrap().revision, 0);
        let raw = encode(&Plan::Once {
            time_zone: "UTC".into(),
            start_ms: AT,
            end_ms: AT + 1000,
        })
        .unwrap();
        let check = digest(&raw, "a", 1, "i", "p", "owner", MARKET);
        c.execute(
            "INSERT INTO token_market_schedules VALUES('a',1,?1)",
            params![check],
        )
        .unwrap();
        assert!(read_at(&share, AT).window(AT).is_none());
        c.execute("INSERT INTO token_market_schedule_versions(operation,share_id,revision,installation,market,owner,seller,pool,
          plan_json,tzdb,rule_version,fingerprint,grant_edit,created_ms) VALUES('op','a',1,'i',?1,'owner@example.test','owner','p',?2,'test',1,'hash',1,?3)",params![MARKET,raw,AT]).unwrap();
        assert_eq!(read_at(&share, AT).reason(AT), Some("schedule_unconfirmed"));
        c.execute(
            "UPDATE token_market_schedule_versions SET applied_ms=?1",
            params![AT],
        )
        .unwrap();
        assert_eq!(
            read_at(&share, AT - 1).reason(AT - 1),
            Some("schedule_waiting")
        );
        let w = read_at(&share, AT).window(AT).unwrap();
        assert_eq!(w.deadline(AT + 3000), AT + 1000);
        assert_eq!(w.deadline(AT + 100), AT + 100);
        assert_eq!(
            read_at(&share, AT + 1000).reason(AT + 1000),
            Some("schedule_ended")
        );
        share.config_revision += 1;
        assert_eq!(read_at(&share, AT).window(AT), Some(w));
        share.capacity_pool_id = "changed".into();
        let other = read_at(&share, AT);
        assert!(other.plan.is_none() && other.window(AT).is_none());
        share.capacity_pool_id = "p".into();
        c.execute("DELETE FROM token_market_schedules", []).unwrap();
        assert!(read_at(&share, AT).window(AT).is_none());
        c.execute(
            "INSERT INTO token_market_schedules VALUES('a',1,?1)",
            params![check],
        )
        .unwrap();
        c.execute(
            "UPDATE token_market_schedule_versions SET plan_json=?1",
            params![r#"{"mode":"always"}"#],
        )
        .unwrap();
        assert_eq!(read_at(&share, AT).reason(AT), Some("schedule_invalid"));
    }
}
