//! A separate worker copies only published local backups. All remote names and
//! attributes are untrusted. Never expose SSH diagnostics or serialized settings.
use std::net::{IpAddr, Shutdown};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use axum::{
    Json,
    extract::{ConnectInfo, State, rejection::JsonRejection},
    http::HeaderMap,
};
use bytes::Bytes;
use russh::{
    ChannelStream, client,
    keys::{Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, ssh_key::LineEnding},
};
use russh_sftp::{
    extensions, protocol as p,
    protocol::{Packet, StatusCode},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, watch},
    time::{Instant, sleep, timeout},
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Backups, Entry, HOUR, Kind, SocketAddr, kept, metadata, parse_name, temporary};
use crate::{ServerState, api::require_admin_session, error::AppError, secure_file};

pub(crate) const KIND: &str = "database_backup_offsite_stale";
const GB: u64 = 1 << 30;
const MARKER: &str = ".router-offsite-id";
const MAX_FILES: usize = 10_000;
const DEFAULT_BLOCK: usize = 32 * 1024;
const MAX_PACKET: usize = 262_144;
// Covers a WRITE with a 256-byte handle and the 9-byte DATA reply header.
const PACKET_OVERHEAD: usize = 1024;

#[derive(Clone, Copy)]
struct Limits {
    step: Duration,
    total: Duration,
    rate: u64,
}

const LIMITS: Limits = Limits {
    step: Duration::from_secs(15),
    total: Duration::from_secs(6 * 3600),
    rate: 20 << 20,
};

type Result<T> = std::result::Result<T, Reason>;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    Invalid,
    Busy,
    SettingsUnreadable,
    SaveFailed,
    Connect,
    Timeout,
    Login,
    FingerprintChanged,
    Directory,
    ForeignDirectory,
    InvalidListing,
    NoSpace,
    LimitTooSmall,
    Verify,
    LocalFile,
    Transfer,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    host: String,
    port: u16,
    username: String,
    directory: String,
    daily: usize,
    limit_gb: u64,
}

impl Settings {
    fn valid(&self) -> bool {
        let clean =
            |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control());
        let host = &self.host;
        let domain = host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        }) && host.bytes().any(|c| c.is_ascii_alphabetic());
        (1..=90).contains(&self.daily)
            && (1..=2000).contains(&self.limit_gb)
            && self.port != 0
            && host.len() <= 253
            && clean(host)
            && (host.parse::<IpAddr>().is_ok() || domain)
            && clean(&self.username)
            && self.username.len() <= 255
            && clean(&self.directory)
            && self.directory.len() <= 1024
            && !self.directory.contains("..")
            && !self.directory.contains('\\')
            && self.directory.split('/').any(|s| !s.is_empty() && s != ".")
    }

    fn same_host(&self, other: &Self) -> bool {
        self.host == other.host && self.port == other.port
    }

    fn same_directory(&self, other: &Self) -> bool {
        self.same_host(other)
            && self.username == other.username
            && self.directory == other.directory
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Failure {
    at: i64,
    reason: Reason,
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    enabled_at: i64,
    last_success: Option<i64>,
    file_at: Option<i64>,
    // Multiple kinds may be published in the same second.
    names_at_time: Vec<String>,
    count: usize,
    bytes: u64,
    failure: Option<Failure>,
    urgent: Option<Reason>,
}

impl Progress {
    fn fail(&mut self, at: i64, reason: Reason) {
        self.failure = Some(Failure { at, reason });
        if matches!(reason, Reason::FingerprintChanged | Reason::LimitTooSmall) {
            self.urgent = Some(reason);
        }
    }

    fn warning(&self, now: i64) -> Option<Warning> {
        let stale = now.saturating_sub(self.last_success.unwrap_or(self.enabled_at)) > 48 * HOUR;
        (stale || self.urgent.is_some()).then(|| Warning {
            reason: self.urgent.or_else(|| self.failure.map(|f| f.reason)),
        })
    }
}

#[derive(Serialize)]
pub(crate) struct Warning {
    pub(crate) reason: Option<Reason>,
}

// Deliberately no Debug. Only View and Reply cross the API boundary.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Saved {
    id: Uuid,
    private_key: Zeroizing<String>,
    enabled: bool,
    settings: Option<Settings>,
    host_key: Option<String>,
    progress: Progress,
    #[serde(skip)]
    revision: [u8; 32],
}

impl Saved {
    fn key(&self) -> Result<PrivateKey> {
        PrivateKey::from_openssh(self.private_key.as_bytes())
            .ok()
            .filter(|k| k.algorithm() == Algorithm::Ed25519 && !k.is_encrypted())
            .ok_or(Reason::SettingsUnreadable)
    }

