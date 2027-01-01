//! Owner checklist. Extra samples (including manual retries) never advance alert streaks.
use super::{API, Entry, EntryHealth, Failure, Outcome, PATH, SHARE, WEB};
use crate::ServerState;
use crate::config::Config;
use crate::db::Connection;
use crate::db::params;
use crate::email_health::Outcome as Mail;
use crate::error::AppError;
use crate::store::AppStore;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, Method, header, uri::Authority};
use axum::response::IntoResponse;
use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Mutex, atomic::Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until, timeout_at};
use uuid::Uuid;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Ssh {
    #[default]
    Pending,
    Passed,
    Invalid,
    Unreachable,
    NotSsh,
    Closed,
    Timeout,
}

// Don't return arbitrary config text or put it in a suggested shell command.
fn address(raw: &str) -> Option<Authority> {
    let addr = raw.parse::<Authority>().ok()?;
    let host = addr.host().trim_matches(['[', ']']);
    (!raw.contains('@')
        && !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:".contains(&c)))
    .then_some(addr)
}

async fn ssh_banner(host: &str, port: u16, timeout: Duration) -> Ssh {
    let end = Instant::now() + timeout;
    let Ok(Ok(stream)) = timeout_at(end, TcpStream::connect((host, port))).await else {
        return Ssh::Unreachable;
    };
    let mut reader = BufReader::new(stream.take(256));
    let mut line = Vec::new();
    match timeout_at(end, reader.read_until(b'\n', &mut line)).await {
        Err(_) => Ssh::Timeout,
        Ok(Err(_) | Ok(0)) => Ssh::Closed,
        Ok(Ok(_)) if line.starts_with(b"SSH-2.0-") && line.ends_with(b"\n") => Ssh::Passed,
        Ok(Ok(_)) => Ssh::NotSsh,
    }
}

impl AppStore {
    // Successful codes are already logged with the challenge. Retain only
    // the failure category, never a recipient, provider response or code.
    pub(crate) async fn record_failed_login_email(&self, outcome: Mail) {
        let reason = match outcome {
            Mail::Failed(reason) => json!(reason),
            _ => json!("rejected"),
        };
        let at = Utc::now().to_rfc3339();
        let _ = self.conn.lock().await.execute(
            "INSERT INTO email_send_logs(id,email_type,to_email,status,error_message,created_at)
             VALUES(?1,'login_code','','failed',?2,?3)",
            params![Uuid::new_v4().to_string(), reason.as_str(), at],
        );
    }

    // Called only after a real SSH forward is ready or its live route was verified.
    pub(crate) fn note_live_tunnel(&self) {
        self.last_tunnel_at
            .store(Utc::now().timestamp(), Ordering::Relaxed);
    }

    fn recent_tunnel(&self, now: i64) -> bool {
        let last = self.last_tunnel_at.load(Ordering::Relaxed);
        last > 0 && (0..86_400).contains(&(now - last))
    }
}

// No history scans in HTTP handlers. Restore once on the background reader, before
// the first SSH attempt. Only the category of an old test failure is unavailable.
fn history(c: &Connection) -> Result<(i64, Option<Mail>), AppError> {
    let tunnel = c.query_row(
        "SELECT COALESCE(MAX(unixepoch(ready_at)),0) FROM leases WHERE ready_at IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let result: Option<String> = c.query_row(
        "SELECT (SELECT result FROM (
            SELECT * FROM (SELECT created_at, CASE WHEN status='sent' THEN 'passed'
                ELSE COALESCE(error_message,'rejected') END AS result FROM email_send_logs
                WHERE email_type='login_code' ORDER BY created_at DESC LIMIT 1)
            UNION ALL
            SELECT * FROM (SELECT created_at, CASE WHEN json_extract(payload_json,'$.ok')
                THEN 'passed' ELSE 'rejected' END FROM admin_audit_log
                WHERE action='user_notifications.channel.test' AND json_valid(payload_json)
                  AND json_extract(payload_json,'$.channel')='email' ORDER BY created_at DESC LIMIT 1)
        ) ORDER BY created_at DESC LIMIT 1)", [], |r| r.get(0),
    )?;
    let mail = result.map(|value| match value.as_str() {
        "passed" => Mail::Accepted,
        _ => serde_json::from_value(Value::String(value))
            .map(Mail::Failed)
            .unwrap_or(Mail::Ignored),
    });
    Ok((tunnel, mail))
}

