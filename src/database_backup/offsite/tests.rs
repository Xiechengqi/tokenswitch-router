use super::*;
use crate::{database_backup::tests::fixture, test_support::TestDirectory};
use russh::{
    Channel, ChannelId,
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::atomic::{AtomicU64, AtomicUsize},
};

fn settings(port: u16) -> Settings {
    Settings {
        host: "127.0.0.1".into(),
        port,
        username: "backup".into(),
        directory: "copies/site".into(),
        daily: 14,
        limit_gb: 1,
    }
}

fn daily(second: u8) -> String {
    format!("19700101T0000{second:02}Z-daily-0230.db.zst")
}

fn file(name: String, bytes: u64) -> RemoteFile {
    RemoteFile {
        name,
        bytes,
        regular: true,
    }
}

#[test]
fn only_owned_regular_files_are_eligible_and_future_files_protect_the_latest_valid_copy() {
    let id = Uuid::new_v4();
    let s = Settings {
        daily: 1,
        ..settings(22)
    };
    let tmp = format!("{}{}.zst", prefix(id), Uuid::new_v4());
    let mut files = vec![
        file("other.db.zst".into(), u64::MAX),
        file(
            format!("{}{}.zst", prefix(Uuid::new_v4()), Uuid::new_v4()),
            100,
        ),
        file(format!("{}someone.zst", prefix(id)), 2),
        file(tmp.clone(), 512),
        RemoteFile {
            regular: false,
            ..file(daily(3), u64::MAX)
        }, // directory
        RemoteFile {
            regular: false,
            ..file(daily(4), u64::MAX)
        }, // symlink
        file(daily(2), 10),
        file(daily(1), 15),
        file(daily(5), 20),
        file(daily(9), 5),
    ];
    let before = |size| deletions(&files, Some(size), &s, id, 5);
    assert_eq!(before(GB - 50).unwrap(), std::slice::from_ref(&tmp));
    assert_eq!(before(GB - 49).unwrap(), [tmp.clone(), daily(1)]);
    assert_eq!(before(GB - 25).unwrap(), [tmp, daily(1), daily(2)]);
    assert_eq!(before(GB - 24), Err(Reason::LimitTooSmall));
    assert_eq!(before(u64::MAX), Err(Reason::LimitTooSmall));
    assert_eq!(
        deletions(&files, None, &s, id, 5).unwrap(),
        [daily(1), daily(2)]
    );
    files.push(file(daily(0), u64::MAX));
    assert_eq!(totals(&files), (5, u64::MAX));
    assert_eq!(
        deletions(&files, Some(1), &s, id, 5).unwrap().last(),
        Some(&daily(0))
    );
    files.push(file(daily(8), u64::MAX));
    assert_eq!(
        deletions(&files, Some(1), &s, id, 5),
        Err(Reason::LimitTooSmall)
    );
}

#[test]
fn retention_only_after_publish_and_upgrade_versions_are_distinct() {
    let s = settings(22);
    let id = Uuid::new_v4();
    let upgrade = |i, v| format!("19700101T00000{i}Z-before-migration-{v:04}.db.zst");
    let manual = |i| format!("19700101T00001{i}Z-manual-0230.db.zst");
    let mut files: Vec<_> = [224, 225, 226, 227, 227]
        .into_iter()
        .enumerate()
        .map(|(i, v)| file(upgrade(i, v), 1))
        .collect();
    files.extend((0..4).map(|i| file(manual(i), 2)));
    files.extend((20..35).map(|i| file(daily(i), 3)));
    assert!(deletions(&files, Some(4), &s, id, 35).unwrap().is_empty());
    assert_eq!(
        deletions(&files, None, &s, id, 35).unwrap(),
        [upgrade(0, 224), upgrade(3, 227), manual(0), daily(20)]
    );
}