    fn public(&self) -> Result<String> {
        // Never include comments from a file in the copyable command.
        let key = self.key()?;
        PublicKey::new(key.public_key().key_data().clone(), "")
            .to_openssh()
            .map_err(|_| Reason::SettingsUnreadable)
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct View {
    enabled: bool,
    uploading: bool,
    settings: Option<Settings>,
    public_key: Option<String>,
    reason: Option<Reason>,
    #[serde(flatten)]
    progress: Progress,
}

#[derive(Default)]
pub(super) struct Manager {
    pub(super) wake: Notify,
    gate: tokio::sync::Mutex<()>,
    cancel: watch::Sender<()>,
    uploading: AtomicBool,
    pending_key: Mutex<Option<(String, u16, PublicKey)>>,
    unsaved: Mutex<Option<(Uuid, Progress)>>,
}

impl Backups {
    fn config_path(&self) -> std::path::PathBuf {
        self.dir.with_file_name("offsite-backup.json")
    }

    fn read_settings(&self) -> Result<Option<Saved>> {
        let path = self.config_path();
        let bad = Reason::SettingsUnreadable;
        let Some(meta) = metadata(&path).map_err(|_| bad)? else {
            return Ok(None);
        };
        if !meta.is_file() || meta.len() > 64 * 1024 {
            return Err(bad);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Err(bad);
            }
        }
        secure_file::enforce_file_mode(&path, 0o600).map_err(|_| bad)?;
        let raw = Zeroizing::new(std::fs::read(path).map_err(|_| bad)?);
        let mut saved: Saved = serde_json::from_slice(&raw).map_err(|_| bad)?;
        saved.key()?;
        match (&saved.settings, &saved.host_key) {
            (None, None) if !saved.enabled => (),
            (Some(s), Some(key)) if s.valid() && PublicKey::from_openssh(key).is_ok() => (),
            _ => return Err(bad),
        }
        saved.revision = Sha256::digest(&raw).into();
        if let Some((id, progress)) = &*self.offsite.unsaved.lock().unwrap()
            && *id == saved.id
        {
            saved.progress = progress.clone();
        }
        Ok(Some(saved))
    }

    fn save_settings(&self, saved: &Saved) -> Result<()> {
        // Do not overwrite a damaged or externally changed file after a long transfer.
        let bytes = Zeroizing::new(serde_json::to_vec(saved).map_err(|_| Reason::SaveFailed)?);
        let path = self.config_path();
        if saved.revision == [0; 32] {
            if !matches!(
                secure_file::atomic_create_file_mode(&path, &bytes, 0o600),
                Ok(secure_file::AtomicCreateOutcome::Created)
            ) {
                return Err(Reason::SaveFailed);
            }
        } else {
            if self
                .read_settings()?
                .is_none_or(|s| s.revision != saved.revision)
            {
                return Err(Reason::SettingsUnreadable);
            }
            secure_file::atomic_replace_file_mode(&path, &bytes, 0o600)
                .map_err(|_| Reason::SaveFailed)?;
        }
        *self.offsite.unsaved.lock().unwrap() = None;
        Ok(())
    }

    fn remember_offsite(&self, saved: &Saved) {
        if self.save_settings(saved).is_err() {
            *self.offsite.unsaved.lock().unwrap() = Some((saved.id, saved.progress.clone()));
            tracing::warn!("cannot persist offsite backup status");
        }
    }

    pub(super) fn offsite_alert(&self, now: i64) -> Option<Warning> {
        if self.turso {
            return None;
        }
        match self.read_settings() {
            Err(reason) => Some(Warning {
                reason: Some(reason),
            }),
            Ok(Some(s)) if s.enabled => s.progress.warning(now),
            _ => None,
        }
    }

    pub(super) fn offsite_view(&self) -> View {
        match self.read_settings() {
            Err(reason) => View {
                reason: Some(reason),
                ..View::default()
            },
            Ok(None) => View::default(),
            Ok(Some(s)) => View {
                public_key: s.public().ok(),
                enabled: s.enabled,
                uploading: s.enabled && self.offsite.uploading.load(Ordering::Relaxed),
                settings: s.settings,
                progress: s.progress,
                reason: self
                    .offsite
                    .unsaved
                    .lock()
                    .unwrap()
                    .is_some()
                    .then_some(Reason::SaveFailed),
            },
        }
    }
}

struct RemoteFile {
    name: String,
    bytes: u64,
    regular: bool,
}

fn backups(files: &[RemoteFile]) -> Vec<Entry> {
    let mut entries: Vec<_> = files
        .iter()
        .filter(|f| f.regular)
        .filter_map(|f| {
            let (at, kind, version) = parse_name(&f.name)?;
            Some(Entry {
                at,
                kind,
                version,
                bytes: f.bytes,
                path: f.name.clone().into(),
            })
        })
        .collect();
    entries.sort_unstable_by(|a, b| b.at.cmp(&a.at).then_with(|| b.path.cmp(&a.path)));
    entries
}

fn name(file: &Entry) -> &str {
    file.path.file_name().unwrap().to_str().unwrap()
}

fn totals(files: &[RemoteFile]) -> (usize, u64) {
    let entries = backups(files);
    (
        entries.len(),
        entries
            .iter()
            .fold(0u64, |sum, e| sum.saturating_add(e.bytes)),
    )
}

fn prefix(id: Uuid) -> String {
    format!(".router-offsite-{id}-")
}

fn leftovers(files: &[RemoteFile], id: Uuid) -> Vec<String> {
    let prefix = prefix(id);
    files
        .iter()
        .filter(|f| f.regular && f.name.ends_with(".zst") && temporary(&f.name, &prefix))
        .map(|f| f.name.clone())
        .collect()
}

// Before publication reserve room for the entire temporary copy. Afterwards
// apply count retention. Future-dated files consume space but never displace
// a known good copy. Sum newest first so saturation cannot be undone by subtraction.
fn deletions(
    files: &[RemoteFile],
    incoming: Option<u64>,
    settings: &Settings,
    id: Uuid,
    now: i64,
) -> Result<Vec<String>> {
    let (future, dated): (Vec<_>, Vec<_>) = backups(files).into_iter().partition(|e| e.at > now);
    let mut remove = Vec::new();
    if let Some(size) = incoming {
        let limit = settings.limit_gb * GB;
        remove = leftovers(files, id);
        let mut total = future
            .iter()
            .fold(size, |sum, f| sum.saturating_add(f.bytes));
        if total > limit {
            return Err(Reason::LimitTooSmall);
        }
        let mut old = Vec::new();
        for (i, file) in dated.iter().enumerate() {
            total = total.saturating_add(file.bytes);
            if total > limit {
                if i == 0 {
                    return Err(Reason::LimitTooSmall);
                }
                old.push(name(file).to_owned());
            }
        }
        remove.extend(old.into_iter().rev());
    } else {
        let keep: std::collections::HashSet<_> = Kind::ALL
            .into_iter()
            .flat_map(|kind| {
                let limit = if kind == Kind::Daily {
                    settings.daily
                } else {
                    kind.keep()
                };
                kept(&dated, kind, limit)
            })
            .map(name)
            .collect();
        remove.extend(
            dated
                .iter()
                .rev()
                .map(name)
                .filter(|n| !keep.contains(n))
                .map(String::from),
        );
    }
    Ok(remove)
}

struct HostCheck {
    trusted: Option<PublicKey>,
    seen: Arc<OnceLock<PublicKey>>,
}

impl client::Handler for HostCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKey,
    ) -> std::result::Result<bool, Self::Error> {
        let _ = self.seen.set(key.clone());
        Ok(self
            .trusted
            .as_ref()
            .is_some_and(|k| k.key_data() == key.key_data()))
    }
}

