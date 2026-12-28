//! Buyer-controlled inspection. Only masked metadata crosses the scan boundary.
mod scan;
#[cfg(test)]
mod tests;

use crate::{
    db::{Connection, OptionalExtension, TransactionBehavior, params},
    error::AppError,
    market_notifications,
    store::AppStore,
};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};

const LIMIT: usize = 200;
const DAY: i64 = 86_400_000;

#[derive(Clone)]
struct Hit {
    kind: &'static str,
    masked: String,
    tags: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct Exposure {
    user: String,
    seller: String,
    recipient: String,
    target: String,
    hits: Vec<Hit>,
}

fn blocking(c: &Connection, user: &str) -> Result<bool, AppError> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM secret_protection WHERE user_id=?1 AND block=1)",
        params![user],
        |r| r.get(0),
    )?)
}

fn reject(path: &str, hits: &[Hit]) -> Response {
    let keys = hits
        .iter()
        .take(5)
        .map(|h| format!("{} ({})", h.kind, h.masked))
        .collect::<Vec<_>>()
        .join(", ");
    let message = format!(
        "发现密钥 {keys}，请求未发送。请从上下文中移除密钥或新开会话，不要自动重试。 Request blocked. Remove the listed keys from context or start a new session. Do not retry automatically."
    );
    let status = StatusCode::BAD_REQUEST;
    let mut body = crate::key_errors::protocol_body(
        path,
        status,
        json!({"code":"secret_detected","message":message,"retryable":false}),
    );
    body["error"]["retryable"] = json!(false);
    let mut r = (
        status,
        [
            ("x-should-retry", "false"),
            ("x-share-router-error", "true"),
            ("x-tokenswitch-error-scope", "router"),
            ("x-tokenswitch-error-code", "secret_detected"),
            ("cache-control", "no-store"),
        ],
        Json(body),
    )
        .into_response();
    r.extensions_mut()
        .insert(crate::proxy_request_body::LocalIngressFailure);
    r
}