#[test]
fn inputs_and_warning_thresholds() {
    let mut s = settings(22);
    for host in ["backup.home", "10.0.0.2", "::1"] {
        s.host = host.into();
        assert!(s.valid());
    }
    for host in [
        "",
        "x y",
        "a\n",
        "x:22",
        "https://x",
        "999.0.0.0",
        "a..b",
        "a-.b",
    ] {
        s.host = host.into();
        assert!(!s.valid());
    }
    for dir in ["", "..", "a/../b", "dir\t", "users/a b", "/"] {
        assert!(
            !Settings {
                directory: dir.into(),
                ..settings(22)
            }
            .valid()
        );
    }
    for user in ["", "x y", "user\r"] {
        assert!(
            !Settings {
                username: user.into(),
                ..settings(22)
            }
            .valid()
        );
    }
    for (daily, limit_gb) in [(0, 1), (91, 20), (5, 0), (5, 2001)] {
        assert!(
            !Settings {
                daily,
                limit_gb,
                ..settings(22)
            }
            .valid()
        );
    }
    assert!(
        Settings {
            daily: 90,
            limit_gb: 2000,
            directory: "/var/backup".into(),
            ..settings(22)
        }
        .valid()
    );
    let mut progress = Progress {
        enabled_at: 10,
        ..Default::default()
    };
    progress.fail(12, Reason::Connect);
    assert!(progress.warning(10 + 48 * HOUR).is_none());
    assert_eq!(
        progress.warning(11 + 48 * HOUR).unwrap().reason,
        Some(Reason::Connect)
    );
    progress.fail(13, Reason::LimitTooSmall);
    assert_eq!(
        progress.warning(13).unwrap().reason,
        Some(Reason::LimitTooSmall)
    );
}

#[tokio::test]
async fn settings_are_private_and_corruption_never_creates_a_new_identity() {
    let (_dir, config) = fixture();
    let b = Backups::new(&config, 0);
    let path = b.config_path();
    assert!(b.view().unwrap().offsite.unwrap().public_key.is_none());
    assert!(!path.exists());
    let key = b.public_key().await.unwrap();
    assert!(!format!("{key:?}").contains("PRIVATE"));
    let view = serde_json::to_string(&b.view().unwrap()).unwrap();
    assert!(
        view.contains("ssh-ed25519 ") && !view.contains("PRIVATE") && !view.contains("privateKey")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let restarted = Backups::new(&config, 123);
    assert_eq!(
        serde_json::to_value(key).unwrap(),
        serde_json::to_value(restarted.public_key().await.unwrap()).unwrap()
    );
    assert!(restarted.offsite_alert(90 * HOUR).is_none());
    fs::write(&path, "broken").unwrap();
    assert_eq!(
        restarted.public_key().await.unwrap_err(),
        Reason::SettingsUnreadable
    );
    assert_eq!(
        restarted.disable().await.unwrap_err(),
        Reason::SettingsUnreadable
    );
    assert_eq!(
        restarted.offsite_view().reason,
        Some(Reason::SettingsUnreadable)
    );
    assert_eq!(
        restarted.offsite_alert(0).unwrap().reason,
        Some(Reason::SettingsUnreadable)
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "broken");
}

#[tokio::test(start_paused = true)]
async fn bounded_steps_and_busy_timeout_use_virtual_time() {
    let pending = std::future::pending::<std::io::Result<()>>();
    assert_eq!(
        step(Duration::from_millis(5), Reason::Connect, pending).await,
        Err(Reason::Timeout)
    );
    let b = Backups::default();
    let _gate = b.offsite.gate.lock().await;
    assert_eq!(b.disable().await.unwrap_err(), Reason::Busy);
}

#[derive(Default)]
struct TransferTrace {
    limits: Option<(&'static str, Vec<u8>)>,
    queries: usize,
    reads: Vec<u32>,
    writes: Vec<usize>,
}

struct Machine {
    root: TestDirectory,
    key: Mutex<PrivateKey>,
    offered: AtomicUsize,
    free: AtomicU64,
    interrupt: AtomicBool,
    corrupt: AtomicBool,
    hang: AtomicBool,
    writing: Notify,
    writes: AtomicUsize,
    trace: Mutex<TransferTrace>,
    sizes: Mutex<HashMap<String, u64>>,
    bad_name: Mutex<Option<String>>,
}

fn private() -> PrivateKey {
    PrivateKey::random(&mut rand_0_10::rng(), Algorithm::Ed25519).unwrap()
}

impl Machine {
    fn path(&self, path: &str) -> PathBuf {
        assert!(!path.contains(".."));
        self.root.path().join(path.trim_start_matches('/'))
    }

    async fn start() -> (Arc<Self>, Settings) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let settings = settings(listener.local_addr().unwrap().port());
        let machine = Arc::new(Self {
            root: TestDirectory::new().unwrap(),
            key: Mutex::new(private()),
            offered: AtomicUsize::new(0),
            free: AtomicU64::new(10 * GB),
            interrupt: AtomicBool::new(false),
            corrupt: AtomicBool::new(false),
            hang: AtomicBool::new(false),
            writing: Notify::new(),
            writes: AtomicUsize::new(0),
            trace: Mutex::default(),
            sizes: Mutex::default(),
            bad_name: Mutex::default(),
        });
        let server = machine.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let config = server::Config {
                    keys: vec![server.key.lock().unwrap().clone()],
                    auth_rejection_time: Duration::ZERO,
                    ..Default::default()
                };
                let handler = Ssh {
                    machine: server.clone(),
                    channel: None,
                };
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(Arc::new(config), socket, handler).await
                    {
                        let _ = session.await;
                    }
                });
            }
        });
        (machine, settings)
    }
}