// russh drives the transport on its own task. Interrupt it even if the caller
// is cancelled in the middle of key exchange or an unresponsive file operation.
struct Socket(std::net::TcpStream);
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

fn charge_page(remaining: &mut usize, count: usize) -> Result<()> {
    if count == 0 || count > *remaining {
        return Err(Reason::InvalidListing);
    }
    *remaining -= count;
    Ok(())
}

fn transfer_block(data: Vec<u8>) -> usize {
    let mut data = Bytes::from(data);
    let Ok(limits) = russh_sftp::de::from_bytes::<extensions::LimitsExtension>(&mut data) else {
        return DEFAULT_BLOCK;
    };
    // Zero means unlimited. Cap before narrowing the peer's u64 values.
    let mut block = (MAX_PACKET - PACKET_OVERHEAD) as u64;
    if limits.max_packet_len != 0 {
        block = block.min(limits.max_packet_len.saturating_sub(PACKET_OVERHEAD as u64));
    }
    for limit in [limits.max_read_len, limits.max_write_len] {
        if limit != 0 {
            block = block.min(limit);
        }
    }
    // Ignore malformed replies and implausibly small transfers.
    if !data.is_empty() || block < 1024 {
        return DEFAULT_BLOCK;
    }
    block as usize
}

struct Remote {
    _socket: Socket,
    _client: client::Handle<HostCheck>,
    stream: ChannelStream<client::Msg>,
    dir: String,
    limits: Limits,
    block: usize,
    statvfs: bool,
    id: u32,
    remaining: usize,
}

async fn step<T, E>(
    time: Duration,
    reason: Reason,
    f: impl Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    timeout(time, f)
        .await
        .map_err(|_| Reason::Timeout)?
        .map_err(|_| reason)
}

impl Remote {
    async fn connect(
        s: &Settings,
        saved: &Saved,
        check: HostCheck,
        limits: Limits,
    ) -> Result<Self> {
        let time = limits.step;
        let tcp = step(
            time,
            Reason::Connect,
            tokio::net::TcpStream::connect((s.host.as_str(), s.port)),
        )
        .await?;
        let tcp = tcp.into_std().map_err(|_| Reason::Connect)?;
        let socket = Socket(tcp.try_clone().map_err(|_| Reason::Connect)?);
        let tcp = tokio::net::TcpStream::from_std(tcp).map_err(|_| Reason::Connect)?;
        let config = client::Config {
            inactivity_timeout: Some(time.saturating_mul(2)),
            channel_buffer_size: 16,
            ..Default::default()
        };
        let seen = check.seen.clone();
        let trusted = check.trusted.clone();
        let connected = step(
            time,
            Reason::Connect,
            client::connect_stream(Arc::new(config), tcp, check),
        )
        .await;
        if let Some(key) = seen.get()
            && trusted
                .as_ref()
                .is_none_or(|k| k.key_data() != key.key_data())
        {
            return Err(Reason::FingerprintChanged);
        }
        let mut session = connected?;
        if trusted.is_none() || seen.get().is_none() {
            return Err(Reason::Connect);
        }
        let key = PrivateKeyWithHashAlg::new(Arc::new(saved.key()?), None);
        if !step(
            time,
            Reason::Login,
            session.authenticate_publickey(s.username.clone(), key),
        )
        .await?
        .success()
        {
            return Err(Reason::Login);
        }
        let channel = step(time, Reason::Directory, session.channel_open_session()).await?;
        step(
            time,
            Reason::Directory,
            channel.request_subsystem(true, "sftp"),
        )
        .await?;
        let mut remote = Self {
            _socket: socket,
            _client: session,
            stream: channel.into_stream(),
            dir: s.directory.trim_end_matches('/').into(),
            limits,
            block: DEFAULT_BLOCK,
            statvfs: false,
            id: 0,
            remaining: MAX_FILES,
        };
        match remote.call(p::Init::new()).await? {
            Packet::Version(v) if v.version == p::VERSION => {
                remote.statvfs = v
                    .extensions
                    .get(extensions::STATVFS)
                    .is_some_and(|v| v == "2");
                if v.extensions
                    .get(extensions::LIMITS)
                    .is_some_and(|v| v == "1")
                    && let Packet::ExtendedReply(reply) = remote
                        .call(p::Extended {
                            id: remote.id,
                            request: extensions::LIMITS.into(),
                            data: Vec::new(),
                        })
                        .await?
                {
                    remote.block = transfer_block(reply.data);
                }
            }
            _ => return Err(Reason::Directory),
        }
        Ok(remote)
    }

