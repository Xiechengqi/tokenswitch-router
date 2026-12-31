//! Seller-initiated review requests for self-entered custom sources. A request
//! never admits supply; it only queues work for the Owner and is closed by the
//! existing verification decision, a decline, a withdrawal, or identity change.
use super::*;
use crate::{
    ServerState, market_finance_auth as auth,
    models::{AuthSession, ShareDescriptor as Share, ShareProviderModelPolicy as Policy},
};
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use std::collections::BTreeSet;

pub(super) const RETRY_AFTER_MS: i64 = 24 * 3_600_000;
const OPEN_LIMIT: i64 = 5;

#[derive(Debug)]
pub(super) struct Request {
    id: String,
    share_id: String,
    seller: String,
    identity: String,
    models: Vec<String>,
    note: String,
    created_ms: i64,
    closed_ms: Option<i64>,
    outcome: Option<String>,
    reason: String,
}

fn row(r: &crate::db::Row<'_>) -> crate::db::Result<Request> {
    Ok(Request {
        id: r.get(0)?,
        share_id: r.get(1)?,
        seller: r.get(2)?,
        identity: r.get(3)?,
        models: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
        note: r.get(5)?,
        created_ms: r.get(6)?,
        closed_ms: r.get(7)?,
        outcome: r.get(8)?,
        reason: r.get(9)?,
    })
}

const REQUEST_COLUMNS: &str =
    "id,share_id,seller,identity,models,note,created_ms,closed_ms,outcome,reason";

fn open_for_share(c: &Connection, share: &str) -> Result<Option<Request>> {
    Ok(c.batch_row(crate::db::By::Share,
        &format!(
            "SELECT {REQUEST_COLUMNS},share_id FROM token_source_requests WHERE share_id IN (SELECT value FROM json_each(?1)) AND closed_ms IS NULL"
        ),
        params![share],
        |r| row(r),
    )
    .optional()?)
}

fn open_by_id(c: &Connection, id: &str) -> Result<Option<Request>> {
    Ok(c.query_row(
        &format!(
            "SELECT {REQUEST_COLUMNS} FROM token_source_requests WHERE id=?1 AND closed_ms IS NULL"
        ),
        params![id],
        |r| row(r),
    )
    .optional()?)
}

fn latest_closed(c: &Connection, share: &str) -> Result<Option<Request>> {
    Ok(c.batch_row(crate::db::By::Share,
        &format!(
            "SELECT {REQUEST_COLUMNS},share_id FROM token_source_requests WHERE share_id IN (SELECT value FROM json_each(?1)) AND closed_ms IS NOT NULL ORDER BY closed_ms DESC"
        ),
        params![share],
        |r| row(r),
    )
    .optional()?)
}

/// Closing always clears the Owner's to-do, whoever or whatever closed it.
fn close(c: &Connection, id: &str, outcome: &str, reason: &str, ts: i64) -> Result<()> {
    c.execute(
        "UPDATE token_source_requests SET closed_ms=?3,outcome=?2,reason=?4 WHERE id=?1 AND closed_ms IS NULL",
        params![id, outcome, ts, reason],
    )?;
    signal(c, id, json!({"outcome": outcome}), true, ts)
}

pub(super) fn stale_tx(c: &Connection, share: &str, key: &str, ts: i64) -> Result<()> {
    if let Some(r) = open_for_share(c, share)?.filter(|r| r.identity == key) {
        close(c, &r.id, "stale", "", ts)?;
    }
    Ok(())
}

pub(super) fn pending(c: &Connection, share: &str, seller: &str, key: &str) -> Result<bool> {
    Ok(open_for_share(c, share)?.is_some_and(|r| r.seller == seller && r.identity == key))
}

fn signal(c: &Connection, id: &str, details: Value, resolved: bool, ts: i64) -> Result<()> {
    crate::market_notifications::owner_signal_tx(
        c,
        "token_source_review_requested",
        "token_source_request",
        id,
        details,
        &time(ts)?,
        resolved,
    )
}

fn custom_apis(s: &Share) -> Vec<Api> {
    Api::ALL
        .into_iter()
        .filter(|a| {
            a.enabled(s)
                && a.capability(s)
                    .is_some_and(|x| x.supplier == admission::VERIFIED)
        })
        .collect()
}