struct Ssh {
    machine: Arc<Machine>,
    channel: Option<Channel<Msg>>,
}
impl server::Handler for Ssh {
    type Error = russh::Error;
    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        _: &PublicKey,
    ) -> std::result::Result<Auth, Self::Error> {
        self.machine.offered.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: &PublicKey,
    ) -> std::result::Result<Auth, Self::Error> {
        Ok(
            if user == "backup" && key.algorithm() == Algorithm::Ed25519 {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> std::result::Result<(), Self::Error> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> std::result::Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        session.channel_success(id)?;
        russh_sftp::server::run(
            self.channel.take().unwrap().into_stream(),
            Files {
                machine: self.machine.clone(),
                session: session.handle(),
                listed: false,
            },
        )
        .await;
        Ok(())
    }
}

struct Files {
    machine: Arc<Machine>,
    session: server::Handle,
    listed: bool,
}
type Response<T> = std::result::Result<T, StatusCode>;
fn ok(id: u32) -> Response<p::Status> {
    Ok(p::Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    })
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Response<p::Version> {
        let mut v = p::Version::new();
        v.extensions.insert(extensions::STATVFS.into(), "2".into());
        if let Some((version, _)) = &self.machine.trace.lock().unwrap().limits {
            v.extensions
                .insert(extensions::LIMITS.into(), (*version).into());
        }
        Ok(v)
    }

    async fn extended(&mut self, id: u32, request: String, data: Vec<u8>) -> Response<Packet> {
        if request == extensions::LIMITS {
            assert!(data.is_empty());
            let mut trace = self.machine.trace.lock().unwrap();
            trace.queries += 1;
            let data = trace.limits.as_ref().unwrap().1.clone();
            return Ok(Packet::ExtendedReply(p::ExtendedReply { id, data }));
        }
        assert_eq!(request, extensions::STATVFS);
        let mut data = vec![0; 11 * 8];
        data[8..16].copy_from_slice(&1u64.to_be_bytes());
        data[32..40].copy_from_slice(&self.machine.free.load(Ordering::SeqCst).to_be_bytes());
        Ok(Packet::ExtendedReply(p::ExtendedReply { id, data }))
    }

    async fn lstat(&mut self, id: u32, path: String) -> Response<p::Attrs> {
        let meta =
            fs::symlink_metadata(self.machine.path(&path)).map_err(|_| StatusCode::NoSuchFile)?;
        Ok(p::Attrs {
            id,
            attrs: (&meta).into(),
        })
    }

    async fn mkdir(&mut self, id: u32, path: String, _: p::FileAttributes) -> Response<p::Status> {
        fs::create_dir(self.machine.path(&path)).map_err(|_| StatusCode::Failure)?;
        ok(id)
    }

    async fn opendir(&mut self, id: u32, path: String) -> Response<p::Handle> {
        self.listed = false;
        Ok(p::Handle { id, handle: path })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Response<p::Name> {
        if self.listed {
            return Err(StatusCode::Eof);
        }
        self.listed = true;
        let mut files: Vec<_> = fs::read_dir(self.machine.path(&handle))
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let m = fs::symlink_metadata(e.path()).unwrap();
                let mut f = p::File::new(e.file_name().to_str().unwrap(), (&m).into());
                if let Some(&size) = self.machine.sizes.lock().unwrap().get(&f.filename) {
                    f.attrs.size = Some(size);
                }
                f
            })
            .collect();
        if let Some(bad) = self.machine.bad_name.lock().unwrap().clone() {
            files.push(p::File::dummy(bad));
        }
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(p::Name { id, files })
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        flags: p::OpenFlags,
        _: p::FileAttributes,
    ) -> Response<p::Handle> {
        let opts: fs::OpenOptions = flags.into();
        opts.open(self.machine.path(&path))
            .map_err(|_| StatusCode::Failure)?;
        Ok(p::Handle { id, handle: path })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Response<p::Status> {
        if offset > 0 && self.machine.interrupt.load(Ordering::SeqCst) {
            let _ = self
                .session
                .disconnect(
                    russh::Disconnect::ByApplication,
                    String::new(),
                    String::new(),
                )
                .await;
            return Err(StatusCode::ConnectionLost);
        }
        if self.machine.hang.load(Ordering::SeqCst) {
            self.machine.writing.notify_one();
            std::future::pending::<()>().await;
        }
        self.machine.writes.fetch_add(1, Ordering::SeqCst);
        self.machine.trace.lock().unwrap().writes.push(data.len());
        let mut f = fs::OpenOptions::new()
            .write(true)
            .open(self.machine.path(&handle))
            .unwrap();
        f.seek(SeekFrom::Start(offset)).unwrap();
        f.write_all(&data).unwrap();
        ok(id)
    }

    async fn read(&mut self, id: u32, handle: String, offset: u64, len: u32) -> Response<p::Data> {
        if !handle.ends_with(MARKER) {
            self.machine.trace.lock().unwrap().reads.push(len);
        }
        let mut f = fs::File::open(self.machine.path(&handle)).unwrap();
        f.seek(SeekFrom::Start(offset)).unwrap();
        let mut data = vec![0; len as usize];
        let n = f.read(&mut data).unwrap();
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        if self.machine.corrupt.load(Ordering::SeqCst) && !handle.ends_with(MARKER) {
            data[0] ^= 1;
        }
        Ok(p::Data { id, data })
    }

    async fn close(&mut self, id: u32, _: String) -> Response<p::Status> {
        ok(id)
    }
    async fn remove(&mut self, id: u32, path: String) -> Response<p::Status> {
        fs::remove_file(self.machine.path(&path)).map_err(|_| StatusCode::Failure)?;
        ok(id)
    }

    async fn rename(&mut self, id: u32, from: String, to: String) -> Response<p::Status> {
        fs::rename(self.machine.path(&from), self.machine.path(&to))
            .map_err(|_| StatusCode::Failure)?;
        ok(id)
    }
}