    // The bundled 2.1.2 client accepts frames up to u32::MAX and read_dir
    // collects all pages. Use its codec with a bounded, single in-flight request.
    async fn call(&mut self, request: impl Into<Packet>) -> Result<Packet> {
        let request = request.into();
        let read = match &request {
            Packet::Read(r) => r.len,
            _ => 0,
        };
        let list = matches!(request, Packet::ReadDir(_));
        let bytes = Bytes::try_from(request).map_err(|_| Reason::Transfer)?;
        let stream = &mut self.stream;
        let mut data = timeout(self.limits.step, async {
            stream
                .write_all(&bytes)
                .await
                .map_err(|_| Reason::Transfer)?;
            let size = stream.read_u32().await.map_err(|_| Reason::Transfer)? as usize;
            if !(5..=MAX_PACKET).contains(&size) {
                return Err(Reason::Transfer);
            }
            let mut buf = vec![0; size];
            stream
                .read_exact(&mut buf[..5])
                .await
                .map_err(|_| Reason::Transfer)?;
            // The first five bytes are type and request id (version for INIT).
            if self.id != 0 && buf[1..5] != self.id.to_be_bytes() {
                return Err(Reason::Transfer);
            }
            if buf[0] == 103 && (read == 0 || size > 9 + read as usize) {
                return Err(Reason::Verify);
            }
            if buf[0] == 104 {
                if !list || size < 9 {
                    return Err(Reason::InvalidListing);
                }
                stream
                    .read_exact(&mut buf[5..9])
                    .await
                    .map_err(|_| Reason::Transfer)?;
                let count = u32::from_be_bytes(buf[5..9].try_into().unwrap()) as usize;
                charge_page(&mut self.remaining, count)?;
                stream
                    .read_exact(&mut buf[9..])
                    .await
                    .map_err(|_| Reason::Transfer)?;
            } else {
                stream
                    .read_exact(&mut buf[5..])
                    .await
                    .map_err(|_| Reason::Transfer)?;
            }
            Ok(Bytes::from(buf))
        })
        .await
        .map_err(|_| Reason::Timeout)??;
        self.id = self.id.checked_add(1).ok_or(Reason::Transfer)?;
        let packet = Packet::try_from(&mut data).map_err(|_| Reason::Transfer)?;
        if !data.is_empty() {
            return Err(Reason::Transfer);
        }
        Ok(packet)
    }

