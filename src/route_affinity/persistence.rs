use super::*;
use crate::secure_file::atomic_replace_file_mode;
use crate::store::AppStore;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::value::RawValue;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::watch;
use tracing::warn;

const FILE: &str = "gateway-sessions.json";
const VERSION: u8 = 1;
const LIMIT: u64 = 8 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
struct Snapshot<T> {
    version: u8,
    sessions: Vec<T>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    route_id: String,
    session: String,
    user_id: String,
    share_id: String,
    last_used_ms: i64,
}

// The same (route, owner, Share) must still be configured, in any position.
type Targets = HashSet<(String, String, String)>;

fn targets(conn: &crate::db::Connection) -> crate::db::Result<Targets> {
    conn.prepare(
        "SELECT id, user_id, target_share_id FROM user_model_routes
         UNION ALL
         SELECT r.id, r.user_id, c.target_share_id FROM user_model_route_candidates c
         JOIN user_model_routes r ON r.id = c.route_id",
    )?
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
    .collect()
}

impl AppStore {
    /// Startup only, before any requests can assign a session.
    pub(crate) async fn restore_gateway_sessions(&self, dir: &Path) {
        let path = dir.join(FILE);
        let conn = self.conn.clone();
        let result = tokio::task::spawn_blocking(move || {
            read(
                &path,
                Instant::now(),
                chrono::Utc::now().timestamp_millis(),
                || targets(&conn.blocking_lock()),
            )
        })
        .await;
        match result {
            Ok(Ok(inner)) => *self.route_affinity.lock() = inner,
            Ok(Err(error)) => warn!(%error, "ignoring unreadable gateway sessions"),
            Err(error) => warn!(%error, "could not restore gateway sessions"),
        }
    }
}

fn read(
    path: &Path,
    now: Instant,
    unix_ms: i64,
    current: impl FnOnce() -> crate::db::Result<Targets>,
) -> Result<Inner> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Inner::default()),
        result => result?,
    };
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "invalid gateway session file"
    );
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut bytes = Vec::new();
    options
        .open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        "gateway session file too large"
    );
    // Decode rows independently so one malformed pin cannot discard the others.
    let snapshot: Snapshot<&RawValue> =
        serde_json::from_slice(&bytes).context("invalid gateway sessions")?;
    ensure!(
        snapshot.version == VERSION,
        "unknown gateway session version"
    );
    let targets = current()?;
    let total = snapshot.sessions.len();
    let mut clamped = false;
    let mut pins = Vec::new();
    for row in snapshot.sessions {
        let Ok(pin) = serde_json::from_str::<Saved>(row.get()) else {
            continue;
        };
        let mut key = [0; 16];
        if hex::decode_to_slice(&pin.session, &mut key).is_err() {
            continue;
        }
        let age = Duration::from_millis(unix_ms.saturating_sub(pin.last_used_ms).max(0) as u64);
        if age >= IDLE_TTL {
            continue;
        }
        let Some(at) = now.checked_sub(age) else {
            continue;
        };
        let target = (pin.route_id, pin.user_id, pin.share_id);
        if targets.contains(&target) {
            clamped |= pin.last_used_ms > unix_ms;
            pins.push((at, target, SessionKey(key)));
        }
    }
    // Stable sort keeps file order for pins used within the same millisecond.
    pins.sort_by_key(|p| p.0);
    let mut inner = Inner::default();
    for (at, (route, user, share), key) in pins {
        RouteAffinity::assign_at(&mut inner, &route, &user, key, &share, at);
    }
    inner.dirty = clamped || inner.len() != total;
    Ok(inner)
}

impl RouteAffinity {
    fn save(&self, path: &Path, now: Instant, unix_ms: i64) -> Result<()> {
        let pins = {
            let mut inner = self.lock();
            // A concurrent assignment or removal marks the next snapshot dirty.
            if !std::mem::take(&mut inner.dirty) {
                return Ok(());
            }
            inner
                .order
                .iter()
                .map(|(&(at, _), (route, key))| {
                    let r = &inner.routes[route];
                    (
                        at,
                        route.clone(),
                        *key,
                        r.user_id.clone(),
                        r.sessions[key].target.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let sessions = pins
            .into_iter()
            .map(|(at, route_id, key, user_id, share_id)| Saved {
                route_id,
                session: hex::encode(key),
                user_id,
                share_id,
                last_used_ms: unix_ms - now.saturating_duration_since(at).as_millis() as i64,
            })
            .collect();
        serde_json::to_vec(&Snapshot {
            version: VERSION,
            sessions,
        })
        .map_err(anyhow::Error::from)
        .and_then(|bytes| atomic_replace_file_mode(path, &bytes, 0o600))
        .inspect_err(|_| self.lock().dirty = true)
    }

    /// One writer serializes periodic saves and the final save after HTTP drains.
    pub(crate) async fn run_writer(self: Arc<Self>, dir: PathBuf, mut stop: watch::Receiver<bool>) {
        let path = dir.join(FILE);
        let mut next = tokio::time::Instant::now() + INTERVAL;
        loop {
            let stopped = tokio::time::timeout_at(next, stop.changed()).await.is_ok();
            next = tokio::time::Instant::now() + INTERVAL;
            let affinity = self.clone();
            let path = path.clone();
            let result = tokio::task::spawn_blocking(move || {
                affinity.save(&path, Instant::now(), chrono::Utc::now().timestamp_millis())
            })
            .await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => warn!(%error, "could not save gateway sessions"),
                Err(error) => {
                    self.lock().dirty = true;
                    warn!(%error, "gateway session writer failed");
                }
            }
            if stopped {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