#[derive(Debug, Default)]
struct Results {
    // Supplemental samples are superseded by the next regular observation.
    extra: [Option<(i64, Outcome)>; 3],
    ssh: Ssh,
    history: Option<Mail>,
    loaded: bool,
    checking: bool,
    requested: Option<Instant>,
}

impl Results {
    fn request(&mut self, now: Instant) -> bool {
        if self.checking
            || self
                .requested
                .is_some_and(|t| now - t < Duration::from_secs(10))
        {
            return false;
        }
        self.requested = Some(now);
        self.checking = true;
        true
    }
}

#[derive(Debug)]
pub(super) struct Checks {
    domain: String,
    ssh: Option<(String, u16)>,
    mail_configured: bool,
    results: Mutex<Results>,
    wake: Notify,
}

impl Checks {
    pub(super) fn new(config: &Config) -> Self {
        let ssh = address(&config.effective_ssh_public_addr()).and_then(|addr| {
            let host = addr.host().trim_matches(['[', ']']).to_owned();
            Some((host, addr.port_u16().filter(|p| *p > 0)?))
        });
        Self {
            domain: address(&config.tunnel_domain)
                .map(|a| a.to_string())
                .unwrap_or_default(),
            ssh,
            mail_configured: crate::market_notifications::owner_alert::OwnerMail::new(config)
                .configured,
            results: Mutex::default(),
            wake: Notify::new(),
        }
    }

    async fn check_ssh(&self, store: &AppStore) -> Ssh {
        if store.recent_tunnel(Utc::now().timestamp()) {
            // A real connection takes precedence at display time, too. Do not
            // keep an old successful sample after the 24-hour window closes.
            return Ssh::Pending;
        }
        let Some((host, port)) = &self.ssh else {
            return Ssh::Invalid;
        };
        ssh_banner(host, *port, Duration::from_secs(5)).await
    }

    fn mail(&self, store: &AppStore, results: &Results) -> Value {
        if !self.mail_configured {
            return json!("unconfigured");
        }
        match store.platform_email.setup_result().or(results.history) {
            Some(Mail::Accepted) => json!("passed"),
            Some(Mail::Failed(reason)) => json!(reason),
            Some(Mail::Ignored) => json!("rejected"),
            None if !results.loaded => json!("pending"),
            None => json!("not_sent"),
        }
    }
}

impl EntryHealth {
    pub(super) async fn watch_setup(&self, store: &AppStore, web: &str, api: &str, local: &str) {
        let mut next = Instant::now() + Duration::from_secs(30);
        let saved = store.read(history).await;
        {
            let mut results = self.setup.results.lock().unwrap();
            if let Ok((last, mail)) = saved {
                store.last_tunnel_at.fetch_max(last, Ordering::Relaxed);
                results.history = mail;
            }
            results.loaded = true;
        }
        loop {
            let manual = tokio::select! {
                _ = self.setup.wake.notified() => true,
                _ = sleep_until(next) => false,
            };
            next = Instant::now() + Duration::from_secs(60);
            let now = Utc::now().timestamp();
            // Share health normally comes from live routes. A new site may
            // have none, so try an unclaimed host against the same health API.
            let share = self.snapshot()[SHARE].checked_at;
            let wildcard = format!(
                "https://setup-{}.{}{PATH}",
                Uuid::new_v4().simple(),
                self.setup.domain
            );
            let (ssh, extra, retry) = tokio::join!(
                self.setup.check_ssh(store),
                async {
                    if !manual && share.is_some_and(|at| now - at < 60) {
                        return None;
                    }
                    Some(self.pending.check(&wildcard, local).await)
                },
                async {
                    if !manual {
                        return None;
                    }
                    let (web, api) = (format!("{web}{PATH}"), format!("{api}{PATH}"));
                    Some(tokio::join!(
                        self.pending.check(&web, local),
                        self.pending.check(&api, local)
                    ))
                },
            );
            let mut results = self.setup.results.lock().unwrap();
            results.ssh = ssh;
            if let Some(sample) = extra {
                results.extra[SHARE] = Some((now, sample));
            }
            if let Some((web, api)) = retry {
                results.extra[WEB] = Some((now, web));
                results.extra[API] = Some((now, api));
                results.checking = false;
            }
        }
    }