    async fn change(&mut self, request: impl Into<Packet>) -> Result<()> {
        match self.call(request).await? {
            Packet::Status(s) if s.status_code == StatusCode::Ok => Ok(()),
            _ => Err(Reason::Directory),
        }
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.dir)
    }

    async fn stat(&mut self, path: String) -> Result<Option<p::FileAttributes>> {
        match self.call(p::Lstat { id: self.id, path }).await? {
            Packet::Attrs(a) => Ok(Some(a.attrs)),
            Packet::Status(s) if s.status_code == StatusCode::NoSuchFile => Ok(None),
            _ => Err(Reason::Directory),
        }
    }

    async fn directory(&mut self, create: bool) -> Result<()> {
        let dir = self.dir.clone();
        let mut path = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty() && *p != ".") {
            if !path.is_empty() || dir.starts_with('/') {
                path.push('/');
            }
            path.push_str(part);
            let mut attrs = self.stat(path.clone()).await?;
            if attrs.is_none() && create {
                self.change(p::MkDir {
                    id: self.id,
                    path: path.clone(),
                    attrs: p::FileAttributes {
                        permissions: Some(0o700),
                        ..p::FileAttributes::empty()
                    },
                })
                .await?;
                attrs = self.stat(path.clone()).await?;
            }
            if !attrs.is_some_and(|a| a.file_type().is_dir()) {
                return Err(Reason::Directory);
            }
        }
        Ok(())
    }

    async fn handle(&mut self, request: impl Into<Packet>) -> Result<String> {
        match self.call(request).await? {
            Packet::Handle(h) if h.handle.len() <= 256 => Ok(h.handle),
            _ => Err(Reason::Directory),
        }
    }

    async fn close(&mut self, handle: String) -> Result<()> {
        self.change(p::Close {
            id: self.id,
            handle,
        })
        .await
    }

    async fn list(&mut self) -> Result<Vec<RemoteFile>> {
        let handle = self
            .handle(p::OpenDir {
                id: self.id,
                path: self.dir.clone(),
            })
            .await?;
        let mut files = Vec::new();
        let mut names = std::collections::HashSet::new();
        self.remaining = MAX_FILES;
        loop {
            match self
                .call(p::ReadDir {
                    id: self.id,
                    handle: handle.clone(),
                })
                .await?
            {
                Packet::Status(s) if s.status_code == StatusCode::Eof => break,
                Packet::Name(page) => {
                    for f in page.files {
                        let name = f.filename;
                        if matches!(name.as_str(), "." | "..") {
                            continue;
                        }
                        if name.is_empty()
                            || name.len() > 255
                            || name.contains('/')
                            || name.chars().any(char::is_control)
                            || !names.insert(name.clone())
                        {
                            return Err(Reason::InvalidListing);
                        }
                        let regular = f.attrs.file_type().is_file();
                        if (f.attrs.permissions.is_none() || (regular && f.attrs.size.is_none()))
                            && parse_name(&name).is_some()
                        {
                            return Err(Reason::InvalidListing);
                        }
                        files.push(RemoteFile {
                            name,
                            regular,
                            bytes: f.attrs.size.unwrap_or(0),
                        });
                    }
                }
                _ => return Err(Reason::InvalidListing),
            }
        }
        self.close(handle).await?;
        Ok(files)
    }

    async fn available(&mut self) -> Result<Option<u64>> {
        if !self.statvfs {
            return Ok(None);
        }
        let data = extensions::StatvfsExtension {
            path: self.dir.clone(),
        }
        .try_into()
        .map_err(|_| Reason::Transfer)?;
        match self
            .call(p::Extended {
                id: self.id,
                request: extensions::STATVFS.into(),
                data,
            })
            .await?
        {
            Packet::ExtendedReply(reply) => {
                let stat: extensions::Statvfs =
                    russh_sftp::de::from_bytes(&mut Bytes::from(reply.data))
                        .map_err(|_| Reason::Transfer)?;
                Ok(Some(stat.blocks_avail.saturating_mul(stat.fragment_size)))
            }
            Packet::Status(s) if s.status_code == StatusCode::OpUnsupported => Ok(None),
            _ => Err(Reason::Transfer),
        }
    }

    async fn reserve(
        &mut self,
        files: &mut Vec<RemoteFile>,
        id: Uuid,
        size: u64,
        plan: Result<Vec<String>>,
    ) -> Result<()> {
        let required = size.saturating_add(GB);
        if let Some(free) = self.available().await?
            && free < required
        {
            // An impossible quota cannot justify deleting any published file.
            // Check disk space first even in that case, crediting only our temps.
            let temps = leftovers(files, id);
            let names: std::collections::HashSet<_> =
                plan.as_ref().unwrap_or(&temps).iter().collect();
            let after = files
                .iter()
                .filter(|f| names.contains(&f.name))
                .fold(free, |sum, f| sum.saturating_add(f.bytes));
            if after < required {
                self.prune(files, temps).await?;
                return Err(Reason::NoSpace);
            }
        }
        self.prune(files, plan?).await
    }

    async fn remove(&mut self, name: &str) -> Result<()> {
        let filename = self.path(name);
        if !self
            .stat(filename.clone())
            .await?
            .is_some_and(|a| a.file_type().is_file())
        {
            return Err(Reason::Directory);
        }
        self.change(p::Remove {
            id: self.id,
            filename,
        })
        .await
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let newpath = self.path(to);
        if self.stat(newpath.clone()).await?.is_some() {
            return Err(Reason::Directory);
        }
        self.change(p::Rename {
            id: self.id,
            oldpath: self.path(from),
            newpath,
        })
        .await
    }

    async fn open(&mut self, name: &str, write: bool) -> Result<String> {
        use p::OpenFlags as F;
        let pflags = if write {
            F::WRITE | F::CREATE | F::EXCLUDE
        } else {
            F::READ
        };
        let mut attrs = p::FileAttributes::empty();
        if write {
            attrs.permissions = Some(0o600);
        }
        self.handle(p::Open {
            id: self.id,
            filename: self.path(name),
            pflags,
            attrs,
        })
        .await
    }

    async fn write(&mut self, handle: &str, offset: u64, data: &[u8]) -> Result<()> {
        self.change(p::Write {
            id: self.id,
            handle: handle.into(),
            offset,
            data: data.to_vec(),
        })
        .await
    }

    async fn small(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let handle = self.open(name, true).await?;
        self.write(&handle, 0, data).await?;
        self.close(handle).await?;
        self.verify(name, data.len() as u64, Sha256::digest(data).into())
            .await
    }

    async fn verify(&mut self, name: &str, size: u64, expected: [u8; 32]) -> Result<()> {
        if !self
            .stat(self.path(name))
            .await?
            .is_some_and(|a| a.file_type().is_file() && a.size == Some(size))
        {
            return Err(Reason::Verify);
        }
        let handle = self.open(name, false).await?;
        let mut hash = Sha256::new();
        let mut offset = 0;
        loop {
            let len = (size - offset).saturating_add(1).min(self.block as u64) as u32;
            let start = Instant::now();
            match self
                .call(p::Read {
                    id: self.id,
                    handle: handle.clone(),
                    offset,
                    len,
                })
                .await?
            {
                Packet::Status(s) if s.status_code == StatusCode::Eof => break,
                Packet::Data(d) if !d.data.is_empty() && d.data.len() <= len as usize => {
                    offset = offset.saturating_add(d.data.len() as u64);
                    if offset > size {
                        return Err(Reason::Verify);
                    }
                    self.pace(start, d.data.len()).await;
                    hash.update(d.data);
                }
                _ => return Err(Reason::Verify),
            }
        }
        self.close(handle).await?;
        if offset != size || hash.finalize()[..] != expected {
            return Err(Reason::Verify);
        }
        Ok(())
    }

    async fn pace(&self, start: Instant, bytes: usize) {
        let elapsed = Duration::from_secs_f64(bytes as f64 / self.limits.rate as f64);
        if start.elapsed() < elapsed {
            tokio::time::sleep_until(start + elapsed).await;
        }
    }

    async fn owned(&mut self, id: Uuid, create: bool) -> Result<Vec<RemoteFile>> {
        self.directory(create).await?;
        let files = self.list().await?;
        let value = id.to_string();
        if files.is_empty() && create {
            self.small(MARKER, value.as_bytes()).await?;
        } else {
            if !files
                .iter()
                .any(|f| f.name == MARKER && f.regular && f.bytes <= 4096)
            {
                return Err(Reason::ForeignDirectory);
            }
            // A UUID is exactly 36 bytes. Even a lying server can send at most 37.
            self.verify(
                MARKER,
                value.len() as u64,
                Sha256::digest(value.as_bytes()).into(),
            )
            .await
            .map_err(|r| {
                if r == Reason::Verify {
                    Reason::ForeignDirectory
                } else {
                    r
                }
            })?;
        }
        Ok(files)
    }

    async fn probe(
        &mut self,
        id: Uuid,
        size: u64,
        settings: &Settings,
        now: i64,
    ) -> Result<(usize, u64)> {
        let mut files = self.owned(id, true).await?;
        let sample = b"router";
        // Check the upload quota, but only reclaim our temps during setup.
        // The sample needs disk space without counting against the backup quota.
        let plan = deletions(&files, Some(size), settings, id, now).map(|_| leftovers(&files, id));
        self.reserve(&mut files, id, size.max(sample.len() as u64), plan)
            .await?;
        let tmp = format!("{}{}.zst", prefix(id), Uuid::new_v4());
        let renamed = format!("{}{}.zst", prefix(id), Uuid::new_v4());
        self.small(&tmp, sample).await?;
        self.rename(&tmp, &renamed).await?;
        self.remove(&renamed).await?;
        Ok(totals(&files))
    }
}