async fn configure(b: &Backups, s: &Settings, fingerprint: Option<String>) -> Result<Reply> {
    b.configure(
        Request {
            settings: s.clone(),
            fingerprint,
        },
        100,
        LIMITS,
    )
    .await
}

async fn probe(b: &Backups, s: &Settings) -> String {
    b.public_key().await.unwrap();
    let Reply::Confirm { fingerprint } = configure(b, s, None).await.unwrap() else {
        panic!("expected first contact")
    };
    assert!(fingerprint.starts_with("SHA256:"));
    fingerprint
}

async fn enable(b: &Backups, s: &Settings) {
    let fingerprint = probe(b, s).await;
    assert!(matches!(
        configure(b, s, Some(fingerprint)).await,
        Ok(Reply::Ok)
    ));
}

fn publish(b: &Backups, i: u8, data: &[u8]) {
    b.directory(true).unwrap();
    fs::write(b.dir.join(daily(i)), data).unwrap();
}

#[tokio::test]
async fn transfer_negotiates_limits_once_and_uses_the_same_block_for_write_and_readback() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    enable(&b, &s).await;
    let limits = |packet, read, write| {
        [packet, read, write, 0u64]
            .into_iter()
            .flat_map(u64::to_be_bytes)
            .collect()
    };
    let cases = [
        (None, 0, 32 * 1024),
        (Some(("2", limits(0, 0, 0))), 0, 32 * 1024),
        (Some(("1", limits(0, 0, 0))), 1, 255 * 1024),
        (Some(("1", limits(262144, 65536, 131072))), 1, 65536),
        (Some(("1", limits(0, 0, 98304))), 1, 98304),
        (Some(("1", limits(65536, u64::MAX, 0))), 1, 65536 - 1024),
        (Some(("1", limits(128, 0, 0))), 1, 32 * 1024),
        (Some(("1", vec![0; 31])), 1, 32 * 1024),
    ];
    for (i, (limits, queries, block)) in cases.into_iter().enumerate() {
        *m.trace.lock().unwrap() = TransferTrace {
            limits,
            ..Default::default()
        };
        let data = vec![i as u8; block + 7];
        publish(&b, i as u8, &data);
        assert!(b.upload_once(|| 101, LIMITS).await);
        let trace = m.trace.lock().unwrap();
        assert_eq!(trace.queries, queries);
        assert_eq!(trace.writes, [block, 7]);
        assert_eq!(trace.reads, [block as u32, 8, 1]);
        assert_eq!(
            fs::read(m.path(&s.directory).join(daily(i as u8))).unwrap(),
            data
        );
    }
}

