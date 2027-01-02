//! Device history only decides whether to notify. Live sessions, including
//! parked accounts, are the authority for listing and signing out.
use super::*;
use crate::market_notifications::LocalizedCopy;
use serde_json::{Value, json};

fn label(ua: &[u8]) -> Option<String> {
    let ua = String::from_utf8_lossy(&ua[..ua.len().min(512)]);
    let find = |patterns: &[(&str, &'static str)]| {
        patterns
            .iter()
            .find_map(|(token, name)| ua.contains(token).then_some(*name))
    };
    let browser = find(&[
        ("MicroMessenger/", "WeChat"),
        ("Edg/", "Edge"),
        ("EdgA/", "Edge"),
        ("EdgiOS/", "Edge"),
        ("OPR/", "Opera"),
        ("SamsungBrowser/", "Samsung Internet"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("CriOS/", "Chrome"),
        ("Safari/", "Safari"),
    ])?;
    let platform = find(&[
        ("iPad", "iPad"),
        ("iPhone", "iPhone"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Macintosh", "macOS"),
        ("CrOS", "ChromeOS"),
        ("Linux", "Linux"),
    ])?;
    Some(format!("{browser} · {platform}"))
}

fn prune(tx: &Connection, user: &str) -> Result<(), AppError> {
    // Never forget a live source, even when more than 50 are signed in.
    tx.execute(
        "DELETE FROM user_login_devices WHERE rowid IN (
           SELECT d.rowid FROM user_login_devices d WHERE user_id=?1 AND NOT EXISTS (
             SELECT 1 FROM user_sessions s JOIN users u ON u.id=s.user_id
             WHERE s.user_id=d.user_id AND s.auth_source_kind=d.source_kind
               AND s.auth_source_id=d.source_id AND s.auth_version=u.auth_version
               AND s.revoked_at IS NULL AND julianday(s.refresh_expires_at)>julianday('now'))
           ORDER BY last_login_at,rowid
           LIMIT MAX(0,(SELECT count(*) FROM user_login_devices WHERE user_id=?1)-50))",
        params![user],
    )?;
    Ok(())
}

fn record(
    tx: &Connection,
    access_hash: &str,
    ua: &[u8],
    country: Option<&str>,
) -> Result<(), AppError> {
    let Some((user, kind, source, method, time)) = tx
        .query_row(
            "SELECT user_id,auth_source_kind,auth_source_id,auth_method,authenticated_at
         FROM user_sessions WHERE access_token_hash=?1 AND revoked_at IS NULL",
            params![access_hash],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    let (count, known): (i64, bool) = tx.query_row(
        "SELECT count(*),coalesce(max(source_kind=?2 AND source_id=?3),0)
         FROM user_login_devices WHERE user_id=?1",
        params![user, kind, source],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let label = label(ua);
    tx.execute(
        "INSERT INTO user_login_devices(user_id,source_kind,source_id,label,country,method,first_login_at,last_login_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?7)
         ON CONFLICT(user_id,source_kind,source_id) DO UPDATE SET
           label=excluded.label,country=excluded.country,method=excluded.method,last_login_at=excluded.last_login_at
         WHERE excluded.last_login_at>=last_login_at",
        params![user,kind,source,label,country,method,time],
    )?;
    if count >= 50 {
        prune(tx, &user)?;
    }
    if count == 0 || known {
        return Ok(());
    }
    // Reserve external notifications while holding the same write transaction.
    // A backlog of unclaimed events must not let a burst exceed the daily limit.
    let external = method == "password" && tx.query_row(
        "SELECT count(*)<5 FROM market_notification_outbox
         WHERE recipient_user_id=?1 AND event_kind='login_new_device' AND created_at>=date(?2,'-1 day')
           AND julianday(created_at)>julianday(?2,'-1 day') AND json_extract(payload_json,'$.external')=1",
        params![user,time], |r| r.get::<_,bool>(0),
    )?;
    let event = Uuid::new_v4().to_string();
    let mut payload =
        json!({"label":label,"method":method,"notificationTime":time,"external":external});
    if let Some(country) = country {
        payload["country"] = json!(country);
    }
    crate::market_notifications::enqueue_user_notification_tx(
        tx,
        "buyer",
        &user,
        "login_new_device",
        "login_notice",
        &event,
        &format!("login_new_device:{event}"),
        payload,
        &time,
    )
}

/// Mail lists the country separately. The bell localizes the code in brackets.
pub(crate) fn copy(p: &Value, external: bool) -> LocalizedCopy {
    let device = p["label"].as_str().filter(|v| !v.is_empty());
    let (place_zh, place_en) = match p["country"].as_str() {
        Some(code) if !external => (format!("（{code}）"), format!(" ({code})")),
        // A Latin name needs a space before the next Chinese character.
        _ => (
            if device.is_some() { " " } else { "" }.into(),
            String::new(),
        ),
    };
    let (how_zh, how_en) = if p["method"] == "password" {
        ("密码", "your password")
    } else {
        ("邮箱验证码", "an email code")
    };
    LocalizedCopy {
        title_zh: "新设备登录".into(),
        title_en: "New device signed in".into(),
        zh: format!(
            "{}{place_zh}用{how_zh}登录了你的账号。如果不是你，请退出这台设备并修改登录密码。",
            device.unwrap_or("一台未知设备")
        ),
        en: format!(
            "{}{place_en} signed in to your account with {how_en}. If this wasn't you, sign out that device and change your password.",
            device.unwrap_or("An unknown device")
        ),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Device {
    id: String,
    label: Option<String>,
    country: Option<String>,
    method: String,
    signed_in_at: String,
    last_used_at: String,
    current: bool,
    parked: bool,
    #[serde(skip)]
    source: (String, String),
    #[serde(skip)]
    sessions: Vec<String>,
}

pub(crate) enum Operation<'a> {
    List,
    SignOut(&'a str),
    SignOutOthers,
}

fn live(tx: &Connection, actor: &AuthSession) -> Result<Vec<Device>, AppError> {
    let mut stmt = tx.prepare(
        "SELECT s.auth_source_kind,s.auth_source_id,min(s.id),d.label,d.country,
            CASE WHEN s.auth_method<>'account_switch' THEN s.auth_method
                 WHEN s.email_authenticated_at IS NOT NULL THEN 'email'
                 WHEN s.login_event_id IS NOT NULL THEN 'password' ELSE 'legacy' END,
            max(coalesce(s.authenticated_at,s.created_at)) AS signed_in,
            max(s.last_used_at), max(coalesce(a.active,1))=0
         FROM user_sessions s JOIN users u ON u.id=s.user_id
         LEFT JOIN router_browser_accounts a ON a.session_id=s.id AND a.user_id=s.user_id
         LEFT JOIN user_login_devices d ON d.user_id=s.user_id AND d.source_kind=s.auth_source_kind
            AND d.source_id=s.auth_source_id
         WHERE s.user_id=?1 AND s.revoked_at IS NULL AND s.auth_version=u.auth_version
           AND julianday(s.refresh_expires_at)>julianday('now')
         GROUP BY s.auth_source_kind,s.auth_source_id,coalesce(s.login_event_id,s.id)
         ORDER BY signed_in DESC",
    )?;
    let mut devices = HashMap::new();
    for row in stmt.query_map(params![actor.user_id], |r| {
        let kind: String = r.get(0)?;
        let source: String = r.get(1)?;
        let current = kind == actor.auth_source_kind && source == actor.auth_source_id;
        let digest = Sha256::digest(format!("{}\0{kind}\0{source}", actor.user_id));
        let last_used: String = r.get(7)?;
        let parked: bool = r.get(8)?;
        let device = devices
            .entry((kind.clone(), source.clone()))
            .or_insert(Device {
                id: hex::encode(&digest[..16]),
                label: r.get(3)?,
                country: r.get(4)?,
                method: r.get(5)?,
                signed_in_at: r.get(6)?,
                last_used_at: String::new(),
                current,
                parked,
                source: (kind, source),
                sessions: Vec::new(),
            });
        if last_used > device.last_used_at {
            device.last_used_at = last_used;
        }
        device.parked &= parked;
        device.sessions.push(r.get(2)?);
        Ok(())
    })? {
        row?;
    }
    let mut devices: Vec<_> = devices.into_values().collect();
    devices.sort_by(|a, b| (b.current, &b.last_used_at).cmp(&(a.current, &a.last_used_at)));
    Ok(devices)
}

impl AppStore {
    pub(crate) async fn record_login_device(
        &self,
        access_hash: &str,
        ua: &[u8],
        country: Option<&str>,
    ) {
        let conn = self.conn.lock().await;
        let result = (|| -> Result<(), AppError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            record(&tx, access_hash, ua, country)?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(error) = result {
            tracing::warn!(%error, "could not record sign-in device or enqueue notice");
        }
    }

    pub(crate) async fn login_devices(
        &self,
        actor: &AuthSession,
        op: Operation<'_>,
    ) -> Result<Vec<Device>, AppError> {
        let conn = self.conn.lock().await;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Check again under the write lock, including the parent of a browser cookie.
        let actor = get_session_by_access_hash(&tx, &actor.access_token_hash)?
            .filter(|s| {
                s.auth_source_kind == AUTH_SOURCE_AUTH_DEVICE
                    && s.access_expires_at > Utc::now()
                    && s.refresh_expires_at > Utc::now()
            })
            .ok_or_else(|| AppError::Unauthorized("Browser login required".into()))?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_devices WHERE id=?1 AND kind='browser')",
            params![actor.auth_source_id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(AppError::Unauthorized("Browser login required".into()));
        }
        let mut devices = live(&tx, &actor)?;
        if !matches!(op, Operation::List) {
            let selected = |d: &Device| match op {
                Operation::SignOut(id) => d.id == id,
                _ => !d.current,
            };
            if matches!(op, Operation::SignOut(_)) && !devices.iter().any(selected) {
                return Err(AppError::NotFound("Device not found".into()));
            }
            for device in devices.iter().filter(|d| selected(d)) {
                if device.current {
                    return Err(AppError::Conflict(
                        "Use regular sign-out on this device.".into(),
                    ));
                }
                for id in &device.sessions {
                    browser_accounts::logout(&tx, id)?;
                }
                // Logins from before login events cannot be found through
                // their replacement. Close their refresh grace period too.
                tx.execute(
                    "UPDATE user_sessions SET rotated_at=NULL WHERE user_id=?1
                     AND auth_source_kind=?2 AND auth_source_id=?3 AND rotated_at IS NOT NULL",
                    params![actor.user_id, device.source.0, device.source.1],
                )?;
                // Whoever was signed out here counts as new when they return.
                tx.execute(
                    "DELETE FROM user_login_devices
                     WHERE user_id=?1 AND source_kind=?2 AND source_id=?3",
                    params![actor.user_id, device.source.0, device.source.1],
                )?;
            }
            // An empty history would make that return look like a first login.
            if let Some(device) = devices.iter().find(|d| d.current) {
                tx.execute(
                    "INSERT OR IGNORE INTO user_login_devices
                     (user_id,source_kind,source_id,method,first_login_at,last_login_at)
                     VALUES(?1,?2,?3,?4,?5,?5)",
                    params![
                        actor.user_id,
                        device.source.0,
                        device.source.1,
                        device.method,
                        device.signed_in_at
                    ],
                )?;
            }
            devices.retain(|d| !selected(d));
        }
        tx.commit()?;
        Ok(devices)
    }
}

#[cfg(test)]
mod tests;