pub(crate) async fn share(
    store: &AppStore,
    user: &str,
    share: &str,
    path: &str,
    body: Bytes,
) -> Result<Option<Exposure>, Response> {
    let hits = scan::inspect(store, body)
        .await
        .map_err(IntoResponse::into_response)?;
    if hits.is_empty() {
        return Ok(None);
    }
    let c = store.conn.lock().await;
    let (seller, target): (String, String) = c
        .query_row(
            "SELECT COALESCE(u.id,''), COALESCE(NULLIF(s.subdomain,''),s.share_id)
         FROM shares s LEFT JOIN users u ON u.email_normalized=s.owner_email COLLATE NOCASE
         WHERE s.share_id=?1",
            params![share],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(AppError::from)
        .map_err(IntoResponse::into_response)?;
    if user == seller {
        return Ok(None);
    }
    if blocking(&c, user).map_err(IntoResponse::into_response)? {
        return Err(reject(path, &hits));
    }
    Ok(Some(Exposure {
        user: user.into(),
        seller,
        recipient: format!("share:{share}"),
        target,
        hits,
    }))
}

pub(crate) async fn market(
    store: &AppStore,
    user: &str,
    path: &str,
    body: Bytes,
) -> Result<bool, Response> {
    let hits = scan::inspect(store, body)
        .await
        .map_err(IntoResponse::into_response)?;
    if hits.is_empty() {
        return Ok(false);
    }
    if blocking(&*store.conn.lock().await, user).map_err(IntoResponse::into_response)? {
        return Err(reject(path, &hits));
    }
    Ok(true)
}

// A fallback supplier may receive fewer items than the original supplier.
pub(crate) async fn supplier(
    store: &AppStore,
    user: &str,
    seller: &str,
    supplier: &str,
    body: Bytes,
) -> Result<Option<Exposure>, AppError> {
    let hits = scan::inspect(store, body).await?;
    Ok((!hits.is_empty()).then(|| Exposure {
        user: user.into(),
        seller: seller.into(),
        recipient: format!("supplier:{supplier}"),
        target: supplier.into(),
        hits,
    }))
}

impl Exposure {
    // The HTTP transport polls this only after connecting. A local refusal,
    // expired permit, cancelled queue or connect failure never polls the body.
    pub(crate) fn outgoing(self, store: AppStore, bytes: Bytes) -> reqwest::Body {
        use http_body_util::{BodyExt, Full};
        let mut pending = Some((self, store));
        reqwest::Body::wrap(Full::new(bytes).map_frame(move |frame| {
            let (event, store) = pending.take().expect("Full has one frame");
            tokio::spawn(async move {
                if event.record(&store, Utc::now()).await.is_err() {
                    tracing::warn!("could not record a secret exposure");
                }
            });
            frame
        }))
    }

    async fn record(&self, store: &AppStore, now: DateTime<Utc>) -> Result<(), AppError> {
        let mut cache = store.exposures.lock().await;
        let mut fresh = Vec::new();
        for h in &self.hits {
            let key = (
                self.user.clone(),
                h.tags[0].clone(),
                self.recipient.clone(),
                self.seller.clone(),
            );
            if let Some(p) = cache.get_mut(&key) {
                p.count += 1;
                p.last = now.timestamp_millis();
            } else {
                fresh.push((key, h));
            }
        }
        if fresh.is_empty() {
            return Ok(());
        }
        let c = store.conn.lock().await;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seller = tx
            .query_row(
                "SELECT id,display_name FROM market_provider_profiles WHERE user_id=?1",
                params![&self.seller],
                |r| {
                    Ok(crate::market_providers::public_provider_display_name(
                        &r.get::<_, String>(0)?,
                        &r.get::<_, String>(1)?,
                    ))
                },
            )
            .optional()?
            .unwrap_or_else(|| crate::market_provider_identity::default_display_name(&self.seller));
        let mut added = Vec::new();
        let mut notify = false;
        for (key, h) in fresh {
            if let Some((id, first)) = self.save(&tx, h, &seller, now.timestamp_millis())? {
                notify |= first;
                added.push((key, id));
            }
        }
        if notify {
            digest(&tx, &self.user, now, now.timestamp_millis() / DAY, true)?;
        }
        tx.commit()?;
        for (key, id) in added {
            cache.insert(
                key.clone(),
                Pending {
                    id,
                    count: 0,
                    last: 0,
                },
            );
            tokio::spawn(flush(store.clone(), key, id));
        }
        Ok(())
    }

    fn save(
        &self,
        c: &Connection,
        h: &Hit,
        seller: &str,
        now: i64,
    ) -> Result<Option<(i64, bool)>, AppError> {
        for tag in &h.tags {
            if let Some((id,resolved)) = c.query_row(
                "SELECT id,resolved FROM secret_exposures WHERE user_id=?1 AND fingerprint=?2 AND recipient=?3 AND seller_id=?4",
                params![self.user,tag,self.recipient,self.seller], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))).optional()? {
                if !resolved {
                    c.execute("UPDATE secret_exposures SET last_ms=?2,hits=hits+1,fingerprint=?3 WHERE id=?1",
                        params![id,now,h.tags[0]])?;
                    return Ok(Some((id,false)));
                }
                c.execute("DELETE FROM secret_exposures WHERE id=?1", params![id])?;
                break;
            }
        }
        let count: i64 = c.query_row(
            "SELECT COUNT(*) FROM secret_exposures WHERE user_id=?1",
            params![&self.user],
            |r| r.get(0),
        )?;
        if count >= LIMIT as i64 && c.execute("DELETE FROM secret_exposures WHERE id=(
            SELECT id FROM secret_exposures WHERE user_id=?1 AND resolved=1 ORDER BY last_ms,id LIMIT 1)", params![&self.user])? == 0 {
            return Ok(None);
        }
        let id = c.query_row("INSERT INTO secret_exposures(user_id,kind,masked,fingerprint,recipient,seller_id,seller,target,first_ms,last_ms)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9) RETURNING id",
            params![self.user,h.kind,h.masked,h.tags[0],self.recipient,self.seller,seller,self.target,now], |r|r.get(0))?;
        Ok(Some((id, true)))
    }
}

type Key = (String, String, String, String);
pub(crate) type Cache = tokio::sync::Mutex<HashMap<Key, Pending>>;
pub(crate) struct Pending {
    id: i64,
    last: i64,
    count: i64,
}

// Keep the pending delta visible in the account view, even in the first hour.
async fn flush(store: AppStore, key: Key, id: i64) {
    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let mut cache = store.exposures.lock().await;
        let Some(p) = cache.get_mut(&key).filter(|p| p.id == id) else {
            return;
        };
        if p.count == 0 {
            cache.remove(&key);
            return;
        }
        if store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE secret_exposures SET last_ms=?2,hits=hits+?3 WHERE id=?1 AND resolved=0",
                params![id, p.last, p.count],
            )
            .is_ok()
        {
            p.count = 0;
        }
    }
}