    fn checklist(&self, store: &AppStore, client: bool, retry: bool) -> Value {
        let entries = self.snapshot();
        let mut results = self.setup.results.lock().unwrap();
        if retry && results.request(Instant::now()) {
            self.setup.wake.notify_one();
        }
        let status = |index: usize| {
            let Entry {
                checked_at,
                failure,
                ..
            } = &entries[index];
            let failure = match results.extra[index] {
                Some((at, sample)) if checked_at.is_none_or(|t| at > t) => sample.err(),
                _ if checked_at.is_none() => return "pending",
                _ => *failure,
            };
            match failure {
                None => "passed",
                Some(Failure::RouterBusy) => "pending",
                Some(_) => "failed",
            }
        };
        let ssh = if store.recent_tunnel(Utc::now().timestamp()) {
            Ssh::Passed
        } else {
            results.ssh
        };
        let initializing = !results.loaded
            || ssh == Ssh::Pending
            || entries
                .iter()
                .zip(&results.extra)
                .any(|(entry, extra)| entry.checked_at.is_none() && extra.is_none());
        json!({
            "enabled": true, "checking": results.checking, "initializing": initializing,
            "domain": self.setup.domain, "web": status(WEB), "api": status(API), "share": status(SHARE),
            "ssh": ssh, "sshHost": self.setup.ssh.as_ref().map(|a| &a.0), "sshPort": self.setup.ssh.as_ref().map(|a| a.1),
            "mail": self.setup.mail(store, &results), "client": client,
        })
    }
}

fn owner_read(state: &ServerState, c: &Connection, headers: &HeaderMap) -> Result<bool, AppError> {
    let session = crate::api::read_router_session_tx(state, c, headers, false)?
        .ok_or_else(|| AppError::Unauthorized("login required".into()))?;
    if !crate::api::is_finance_owner(&state.config, &session.email) {
        return Err(AppError::Forbidden(
            "Router owner privilege required".into(),
        ));
    }
    // Identities survive cleanup of offline installations. Both EXISTS stop at one row.
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM client_identities) OR EXISTS(SELECT 1 FROM installations)",
        [],
        |r| r.get(0),
    )?)
}

pub(crate) async fn handle(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let reader = state.clone();
    let client = state
        .store
        .read(move |c| owner_read(&reader, c, &headers))
        .await?;
    let value = match &state.metrics.entry_health {
        Some(entries) if !state.config.use_localhost => {
            entries.checklist(&state.store, client, method == Method::POST)
        }
        _ => json!({"enabled":false}),
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(value)))
}

pub(crate) fn next_steps(config: &Config) -> String {
    let web = config.web_origin();
    let domain = config.router_id();
    let ssh = config.effective_ssh_public_addr();
    format!(
        "\n接下来\n1. 网站地址：确认 {web}{PATH} 可通过 HTTPS 打开。\n\
        2. Share 与 API 地址：为 api.{domain} 和 *.{domain} 添加与 {domain} 目标相同的 DNS 记录，并启用 HTTPS。\n\
        3. Client 接入端口：从外网确认 {ssh} 可直连，放行防火墙。使用 Cloudflare 代理时填写源站 IP 和端口。\n\
        4. 登录邮件：到 {web}/settings?section=email 发一封测试邮件。\n\
        5. 第一台 Client：到 {web}/?install=client 打开安装引导，登记一台 Client。"
    )
}

#[cfg(test)]
mod tests;