#[tokio::test]
async fn discovery_and_changed_keys_never_offer_login_credentials() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, mut s) = Machine::start().await;
    let seen = probe(&b, &s).await;
    assert_eq!(m.offered.load(Ordering::SeqCst), 0);
    assert_eq!(
        configure(&b, &s, Some("different".into()))
            .await
            .unwrap_err(),
        Reason::FingerprintChanged
    );
    *m.key.lock().unwrap() = private();
    assert_eq!(
        configure(&b, &s, Some(seen)).await.unwrap_err(),
        Reason::FingerprintChanged
    );
    assert_eq!(m.offered.load(Ordering::SeqCst), 0);
    enable(&b, &s).await;
    s.limit_gb = 2;
    s.daily = 5;
    assert!(matches!(configure(&b, &s, None).await, Ok(Reply::Ok)));
    assert_eq!(m.offered.load(Ordering::SeqCst), 2);
    let (other, other_s) = Machine::start().await;
    probe(&b, &other_s).await;
    assert_eq!(other.offered.load(Ordering::SeqCst), 0);
    *m.key.lock().unwrap() = private();
    publish(&b, 1, b"abc");
    assert!(!b.upload_once(|| 101, LIMITS).await);
    assert_eq!(m.offered.load(Ordering::SeqCst), 2);
    assert_eq!(
        b.offsite_alert(101).unwrap().reason,
        Some(Reason::FingerprintChanged)
    );
    assert_eq!(
        configure(&b, &s, None).await.unwrap_err(),
        Reason::FingerprintChanged
    );
    assert_eq!(m.offered.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn re_enabling_the_same_address_requires_confirmation_of_the_new_host_key() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    let old = probe(&b, &s).await;
    assert!(matches!(
        configure(&b, &s, Some(old.clone())).await,
        Ok(Reply::Ok)
    ));
    let replacement = private();
    let expected = replacement
        .public_key()
        .fingerprint(HashAlg::Sha256)
        .to_string();
    *m.key.lock().unwrap() = replacement;
    assert_eq!(
        configure(&b, &s, None).await.unwrap_err(),
        Reason::FingerprintChanged
    );
    assert_eq!(
        b.offsite_alert(100).unwrap().reason,
        Some(Reason::FingerprintChanged)
    );
    b.disable().await.unwrap();
    let seen = probe(&b, &s).await;
    assert_eq!(seen, expected);
    assert_ne!(seen, old);
    assert_eq!(
        configure(&b, &s, Some(old)).await.unwrap_err(),
        Reason::FingerprintChanged
    );
    assert!(!b.offsite_view().enabled);
    assert_eq!(m.offered.load(Ordering::SeqCst), 1);
    assert!(matches!(configure(&b, &s, Some(seen)).await, Ok(Reply::Ok)));
    assert_eq!(m.offered.load(Ordering::SeqCst), 2);
    publish(&b, 1, b"new");
    assert!(b.upload_once(|| 101, LIMITS).await);
    assert_eq!(
        fs::read(m.path(&s.directory).join(daily(1))).unwrap(),
        b"new"
    );
}

#[tokio::test]
async fn ownership_unmarked_nonempty_bad_names_and_another_site_are_rejected() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    let path = m.path(&s.directory);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("other"), "keep").unwrap();
    let fp = probe(&b, &s).await;
    assert_eq!(
        configure(&b, &s, Some(fp.clone())).await.unwrap_err(),
        Reason::ForeignDirectory
    );
    assert!(!path.join(MARKER).exists());
    fs::write(path.join(MARKER), Uuid::new_v4().to_string()).unwrap();
    assert_eq!(
        configure(&b, &s, Some(fp.clone())).await.unwrap_err(),
        Reason::ForeignDirectory
    );
    fs::write(path.join(MARKER), vec![1; 4097]).unwrap();
    assert_eq!(
        configure(&b, &s, Some(fp.clone())).await.unwrap_err(),
        Reason::ForeignDirectory
    );
    for name in ["../bad", "foo\n"] {
        *m.bad_name.lock().unwrap() = Some(name.into());
        assert_eq!(
            configure(&b, &s, Some(fp.clone())).await.unwrap_err(),
            Reason::InvalidListing
        );
    }
    assert_eq!(fs::read(path.join("other")).unwrap(), b"keep");
    assert!(!b.offsite_view().enabled);
}