// Rebuild the single UTC-day notification from the unresolved rows. A later
// discovery updates the bell and queued mail without sending repeated mail.
fn digest(
    c: &Connection,
    user: &str,
    now: DateTime<Utc>,
    day: i64,
    new: bool,
) -> Result<(), AppError> {
    let key = format!("secret_exposed:{user}:{day}");
    let items = c.prepare("SELECT id,kind,masked,seller,target,recipient LIKE 'share:%'
        FROM secret_exposures WHERE user_id=?1 AND resolved=0 AND first_ms/?2=?3 ORDER BY id DESC")?
        .query_map(params![user,DAY,day], |r| Ok(json!({
            "id":r.get::<_,i64>(0)?, "kind":r.get::<_,String>(1)?, "masked":r.get::<_,String>(2)?,
            "seller":r.get::<_,String>(3)?, "target":r.get::<_,String>(4)?, "share":r.get::<_,bool>(5)?
        })))?.collect::<Result<Vec<_>,_>>()?;
    if items.is_empty() {
        c.execute(
            "UPDATE market_notification_outbox SET delivered_channels='superseded',
            status='suppressed',dedupe_key=id,payload_json='{}',read_at=?2 WHERE dedupe_key=?1",
            params![key, now.to_rfc3339()],
        )?;
        return Ok(());
    }
    let token = items.iter().any(|i| {
        i["masked"]
            .as_str()
            .is_some_and(|s| s.starts_with("tm_live_"))
    });
    let share_key = items.iter().any(|i| {
        i["kind"] == "TokenSwitch"
            && !i["masked"]
                .as_str()
                .unwrap_or_default()
                .starts_with("tm_live_")
    });
    let payload = json!({"items":items,"tokenMarket":token,"shareKey":share_key});
    if c.execute(
        "UPDATE market_notification_outbox SET payload_json=?2,
        status=CASE WHEN status='claimed' THEN 'queued' ELSE status END,
        claimed_by=NULL,claim_expires_at=NULL,
        read_at=CASE WHEN ?3 THEN NULL ELSE read_at END WHERE dedupe_key=?1",
        params![key, payload.to_string(), new],
    )? == 0
        && new
    {
        market_notifications::enqueue_user_notification_tx(
            c,
            "buyer",
            user,
            "secret_exposed",
            "secret_exposure",
            &day.to_string(),
            &key,
            payload,
            &now.to_rfc3339(),
        )?;
    }
    Ok(())
}

// The names buyers see in the Token Market, as (Chinese, English).
pub(crate) fn supplier_name(id: &str) -> (String, String) {
    static NAMES: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../frontend/lib/generated/token-market-suppliers.json"
        ))
        .expect("generated supplier names")
    });
    if id == "router_verified" {
        return ("自定义来源".into(), "Custom source".into());
    }
    let en = NAMES[id]["en"].as_str().unwrap_or(id);
    (NAMES[id]["zh"].as_str().unwrap_or(en).into(), en.into())
}