fn next_file(files: Vec<Entry>, progress: &Progress, now: i64) -> Option<Entry> {
    let mut eligible = files.into_iter().filter(|e| e.at <= now);
    let Some(at) = progress.file_at.filter(|at| *at <= now) else {
        return eligible.next();
    };
    eligible
        .filter(|e| {
            e.at > at || (e.at == at && !progress.names_at_time.iter().any(|s| s == name(e)))
        })
        .min_by_key(|e| e.at)
}

async fn local(file: &Entry, time: Duration) -> Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW);
    let input = step(time, Reason::LocalFile, options.open(&file.path)).await?;
    let meta = step(time, Reason::LocalFile, input.metadata()).await?;
    if !meta.is_file() || meta.len() != file.bytes {
        return Err(Reason::LocalFile);
    }
    Ok(input)
}

impl Remote {
    async fn prune(&mut self, files: &mut Vec<RemoteFile>, remove: Vec<String>) -> Result<()> {
        for old in &remove {
            self.remove(old).await?;
        }
        let remove: std::collections::HashSet<_> = remove.into_iter().collect();
        files.retain(|f| !remove.contains(&f.name));
        Ok(())
    }

    async fn transfer(
        &mut self,
        saved: &Saved,
        s: &Settings,
        entry: &Entry,
        now: i64,
    ) -> Result<(usize, u64)> {
        let mut files = self.owned(saved.id, false).await?;
        let mut input = local(entry, self.limits.step).await?;
        let dest = name(entry);
        // A rename may have succeeded just before a lost reply, cancellation
        // or failed status write. Verify it, never upload or replace it again.
        let existing = files.iter().find(|f| f.name == dest);
        if existing.is_some_and(|f| !f.regular || f.bytes != entry.bytes) {
            return Err(Reason::Verify);
        }
        let tmp = format!("{}{}.zst", prefix(saved.id), Uuid::new_v4());
        let handle = if existing.is_none() {
            let plan = deletions(&files, Some(entry.bytes), s, saved.id, now);
            self.reserve(&mut files, saved.id, entry.bytes, plan)
                .await?;
            Some(self.open(&tmp, true).await?)
        } else {
            None
        };
        let mut hash = Sha256::new();
        let mut offset = 0;
        let mut buf = vec![0; self.block];
        while offset < entry.bytes {
            let start = Instant::now();
            let len = (entry.bytes - offset).min(self.block as u64) as usize;
            step(
                self.limits.step,
                Reason::LocalFile,
                input.read_exact(&mut buf[..len]),
            )
            .await?;
            hash.update(&buf[..len]);
            if let Some(handle) = &handle {
                self.write(handle, offset, &buf[..len]).await?;
                self.pace(start, len).await;
            }
            offset += len as u64;
        }
        if let Some(handle) = handle {
            self.close(handle).await?;
            self.verify(&tmp, entry.bytes, hash.finalize().into())
                .await?;
            self.rename(&tmp, dest).await?;
            files.push(RemoteFile {
                name: dest.into(),
                regular: true,
                bytes: entry.bytes,
            });
        } else {
            self.verify(dest, entry.bytes, hash.finalize().into())
                .await?;
        }
        let remove = deletions(&files, None, s, saved.id, now)?;
        self.prune(&mut files, remove).await?;
        Ok(totals(&files))
    }
}