#[tokio::test]
async fn first_latest_then_in_order_restart_retention_and_new_directory() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, mut s) = Machine::start().await;
    s.daily = 2;
    let root = m.path(&s.directory);
    publish(&b, 1, b"first");
    publish(&b, 2, b"second");
    enable(&b, &s).await;
    assert!(b.upload_once(|| 101, LIMITS).await);
    assert!(!root.join(daily(1)).exists());
    assert_eq!(fs::read(root.join(daily(2))).unwrap(), b"second");
    fs::write(root.join("other"), "keep").unwrap();
    fs::create_dir(root.join(daily(0))).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("other"), root.join(daily(1))).unwrap();
    publish(&b, 4, b"four");
    publish(&b, 3, b"three");
    assert!(b.upload_once(|| 102, LIMITS).await);
    assert!(root.join(daily(3)).exists() && !root.join(daily(4)).exists());
    let b = Backups::new(&c, 103);
    assert!(b.upload_once(|| 104, LIMITS).await);
    assert!(!b.upload_once(|| 105, LIMITS).await);
    assert!(!root.join(daily(2)).exists());
    assert_eq!(fs::read(root.join(daily(4))).unwrap(), b"four");
    assert_eq!(fs::read(root.join("other")).unwrap(), b"keep");
    #[cfg(unix)]
    assert!(root.join(daily(1)).is_symlink());
    assert!(root.join(daily(0)).is_dir());
    let p = Backups::new(&c, 106).offsite_view().progress;
    assert_eq!(
        (p.last_success, p.file_at, p.count, p.bytes),
        (Some(104), Some(4), 2, 9)
    );
    s.directory = "/new/copies".into();
    configure(&b, &s, None).await.unwrap();
    assert!(b.upload_once(|| 107, LIMITS).await);
    let new = m.path(&s.directory);
    assert!(new.join(daily(4)).exists() && !new.join(daily(3)).exists());
    let writes = m.writes.load(Ordering::SeqCst);
    let mut saved = b.read_settings().unwrap().unwrap();
    saved.progress = Progress::default();
    b.save_settings(&saved).unwrap();
    assert!(b.upload_once(|| 108, LIMITS).await);
    assert_eq!(m.writes.load(Ordering::SeqCst), writes);
}

#[tokio::test]
async fn interrupted_and_corrupted_copies_retry_hourly_and_prune_only_after_rename() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, mut s) = Machine::start().await;
    s.daily = 1;
    enable(&b, &s).await;
    let root = m.path(&s.directory);
    fs::write(root.join(daily(1)), b"latest").unwrap();
    let data = vec![4; DEFAULT_BLOCK + 10];
    publish(&b, 2, &data);
    m.interrupt.store(true, Ordering::SeqCst);
    assert!(!b.upload_once(|| 101, LIMITS).await);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
    assert!(!root.join(daily(2)).exists());
    m.interrupt.store(false, Ordering::SeqCst);
    m.corrupt.store(true, Ordering::SeqCst);
    let b = Backups::new(&c, 102);
    assert!(!b.upload_once(|| 100 + HOUR, LIMITS).await);
    assert_eq!(b.offsite_view().progress.failure.unwrap().at, 101);
    assert!(!b.upload_once(|| 101 + HOUR, LIMITS).await);
    assert_eq!(
        b.offsite_view().progress.failure.unwrap().reason,
        Reason::Verify
    );
    assert!(!root.join(daily(2)).exists() && root.join(daily(1)).exists());
    m.corrupt.store(false, Ordering::SeqCst);
    assert!(b.upload_once(|| 101 + 2 * HOUR, LIMITS).await);
    assert_eq!(fs::read(root.join(daily(2))).unwrap(), data);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    assert!(b.offsite_view().progress.failure.is_none());
    assert!(b.offsite_alert(101 + 2 * HOUR).is_none());
}

#[tokio::test]
async fn space_is_checked_before_removal_and_the_latest_is_never_sacrificed() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    enable(&b, &s).await;
    let root = m.path(&s.directory);
    for i in [1, 2] {
        fs::write(root.join(daily(i)), b"old").unwrap();
    }
    // Report synthetic sizes without allocating multi-gigabyte fixtures.
    m.sizes.lock().unwrap().insert(daily(1), GB);
    m.sizes.lock().unwrap().insert(daily(2), GB);
    publish(&b, 3, b"abc");
    m.free.store(GB + 2, Ordering::SeqCst);
    assert!(!b.upload_once(|| 101, LIMITS).await);
    assert_eq!(
        b.offsite_view().progress.failure.unwrap().reason,
        Reason::NoSpace
    );
    assert!(root.join(daily(1)).exists());
    m.free.store(GB + 3, Ordering::SeqCst);
    assert!(!b.upload_once(|| 101 + HOUR, LIMITS).await);
    assert_eq!(
        b.offsite_alert(101 + HOUR).unwrap().reason,
        Some(Reason::LimitTooSmall)
    );
    assert!(root.join(daily(1)).exists() && root.join(daily(2)).exists());
    m.sizes.lock().unwrap().remove(&daily(2));
    assert!(b.upload_once(|| 101 + 2 * HOUR, LIMITS).await);
    assert!(b.offsite_alert(101 + 2 * HOUR).is_none());
    assert!(
        !root.join(daily(1)).exists()
            && root.join(daily(2)).exists()
            && root.join(daily(3)).exists()
    );
}