pub(crate) fn copy(payload: &Value) -> market_notifications::LocalizedCopy {
    let entry = market_notifications::kind("secret_exposed").unwrap();
    let items = payload["items"].as_array().map_or(&[][..], Vec::as_slice);
    let (mut zh, mut en) = (Vec::new(), Vec::new());
    if items.len() > 1 {
        zh.push("你的请求把这些密钥发给了卖家，请尽快更换：".to_string());
        en.push("Your requests sent these keys to sellers. Replace them soon:".to_string());
    }
    for item in items.iter().take(5) {
        let field = |k: &str| item[k].as_str().unwrap_or_default();
        let (kind, masked, seller, target) = (
            field("kind"),
            field("masked"),
            field("seller"),
            field("target"),
        );
        let (target_zh, target_en) = if item["share"] == true {
            (format!("Share {target}"), format!("Share {target}"))
        } else {
            let (zh, en) = supplier_name(target);
            (format!("供应商 {zh}"), format!("supplier {en}"))
        };
        let (name_zh, name_en, action_zh, action_en) = match kind {
            "GitHub" => (
                "GitHub Token".into(),
                "GitHub Token".into(),
                "请到 GitHub 更换。".into(),
                "Rotate it on GitHub.".into(),
            ),
            "TokenSwitch" => (
                "TokenSwitch Key".into(),
                "TokenSwitch Key".into(),
                "请立即停用并更换。".into(),
                "Disable and replace it immediately.".into(),
            ),
            "PEM" => (
                "PEM 私钥".into(),
                "PEM private key".into(),
                "请立即更换该私钥。".into(),
                "Replace the private key immediately.".into(),
            ),
            _ => (
                format!("{kind} Key"),
                format!("{kind} Key"),
                format!("请到 {kind} 更换。"),
                format!("Rotate it on {kind}."),
            ),
        };
        if items.len() > 1 {
            zh.push(format!("{name_zh}（{masked}）：{seller} · {target_zh}"));
            en.push(format!("{name_en} ({masked}): {seller} · {target_en}"));
        } else {
            zh.push(format!(
                "你的 {name_zh}（{masked}）随请求发给了卖家 {seller} 的 {target_zh}。{action_zh}"
            ));
            en.push(format!("Your {name_en} ({masked}) was sent with a request to seller {seller}'s {target_en}. {action_en}"));
        }
    }
    if let Some(more) = items.len().checked_sub(5).filter(|n| *n > 0) {
        zh.push(format!("另有 {more} 条记录，请查看账户中的密钥保护。"));
        en.push(format!(
            "See Key protection in your account for {more} more."
        ));
    }
    market_notifications::LocalizedCopy {
        title_zh: entry.subject_zh.into(),
        title_en: entry.subject_en.into(),
        zh: zh.join("\n"),
        en: en.join("\n"),
    }
}

use crate::{ServerState, market_finance_auth::write_session};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
};

pub(crate) async fn list(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let session = write_session(&state, &headers).await?;
    let cache = state.store.exposures.lock().await;
    let data = state.store.with_share_keys(&session, |c,user,_| {
        let rows = c.prepare("SELECT id,kind,masked,seller,target,recipient LIKE 'share:%',first_ms,last_ms,hits
            FROM secret_exposures WHERE user_id=?1 AND resolved=0 ORDER BY last_ms DESC")?
            .query_map(params![user], |r| {
                let id:i64 = r.get(0)?;
                let pending = cache.values().find(|p|p.id==id);
                Ok(json!({"id":id, "kind":r.get::<_,String>(1)?, "masked":r.get::<_,String>(2)?,
                    "seller":r.get::<_,String>(3)?, "target":r.get::<_,String>(4)?, "share":r.get::<_,bool>(5)?,
                    "firstMs":r.get::<_,i64>(6)?, "lastMs":r.get::<_,i64>(7)?.max(pending.map_or(0,|p|p.last)),
                    "count":r.get::<_,i64>(8)?+pending.map_or(0,|p|p.count)}))
            })?.collect::<Result<Vec<_>,_>>()?;
        Ok(json!({"block":blocking(c,user)?,"items":rows}))
    }).await?;
    Ok(([("cache-control", "private, no-store")], Json(data)).into_response())
}

#[derive(serde::Deserialize)]
pub(crate) struct Setting {
    block: bool,
}

pub(crate) async fn set(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(setting): Json<Setting>,
) -> Result<StatusCode, AppError> {
    let session = write_session(&state, &headers).await?;
    state
        .store
        .with_share_keys(&session, |c, user, _| {
            c.execute(
                "INSERT INTO secret_protection(user_id,block) VALUES(?1,?2)
            ON CONFLICT(user_id) DO UPDATE SET block=excluded.block",
                params![user, setting.block],
            )?;
            Ok(StatusCode::NO_CONTENT)
        })
        .await
}

fn resolve(c: &Connection, user: &str, id: i64, now: DateTime<Utc>) -> Result<(), AppError> {
    let day = c.query_row("UPDATE secret_exposures SET resolved=1 WHERE user_id=?1 AND id=?2 AND resolved=0 RETURNING first_ms/?3",
        params![user,id,DAY], |r|r.get::<_,i64>(0)).optional()?
        .ok_or_else(||AppError::NotFound("exposure not found".into()))?;
    digest(c, user, now, day, false)
}

pub(crate) async fn replaced(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let session = write_session(&state, &headers).await?;
    let mut cache = state.store.exposures.lock().await;
    state
        .store
        .with_share_keys(&session, |c, user, now| resolve(c, user, id, now))
        .await?;
    cache.retain(|_, p| p.id != id);
    Ok(StatusCode::NO_CONTENT)
}