struct Running<'a>(&'a AtomicBool);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Backups {
    pub(crate) async fn run_offsite(self: Arc<Self>) -> anyhow::Result<()> {
        if self.turso {
            return Ok(());
        }
        loop {
            if self
                .upload_once(|| chrono::Utc::now().timestamp(), LIMITS)
                .await
            {
                continue;
            }
            tokio::select! {
                _ = self.offsite.wake.notified() => (),
                _ = sleep(Duration::from_secs(60)) => (),
            }
        }
    }

    async fn upload_once(&self, clock: impl Fn() -> i64, limits: Limits) -> bool {
        let mut cancel = self.offsite.cancel.subscribe();
        let Ok(_gate) = self.offsite.gate.try_lock() else {
            return false;
        };
        let Ok(Some(mut saved)) = self.read_settings() else {
            return false;
        };
        let now = clock();
        if self.turso
            || !saved.enabled
            || saved
                .progress
                .failure
                .is_some_and(|f| now.saturating_sub(f.at) < HOUR)
        {
            return false;
        }
        let entry = match self.scan(None) {
            Ok(files) => match next_file(files, &saved.progress, now) {
                Some(entry) => entry,
                None => {
                    if self.offsite.unsaved.lock().unwrap().is_some() {
                        self.remember_offsite(&saved);
                    }
                    return false;
                }
            },
            Err(_) => {
                saved.progress.fail(now, Reason::LocalFile);
                self.remember_offsite(&saved);
                return false;
            }
        };
        self.offsite.uploading.store(true, Ordering::Relaxed);
        let _running = Running(&self.offsite.uploading);
        let work = async {
            let s = saved.settings.as_ref().ok_or(Reason::SettingsUnreadable)?;
            let trusted = saved
                .host_key
                .as_deref()
                .and_then(|k| PublicKey::from_openssh(k).ok())
                .ok_or(Reason::SettingsUnreadable)?;
            let check = HostCheck {
                trusted: Some(trusted),
                seen: Arc::default(),
            };
            let mut remote = Remote::connect(s, &saved, check, limits).await?;
            remote.transfer(&saved, s, &entry, now).await
        };
        let result = tokio::select! {
            biased;
            _ = cancel.changed() => return false,
            result = timeout(limits.total, work) => result.unwrap_or(Err(Reason::Timeout)),
        };
        let at = clock();
        let p = &mut saved.progress;
        match result {
            Ok((count, bytes)) => {
                if p.file_at != Some(entry.at) {
                    p.names_at_time.clear();
                }
                p.names_at_time.push(name(&entry).into());
                p.file_at = Some(entry.at);
                p.last_success = Some(at);
                p.count = count;
                p.bytes = bytes;
                p.failure = None;
                p.urgent = None;
            }
            Err(reason) => p.fail(at, reason),
        }
        self.remember_offsite(&saved);
        result.is_ok()
    }