#[tokio::test]
async fn space_credits_only_owned_temps_and_quota_deletions_before_upload() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    enable(&b, &s).await;
    let root = m.path(&s.directory);
    let id = b.read_settings().unwrap().unwrap().id;
    let tmp = root.join(format!("{}{}.zst", prefix(id), Uuid::new_v4()));
    let foreign = root.join(format!("{}{}.zst", prefix(Uuid::new_v4()), Uuid::new_v4()));
    fs::write(&foreign, b"keep").unwrap();
    fs::write(&tmp, b"stale").unwrap();
    // The six-byte settings probe can reclaim our five-byte temp.
    m.free.store(GB + 1, Ordering::SeqCst);
    assert!(matches!(configure(&b, &s, None).await, Ok(Reply::Ok)));
    assert!(!tmp.exists());

    fs::write(root.join(daily(1)), b"old").unwrap();
    fs::write(root.join(daily(2)), b"latest").unwrap();
    m.sizes.lock().unwrap().insert(daily(2), GB - 4);
    publish(&b, 3, b"next");
    // Only the three-byte oldest backup and our five-byte temp can be counted.
    fs::write(&tmp, b"stale").unwrap();
    m.free.store(GB - 5, Ordering::SeqCst);
    assert!(!b.upload_once(|| 101, LIMITS).await);
    assert_eq!(
        b.offsite_view().progress.failure.unwrap().reason,
        Reason::NoSpace
    );
    assert!(!tmp.exists());
    assert_eq!(fs::read(root.join(daily(1))).unwrap(), b"old");
    assert_eq!(fs::read(root.join(daily(2))).unwrap(), b"latest");
    assert!(!root.join(daily(3)).exists());
    assert_eq!(fs::read(&foreign).unwrap(), b"keep");

    fs::write(&tmp, b"stale").unwrap();
    m.free.store(GB - 4, Ordering::SeqCst);
    assert!(b.upload_once(|| 101 + HOUR, LIMITS).await);
    assert!(!tmp.exists() && !root.join(daily(1)).exists());
    assert_eq!(fs::read(root.join(daily(2))).unwrap(), b"latest");
    assert_eq!(fs::read(root.join(daily(3))).unwrap(), b"next");
    assert_eq!(fs::read(&foreign).unwrap(), b"keep");
    assert_eq!(b.offsite_view().progress.bytes, GB);
}

#[tokio::test]
async fn lowering_the_limit_keeps_all_backups_until_the_next_upload() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, mut s) = Machine::start().await;
    s.limit_gb = 2;
    enable(&b, &s).await;
    let root = m.path(&s.directory);
    for i in 1..=5 {
        fs::write(root.join(daily(i)), b"old").unwrap();
    }
    // The latest backup and the incoming four bytes exactly fill the new quota.
    m.sizes.lock().unwrap().insert(daily(5), GB - 4);
    publish(&b, 6, b"next");
    s.limit_gb = 1;

    // The six-byte probe still needs disk space without reclaiming finished files.
    m.free.store(GB + 5, Ordering::SeqCst);
    assert_eq!(configure(&b, &s, None).await.unwrap_err(), Reason::NoSpace);
    m.free.store(GB + 6, Ordering::SeqCst);
    assert!(matches!(configure(&b, &s, None).await, Ok(Reply::Ok)));
    let saved = b.offsite_view();
    assert_eq!(saved.settings.unwrap().limit_gb, 1);
    assert_eq!((saved.progress.count, saved.progress.bytes), (5, GB + 8));
    for i in 1..=5 {
        assert_eq!(fs::read(root.join(daily(i))).unwrap(), b"old");
    }

    assert!(b.upload_once(|| 101, LIMITS).await);
    let progress = b.offsite_view().progress;
    assert_eq!((progress.count, progress.bytes), (2, GB));
    for i in 1..=4 {
        assert!(!root.join(daily(i)).exists());
    }
    assert_eq!(fs::read(root.join(daily(5))).unwrap(), b"old");
    assert_eq!(fs::read(root.join(daily(6))).unwrap(), b"next");
}

