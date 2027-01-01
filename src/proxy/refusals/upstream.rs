//! Read-only explanation of a final Share 429. Never cache an authorization,
//! an overflow grant or anything taken from the upstream response.
use super::*;
use crate::db::{Connection, params};
use crate::provider_presentation::CUSTOM_SOURCE;
use crate::share_account_identity::{AccountAliases, viewer_has_share_access};
use crate::share_daily::usage;
use hashlink::LinkedHashMap;
use tokio::{sync::OnceCell, time::Instant};

const TTL: Duration = Duration::from_secs(30);
const CAPACITY: usize = 2048;

struct Info {
    name: String,
    status: String,
    other: Option<String>,
    reset: Option<i64>,
    aliases: AccountAliases,
}

impl Info {
    fn redacted(&self, raw: &str) -> String {
        crate::request_moderation::redact::redact(&self.aliases.display_text(raw))
            .chars()
            .take(300)
            .collect()
    }
}

pub(super) async fn redacted(state: &ServerState, h: &Hint, raw: &str) -> Option<String> {
    Some(
        state
            .store
            .model_route_runtime
            .limit_hints
            .get(state, h)
            .await?
            .redacted(raw),
    )
}

type Key = (String, String, String, bool);
type Slot = Arc<OnceCell<Option<Arc<Info>>>>;

#[derive(Default)]
pub(crate) struct LimitCache {
    entries: StdMutex<LinkedHashMap<Key, (Instant, Slot)>>,
    #[cfg(test)]
    pub(crate) reads: AtomicUsize,
}

impl std::fmt::Debug for LimitCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LimitCache")
    }
}

impl LimitCache {
    pub(crate) fn sweep(&self) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        while entries
            .front()
            .is_some_and(|(_, (t, _))| t.elapsed() >= TTL)
        {
            entries.pop_front();
        }
    }

    async fn get(&self, state: &ServerState, hint: &Hint) -> Option<Arc<Info>> {
        let key = (
            hint.share.clone(),
            hint.buyer.clone(),
            hint.app.clone(),
            hint.responses,
        );
        let slot = {
            let mut entries = self.entries.lock().ok()?;
            if let Some((_, slot)) = entries.get(&key).filter(|(t, _)| t.elapsed() < TTL) {
                slot.clone()
            } else {
                let slot = Slot::default();
                entries.insert(key, (Instant::now(), slot.clone()));
                if entries.len() > CAPACITY {
                    entries.pop_front();
                }
                slot
            }
        };
        slot.get_or_init(|| async {
            let c = tokio::time::timeout(Duration::from_millis(100), state.store.conn.lock())
                .await
                .ok()?;
            #[cfg(test)]
            self.reads.fetch_add(1, Ordering::Relaxed);
            lookup(&c, state, hint, Utc::now().timestamp_millis())
                .ok()
                .flatten()
                .map(Arc::new)
        })
        .await
        .clone()
    }
}

fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn alternative(
    c: &Connection,
    state: &ServerState,
    h: &Hint,
    now: i64,
) -> Result<Option<String>, AppError> {
    // A public free Share isn't one of the caller's Shares. Check a personal
    // grant (or ownership), the enabled binding and the live tunnel together.
    let quotas = usage::routing_quotas(c, &h.buyer, now)?;
    // Another supplier may not answer the same models at all.
    let own = crate::share_market::daily::share_tx(c, &h.share)?;
    let Some(own) = own.filter(|s| s.reported.category != CUSTOM_SOURCE) else {
        return Ok(None);
    };
    let mut stmt = c.prepare(
        "SELECT s.share_id,s.subdomain,s.owner_email,s.share_access_policy_version,
                s.bindings_json,s.user_grants_json,s.capability_policy_json
         FROM share_bindings b JOIN shares s ON s.share_id=b.share_id
         WHERE b.app_type=?1 AND s.share_id!=?2 AND s.share_status='active'
         AND CASE b.app_type WHEN 'claude' THEN s.enabled_claude WHEN 'codex' THEN s.enabled_codex
                             WHEN 'gemini' THEN s.enabled_gemini END
         AND NOT EXISTS (SELECT 1 FROM share_user_blocks u WHERE u.share_id=s.share_id
                         AND u.user_id=?3 AND u.released_ms IS NULL)",
    )?;
    let candidates = stmt.query_map(params![h.app, h.share, h.buyer], |row| {
        let id: String = row.get(0)?;
        let name: Option<String> = row.get(1)?;
        let Some(name) = name.filter(|s| safe_name(s)) else {
            return Ok(None);
        };
        let online = state.proxy.routes.try_read().ok().is_some_and(|routes| {
            routes
                .get(&name)
                .and_then(|s| s.active.as_ref())
                .is_some_and(|r| r.share_id() == Some(id.as_str()) && !overloaded::maintained(r))
        });
        if !online {
            return Ok(None);
        }
        let owner: Option<String> = row.get(2)?;
        let Some(access) = crate::store::share_read::bound_access(row, &id, [3, 4, 5, 6])? else {
            return Ok(None);
        };
        Ok(
            viewer_has_share_access(owner.as_deref(), false, &access.grants, Some(&h.email), now)
                .then_some((id, name)),
        )
    })?;
    for row in candidates {
        let Some((id, name)) = row? else { continue };
        let quota = quotas.get(&id);
        if quota.is_some_and(|q| q.exhausted)
            || state.store.model_route_runtime.quotas.valid(
                &h.buyer,
                &id,
                now,
                quota.map(|q| (q.subscription_id.as_str(), q.limit_usd)),
            )
            || state
                .store
                .route_breakers
                .has_cooldowns_for(&h.buyer, Some(&id))
            || crate::share_daily::whole::refused_tx(c, &id, &h.email)?
        {
            continue;
        }
        if let Some(s) = crate::share_market::daily::share_tx(c, &id)?
            && s.app == h.app
            && s.reported.category != CUSTOM_SOURCE
            && s.reported.family_id == own.reported.family_id
            && !s.quota_blocked
            && !s.authentication_failed
            && !s.tokens_exhausted
            && s.expires_ms.is_none_or(|t| t > now)
            && s.account_end_ms.is_none_or(|t| t > now)
        {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

fn lookup(
    c: &Connection,
    state: &ServerState,
    h: &Hint,
    now: i64,
) -> Result<Option<Info>, AppError> {
    let facts = lookup::facts(c, h, &h.share, h.cause, now)?;
    let Some(name) = facts.name.as_ref().filter(|s| safe_name(s)) else {
        return Ok(None);
    };
    let reset = usage::unbought_limit_tx(c, &h.share, &h.email, &h.app, now)?.flatten();
    let aliases = c.query_row(
        "SELECT app_runtimes_json,app_providers_json FROM shares WHERE share_id=?1",
        params![h.share],
        |row| {
            let runtimes = row
                .get::<_, Option<String>>(0)?
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let providers = row
                .get::<_, Option<String>>(1)?
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            Ok(AccountAliases::from_metadata(None, &runtimes, &providers))
        },
    )?;
    Ok(Some(Info {
        name: name.clone(),
        status: status_link(&h.share, &facts, false),
        other: alternative(c, state, h, now)?,
        reset,
        aliases,
    }))
}

pub(super) fn candidate(r: &Response) -> bool {
    let h = r.headers();
    let code = share_error_code(r.status(), h);
    !h.get_all("x-tokenswitch-upstream-sent")
        .iter()
        .any(|v| v != "1")
        && h.get_all("x-tokenswitch-error-code").iter().count() == usize::from(code.is_some())
        && !code.is_some_and(limit_reply::busy)
        && crate::share_daily::outage::account_refusal(429, code)
        && r.extensions().get::<share_queue::Busy>().is_none()
        && r.extensions().get::<TunnelFailure>().is_none()
}

pub(super) async fn explain(state: &ServerState, h: Hint, mut r: Response) -> Response {
    use limit_reply::{Limit, after_ms, busy, json_body, replace, reset_ms, short};
    if h.late_stream || r.status() != StatusCode::TOO_MANY_REQUESTS {
        return r;
    }
    let now = Utc::now().timestamp_millis();
    let retry = after_ms(r.headers(), now);
    if short(retry, now) {
        return r;
    }
    let Some(mut v) = json_body(&mut r).await else {
        return r;
    };
    if (!v["error"].is_null() && !v["error"].is_object())
        || (!v["details"].is_null() && !v["details"].is_object())
        || [&v["error"]["code"], &v["error"]["type"], &v["code"]]
            .into_iter()
            .filter_map(Value::as_str)
            .any(busy)
    {
        return r;
    }
    let reset = reset_ms(&v, now).or(retry);
    if short(reset, now) {
        return r;
    }
    if h.total > 1 {
        if h.responses {
            let url = format!("{}{MINE}", state.config.web_origin());
            r.extensions_mut()
                .insert(Limit::new(reset, "Check your Shares", &url));
            if v["error"].is_null() {
                if !v["message"].is_string() {
                    v["message"] = json!(h.lang.message(
                        "Check your Shares.".into(),
                        "查看你的 Share".into(),
                        &url
                    ));
                }
                replace(
                    &mut r,
                    crate::key_errors::protocol_body(
                        protocol_path(&h.app),
                        StatusCode::TOO_MANY_REQUESTS,
                        v,
                    ),
                );
            }
        }
        return r;
    }
    let Some(info) = state
        .store
        .model_route_runtime
        .limit_hints
        .get(state, &h)
        .await
    else {
        return r;
    };
    let reset = reset.or_else(|| info.reset.filter(|at| *at > now));
    if short(reset, now) {
        return r;
    }
    let name = &info.name;
    let (mut en, mut zh) = (
        format!("{name} hit an upstream limit."),
        format!("{name} 已达到上游限额。"),
    );
    if let Some(at) = reset.and_then(DateTime::from_timestamp_millis) {
        let time = at.format("%Y-%m-%d %H:%M UTC");
        en.push_str(&format!(" Try again at {time}."));
        zh.push_str(&format!("预计 {time} 恢复。"));
    } else {
        en.push_str(" The upstream gave no reset time.");
        zh.push_str("上游没说什么时候恢复。");
    }
    let link = if let Some(other) = &info.other {
        en.push_str(&format!(" Your Share {other} is available now"));
        zh.push_str(&format!("你的 {other} 现在可用"));
        "/gateway/"
    } else {
        en.push_str(" Check its status");
        zh.push_str("查看状态");
        &info.status
    };
    let url = format!("{}{link}", state.config.web_origin());
    if h.responses {
        r.extensions_mut().insert(Limit::new(reset, &en, &url));
    }
    let message = h.lang.message(en, zh, &url);
    if let Some(raw) = v["error"]["message"]
        .as_str()
        .or_else(|| v["message"].as_str())
    {
        v["details"]["upstreamMessage"] = json!(info.redacted(raw));
    }
    if v["error"].is_null() {
        v = crate::key_errors::protocol_body(protocol_path(&h.app), r.status(), v);
    }
    if v.get("message").is_some() {
        v["message"] = json!(message);
    }
    v["error"]["message"] = json!(message);
    v["details"]["url"] = json!(url);
    replace(&mut r, v);
    r
}