    async fn edit(&self) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        // A settings request interrupts a transfer. A second test waits at
        // most two seconds, then receives a retryable code, never a long queue.
        self.offsite.cancel.send_replace(());
        timeout(Duration::from_secs(2), self.offsite.gate.lock())
            .await
            .map_err(|_| Reason::Busy)
    }

    async fn public_key(&self) -> Result<Reply> {
        if let Some(saved) = self.read_settings()? {
            return Ok(Reply::Key {
                public_key: saved.public()?,
            });
        }
        let _guard = self.edit().await?;
        let saved = match self.read_settings()? {
            Some(s) => s,
            None => {
                let key = PrivateKey::random(&mut rand_0_10::rng(), Algorithm::Ed25519)
                    .map_err(|_| Reason::SaveFailed)?;
                let saved = Saved {
                    private_key: key
                        .to_openssh(LineEnding::LF)
                        .map_err(|_| Reason::SaveFailed)?,
                    id: Uuid::new_v4(),
                    enabled: false,
                    settings: None,
                    host_key: None,
                    progress: Progress::default(),
                    revision: [0; 32],
                };
                self.save_settings(&saved)?;
                saved
            }
        };
        Ok(Reply::Key {
            public_key: saved.public()?,
        })
    }

    async fn disable(&self) -> Result<Reply> {
        let _guard = self.edit().await?;
        if let Some(mut saved) = self.read_settings()?
            && saved.enabled
        {
            saved.enabled = false;
            self.save_settings(&saved)?;
        }
        *self.offsite.pending_key.lock().unwrap() = None;
        Ok(Reply::Ok)
    }

    async fn configure(&self, request: Request, now: i64, limits: Limits) -> Result<Reply> {
        let s = request.settings;
        if !s.valid() || self.turso {
            return Err(Reason::Invalid);
        }
        let _guard = self.edit().await?;
        let mut saved = self.read_settings()?.ok_or(Reason::Invalid)?;
        let known = saved.enabled && saved.settings.as_ref().is_some_and(|old| old.same_host(&s));
        let trusted = if known {
            Some(
                PublicKey::from_openssh(
                    saved
                        .host_key
                        .as_deref()
                        .ok_or(Reason::SettingsUnreadable)?,
                )
                .map_err(|_| Reason::SettingsUnreadable)?,
            )
        } else if let Some(fingerprint) = request.fingerprint {
            let pending = self.offsite.pending_key.lock().unwrap();
            let (_, _, key) = pending
                .as_ref()
                .filter(|(host, port, key)| {
                    host == &s.host
                        && *port == s.port
                        && key.fingerprint(HashAlg::Sha256).to_string() == fingerprint
                })
                .ok_or(Reason::FingerprintChanged)?;
            Some(key.clone())
        } else {
            None
        };
        let seen = Arc::new(OnceLock::new());
        let check = HostCheck {
            trusted: trusted.clone(),
            seen: seen.clone(),
        };
        let mut remote = match Remote::connect(&s, &saved, check, limits).await {
            Err(Reason::FingerprintChanged) if trusted.is_none() => {
                let key = seen.get().ok_or(Reason::Connect)?;
                *self.offsite.pending_key.lock().unwrap() = Some((s.host, s.port, key.clone()));
                return Ok(Reply::Confirm {
                    fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                });
            }
            Err(Reason::FingerprintChanged) if known => {
                saved.progress.fail(now, Reason::FingerprintChanged);
                self.remember_offsite(&saved);
                return Err(Reason::FingerprintChanged);
            }
            result => result?,
        };
        let size = self
            .scan(None)
            .map_err(|_| Reason::LocalFile)?
            .into_iter()
            .find(|e| e.at <= now)
            .map_or(0, |e| e.bytes);
        let (count, bytes) = remote.probe(saved.id, size, &s, now).await?;
        if !saved.enabled
            || !saved
                .settings
                .as_ref()
                .is_some_and(|old| old.same_directory(&s))
        {
            saved.progress = Progress {
                enabled_at: now,
                ..Default::default()
            };
        }
        saved.progress.count = count;
        saved.progress.bytes = bytes;
        saved.progress.failure = None;
        saved.progress.urgent = None;
        saved.enabled = true;
        saved.host_key = Some(
            trusted
                .ok_or(Reason::Connect)?
                .to_openssh()
                .map_err(|_| Reason::SaveFailed)?,
        );
        saved.settings = Some(s);
        self.save_settings(&saved)?;
        *self.offsite.pending_key.lock().unwrap() = None;
        drop(remote);
        drop(_guard);
        self.offsite.wake.notify_one();
        Ok(Reply::Ok)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    settings: Settings,
    fingerprint: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Reply {
    Ok,
    Key {
        #[serde(rename = "publicKey")]
        public_key: String,
    },
    Confirm {
        fingerprint: String,
    },
    Failed {
        reason: Reason,
    },
}

fn reply(result: Result<Reply>) -> Json<Reply> {
    Json(result.unwrap_or_else(|reason| Reply::Failed { reason }))
}

async fn admin(
    state: &ServerState,
    headers: &HeaderMap,
    addr: SocketAddr,
    action: &str,
) -> std::result::Result<Arc<Backups>, AppError> {
    let session = require_admin_session(state, headers).await?;
    if state.store.backups.turso {
        return Err(AppError::NotFound("unavailable".into()));
    }
    let meta = crate::client_meta::extract_client_metadata(headers, addr);
    state
        .store
        .record_admin_audit(Some(&session.email), action, None, meta.ip.as_deref())
        .await
        .map_err(|_| AppError::Internal("save_failed".into()))?;
    Ok(state.store.backups.clone())
}

pub(crate) async fn key(
    State(state): State<ServerState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> std::result::Result<Json<Reply>, AppError> {
    let backups = admin(&state, &headers, addr, "database_backup.offsite.key").await?;
    Ok(reply(backups.public_key().await))
}

pub(crate) async fn put(
    State(state): State<ServerState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: std::result::Result<Json<Request>, JsonRejection>,
) -> std::result::Result<Json<Reply>, AppError> {
    let backups = admin(&state, &headers, addr, "database_backup.offsite.save").await?;
    let Ok(Json(request)) = request else {
        return Ok(reply(Err(Reason::Invalid)));
    };
    Ok(reply(
        timeout(
            Duration::from_secs(45),
            backups.configure(request, chrono::Utc::now().timestamp(), LIMITS),
        )
        .await
        .unwrap_or(Err(Reason::Timeout)),
    ))
}

pub(crate) async fn delete(
    State(state): State<ServerState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> std::result::Result<Json<Reply>, AppError> {
    let backups = admin(&state, &headers, addr, "database_backup.offsite.disable").await?;
    Ok(reply(backups.disable().await))
}

#[cfg(test)]
mod tests;