/// Fixed upstream model names of the installed custom binding, for form defaults.
pub(super) fn fixed_models(s: &Share) -> Vec<String> {
    custom_apis(s)
        .into_iter()
        .filter_map(|a| match a.provider(s)?.model_policy.as_ref()? {
            Policy::Single { upstream_model } => Some(upstream_model.clone()),
            Policy::Passthrough { .. } => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn serves(s: &Share, model: &str) -> bool {
    custom_apis(s).into_iter().any(|a| {
        a.provider(s)
            .is_some_and(|p| p.enabled && supply::allowed(model, p))
    })
}

fn plain_text(raw: &str, field: &str, required: bool) -> Result<String> {
    let text = raw.trim();
    if (required && text.is_empty()) || text.chars().count() > 300 {
        return Err(invalid(if required {
            "a reason of 1-300 characters is required"
        } else {
            "the note may use at most 300 characters"
        }));
    }
    let hidden = text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    });
    // A word shaped like a key, not "risk-free" or "the bearer of".
    let key_like = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .scan(false, |after_bearer, word| {
            let lower = word.to_ascii_lowercase();
            let hit =
                lower.starts_with("sk-") && word.len() >= 12 || *after_bearer && word.len() >= 16;
            *after_bearer = lower == "bearer";
            Some(hit)
        })
        .any(|hit| hit);
    if hidden || key_like {
        return Err(invalid(&format!(
            "the {field} looks like it contains an API key or hidden markup; remove secrets and use plain text"
        )));
    }
    Ok(text.into())
}

fn view_row(open: Option<Request>, closed: Option<Request>, key: &str) -> Option<Value> {
    if let Some(r) = open.filter(|r| r.identity == key) {
        return Some(json!({"state":"open","createdMs":r.created_ms,"reason":null,"retryMs":null}));
    }
    let r = closed.filter(|r| r.identity == key && r.outcome.as_deref() == Some("declined"))?;
    Some(
        json!({"state":"declined","createdMs":r.created_ms,"reason":r.reason,"retryMs":r.closed_ms.unwrap_or_default()+RETRY_AFTER_MS}),
    )
}

/// The seller-visible request state for the identity installed right now.
pub(super) fn view(
    c: &Connection,
    seller: &str,
    install: &str,
    s: &Share,
    market: &str,
) -> Result<Option<Value>> {
    let Some(key) = admission::identity(install, s, market) else {
        return Ok(None);
    };
    Ok(view_row(
        open_for_share(c, &s.share_id)?.filter(|r| r.seller == seller),
        latest_closed(c, &s.share_id)?.filter(|r| r.seller == seller),
        &key,
    ))
}

pub(super) fn ask_tx(
    c: &Connection,
    user: &AuthSession,
    install: &str,
    s: &Share,
    market: &str,
    input: Ask,
    ts: i64,
) -> Result<Value> {
    let source = admission::Source::load(c, install, s, market)?;
    match source.waiting(s, ts) {
        "verification_required" | "verification_expired" | "verification_revoked" => (),
        "market_waiting" if source.expiring(ts) => (),
        _ => return Err(invalid("this source is not due for review")),
    }
    let key = admission::identity(install, s, market)
        .ok_or_else(|| invalid("no eligible custom source for this Share"))?;
    let note = plain_text(&input.note, "note", false)?;
    let models = input
        .models
        .iter()
        .map(|m| m.trim().to_owned())
        .collect::<BTreeSet<_>>();
    if models.is_empty()
        || models.len() > 20
        || models.len() != input.models.len()
        || models
            .iter()
            .any(|m| !control::valid_model_id(m) || !serves(s, m))
    {
        return Err(invalid(
            "choose 1-20 distinct models this custom source can serve",
        ));
    }
    if let Some(open) = open_for_share(c, &s.share_id)? {
        if open.identity == key && open.seller == user.user_id {
            return Ok(
                json!({"request":{"id":open.id,"state":"open","createdMs":open.created_ms},"existing":true}),
            );
        }
        close(c, &open.id, "stale", "", ts)?;
    }
    if let Some(old) = latest_closed(c, &s.share_id)?
        .filter(|r| r.identity == key && r.outcome.as_deref() == Some("declined"))
    {
        let retry = old.closed_ms.unwrap_or_default() + RETRY_AFTER_MS;
        if ts < retry {
            return Err(AppError::Conflict(format!(
                "this source was declined; ask again after {retry}"
            )));
        }
    }
    let count: i64 = c.query_row(
        "SELECT COUNT(*) FROM token_source_requests WHERE seller=?1 AND closed_ms IS NULL",
        params![user.user_id],
        |r| r.get(0),
    )?;
    if count >= OPEN_LIMIT {
        return Err(AppError::Conflict(
            "at most 5 open source review requests per seller".into(),
        ));
    }
    let id = Uuid::new_v4().to_string();
    let models = models.into_iter().collect::<Vec<_>>();
    c.execute(
        "INSERT INTO token_source_requests(id,share_id,seller,market,identity,models,note,created_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id,s.share_id,user.user_id,market,key,encode(&models)?,note,ts],
    )?;
    audit(
        c,
        &user.user_id,
        "request_source_review",
        &s.share_id,
        json!({"request":id,"models":models}),
        ts,
    )?;
    signal(
        c,
        &id,
        json!({"summary":format!("{} asks for custom source review: {} ({} models)",user.email,s.subdomain,models.len()),
            "shareId":s.share_id,"subdomain":s.subdomain,"seller":user.email,"modelCount":models.len()}),
        false,
        ts,
    )?;
    Ok(json!({"request":{"id":id,"state":"open","createdMs":ts},"existing":false}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Ask {
    pub(super) models: Vec<String>,
    #[serde(default)]
    pub(super) note: String,
}

pub(super) async fn ask(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(share): Path<String>,
    Json(input): Json<Ask>,
) -> Result<Json<Value>> {
    let user = auth::write_session(&state, &h).await?;
    state.store.check_non_market_email(&user.email)?;
    let c = state.store.conn.lock().await;
    let ts = now();
    let reply = atomic(&c, |c| {
        let (install, share) = schedule::owned(c, &user, &share, ts)?;
        ask_tx(
            c,
            &user,
            &install,
            &share,
            &state.store.market_email,
            input,
            ts,
        )
    })?;
    Ok(Json(reply))
}

pub(super) async fn withdraw(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(share): Path<String>,
) -> Result<Json<Value>> {
    let user = auth::write_session(&state, &h).await?;
    state.store.check_non_market_email(&user.email)?;
    let c = state.store.conn.lock().await;
    let ts = now();
    atomic(&c, |c| {
        let (_, share) = schedule::owned(c, &user, &share, ts)?;
        withdraw_tx(c, &user.user_id, &share.share_id, ts)
    })?;
    Ok(Json(json!({"ok":true})))
}

pub(super) fn withdraw_tx(c: &Connection, seller: &str, share: &str, ts: i64) -> Result<()> {
    let Some(open) = open_for_share(c, share)?.filter(|r| r.seller == seller) else {
        return Err(AppError::Conflict("no open review request".into()));
    };
    close(c, &open.id, "withdrawn", "", ts)?;
    audit(
        c,
        seller,
        "withdraw_source_review",
        share,
        json!({"request":open.id}),
        ts,
    )?;
    Ok(())
}

/// Close the Share's open request when an Owner verification decision commits.
/// An identity mismatch cannot become an approval; it is stale evidence instead.
/// `renewed_until` is set when the earlier check was still valid.
pub(super) fn approve_tx(
    c: &Connection,
    s: &Share,
    identity: &str,
    renewed_until: Option<i64>,
    ts: i64,
) -> Result<()> {
    let Some(open) = open_for_share(c, &s.share_id)? else {
        return Ok(());
    };
    let approved = open.identity == identity;
    close(
        c,
        &open.id,
        if approved { "approved" } else { "stale" },
        "",
        ts,
    )?;
    if approved {
        crate::market_notifications::enqueue_user_notification_tx(
            c,
            "provider",
            &open.seller,
            "token_source_verified",
            "token_source_request",
            &open.id,
            &format!("token-source-request:{}:approved", open.id),
            json!({"role":"provider","shareId":s.share_id,"share":s.subdomain,"notificationObjectId":s.share_id,"validUntilMs":renewed_until}),
            &time(ts)?,
        )?;
    }
    Ok(())
}

fn seller_email(c: &Connection, id: &str) -> Result<String> {
    Ok(c.query_row(
        "SELECT email_normalized FROM users WHERE id=?1",
        params![id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()?
    .flatten()
    .unwrap_or_default())
}

// The to-do count is uncapped and read-only. Only the review queue retires stale rows.
fn requests(
    c: &Connection,
    market: &str,
    close_at: Option<i64>,
    mut visit: impl FnMut(Request, Share) -> Result<()>,
) -> Result<()> {
    let rows = c
            .prepare(&format!(
                "SELECT {REQUEST_COLUMNS} FROM token_source_requests WHERE market=?1 AND closed_ms IS NULL ORDER BY created_ms"
            ))?
            .query_map(params![market], |r| row(r))?
            .collect::<crate::db::Result<Vec<_>>>()?;
    for r in rows {
        let item = match crate::store::observed_shares(c, None, Some(&r.share_id)) {
            Err(e) if e.code() == Some("share_unavailable") => continue,
            result => result?.pop(),
        };
        if let Some((install, share)) = item
            && admission::identity(&install, &share, market).as_ref() == Some(&r.identity)
        {
            visit(r, share)?;
        } else if let Some(ts) = close_at {
            close(c, &r.id, "stale", "", ts)?;
        }
    }
    Ok(())
}

pub(super) fn requested_shares(c: &Connection, market: &str) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    requests(c, market, None, |r, _| {
        ids.insert(r.share_id);
        Ok(())
    })?;
    Ok(ids)
}

pub(super) fn queue(c: &Connection, market: &str, ts: i64) -> Result<Vec<Value>> {
    atomic(c, |c| {
        let mut items = Vec::new();
        requests(c, market, Some(ts), |r, share| {
            if items.len() < 100 {
                items.push(json!({"id":r.id,"shareId":r.share_id,"subdomain":share.subdomain,"seller":seller_email(c,&r.seller)?,
                "models":r.models,"note":r.note,"createdMs":r.created_ms,"apis":custom_apis(&share)}));
            }
            Ok(())
        })?;
        Ok(items)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Decline {
    pub(super) reason: String,
}

pub(super) fn decline_tx(
    c: &Connection,
    actor: &AuthSession,
    id: &str,
    input: Decline,
    ts: i64,
) -> Result<()> {
    let reason = plain_text(&input.reason, "reason", true)?;
    let Some(open) = open_by_id(c, id)? else {
        return Err(AppError::Conflict("review request is closed".into()));
    };
    close(c, &open.id, "declined", &reason, ts)?;
    let valid_until = admission::Review::load(c, &open.share_id)?.valid_until(&open.identity, ts);
    let email = seller_email(c, &open.seller)?;
    let share = crate::store::select_shares(c, Some(&email), None, Some(&open.share_id))?
        .pop()
        .map(|(_, s)| s.subdomain)
        .unwrap_or_else(|| open.share_id.clone());
    audit(
        c,
        &actor.user_id,
        "decline_source_request",
        &open.share_id,
        json!({"request":open.id,"reason":reason}),
        ts,
    )?;
    crate::market_notifications::enqueue_user_notification_tx(
        c,
        "provider",
        &open.seller,
        "token_source_declined",
        "token_source_request",
        &open.id,
        &format!("token-source-request:{}:declined", open.id),
        json!({"role":"provider","shareId":open.share_id,"share":share,"reason":reason,"notificationObjectId":open.share_id,"validUntilMs":valid_until}),
        &time(ts)?,
    )?;
    Ok(())
}

pub(super) async fn decline(
    State(state): State<ServerState>,
    h: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Decline>,
) -> Result<Json<Value>> {
    let actor = auth::write_owner_session(&state, &h).await?;
    let c = state.store.conn.lock().await;
    let ts = now();
    atomic(&c, |c| {
        auth::require_live_session_tx(c, &actor, &time(ts)?)?;
        decline_tx(c, &actor, &id, input, ts)
    })?;
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
#[tokio::test]
async fn queue_defers_corrupt_rows_but_retires_a_changed_identity() {
    use crate::store::{
        AppStore,
        tests::{insert_installation, insert_share},
    };
    let store = AppStore::new_in_memory_for_tests().unwrap();
    insert_installation(&store, "sample").await;
    for id in ["sample-auth", "sample-provider", "sample-changed"] {
        insert_share(&store, "sample", id, id, "active").await;
    }
    let c = store.conn.lock().await;
    c.execute(
        "UPDATE shares SET user_grants_json='{' WHERE share_id='sample-auth'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE shares SET app_providers_json='{' WHERE share_id='sample-provider'",
        [],
    )
    .unwrap();
    for id in ["sample-auth", "sample-provider", "sample-changed"] {
        c.execute("INSERT INTO token_source_requests(id,share_id,seller,market,identity,models,note,created_ms)
            VALUES(?1,?1,'sample','market@example.com','old','[]','sample',1)",params![id]).unwrap();
    }
    queue(&c, "market@example.com", 1000).unwrap();
    let open:String=c.query_row("SELECT group_concat(share_id) FROM (SELECT share_id FROM token_source_requests WHERE closed_ms IS NULL ORDER BY share_id)",[],|r|r.get(0)).unwrap();
    assert_eq!(open, "sample-auth,sample-provider");
}