#[tokio::test]
async fn saving_a_higher_limit_clears_failure_and_wakes_an_immediate_retry() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, mut s) = Machine::start().await;
    enable(&b, &s).await;
    timeout(LIMITS.step, b.offsite.wake.notified())
        .await
        .unwrap();
    publish(&b, 1, b"first");
    assert!(b.upload_once(|| 101, LIMITS).await);
    // The sample would fit, but the actual next backup is one byte too large.
    m.sizes.lock().unwrap().insert(daily(1), GB - 6);
    publish(&b, 2, b"another");
    assert!(!b.upload_once(|| 102, LIMITS).await);
    assert_eq!(
        configure(&b, &s, None).await.unwrap_err(),
        Reason::LimitTooSmall
    );
    let failed = b.offsite_view().progress;
    assert_eq!(failed.failure.unwrap().reason, Reason::LimitTooSmall);
    assert_eq!(failed.urgent, Some(Reason::LimitTooSmall));
    assert!(!b.upload_once(|| 103, LIMITS).await);
    assert_eq!(b.offsite_view().progress.failure.unwrap().at, 102);

    s.limit_gb = 2;
    assert!(matches!(configure(&b, &s, None).await, Ok(Reply::Ok)));
    timeout(LIMITS.step, b.offsite.wake.notified())
        .await
        .unwrap();
    let p = b.offsite_view().progress;
    assert!(p.failure.is_none() && p.urgent.is_none());
    assert!(b.offsite_alert(104).is_none());
    assert_eq!((p.last_success, p.file_at), (Some(101), Some(1)));
    assert_eq!(p.names_at_time, [daily(1)]);
    assert!(b.upload_once(|| 104, LIMITS).await);
    assert_eq!(
        fs::read(m.path(&s.directory).join(daily(2))).unwrap(),
        b"another"
    );
}

#[tokio::test]
async fn disabling_interrupts_stalled_write_and_preserves_remote_files_and_key() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    enable(&b, &s).await;
    let public = b.offsite_view().public_key;
    let root = m.path(&s.directory);
    publish(&b, 2, b"new");
    m.hang.store(true, Ordering::SeqCst);
    let worker = b.clone();
    let task = tokio::spawn(async move { worker.upload_once(|| 101, LIMITS).await });
    timeout(LIMITS.step, m.writing.notified()).await.unwrap();
    assert!(b.offsite_view().uploading);
    assert!(!b.upload_once(|| 101, LIMITS).await);
    b.disable().await.unwrap();
    assert!(!task.await.unwrap());
    let count = fs::read_dir(&root).unwrap().count();
    assert_eq!(count, 2);
    assert!(!b.upload_once(|| 100 * HOUR, LIMITS).await);
    assert!(b.offsite_alert(100 * HOUR).is_none());
    assert_eq!(fs::read_dir(&root).unwrap().count(), count);
    assert_eq!(b.offsite_view().public_key, public);
    m.hang.store(false, Ordering::SeqCst);
    enable(&b, &s).await;
    assert!(b.upload_once(|| 100 * HOUR, LIMITS).await);
    assert_eq!(fs::read(root.join(daily(2))).unwrap(), b"new");
}

#[test]
fn directory_budget_is_shared_across_pages_and_charged_before_decoding() {
    let mut remaining = MAX_FILES;
    assert_eq!(charge_page(&mut remaining, 0), Err(Reason::InvalidListing));
    assert_eq!(
        charge_page(&mut remaining, usize::MAX),
        Err(Reason::InvalidListing)
    );
    charge_page(&mut remaining, 9999).unwrap();
    assert_eq!(charge_page(&mut remaining, 2), Err(Reason::InvalidListing));
    charge_page(&mut remaining, 1).unwrap();
    assert_eq!(charge_page(&mut remaining, 1), Err(Reason::InvalidListing));
}

#[tokio::test]
async fn failed_status_persistence_keeps_the_cursor_in_memory() {
    let (_dir, c) = fixture();
    let b = Backups::new(&c, 0);
    let (m, s) = Machine::start().await;
    enable(&b, &s).await;
    publish(&b, 2, b"new");
    let mut saved = b.read_settings().unwrap().unwrap();
    // Simulate a successful transfer followed by a revision conflict at save.
    saved.progress.file_at = Some(2);
    saved.progress.last_success = Some(101);
    saved.progress.names_at_time.push(daily(2));
    saved.revision[0] ^= 1;
    b.remember_offsite(&saved);
    assert_eq!(b.offsite_view().reason, Some(Reason::SaveFailed));
    let offers = m.offered.load(Ordering::SeqCst);
    assert!(!b.upload_once(|| 102, LIMITS).await);
    assert_eq!(m.offered.load(Ordering::SeqCst), offers);
    assert_eq!(
        Backups::new(&c, 103).offsite_view().progress.file_at,
        Some(2)
    );
}
