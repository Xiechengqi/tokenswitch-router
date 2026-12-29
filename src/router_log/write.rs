use super::*;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::time::Instant;

const RETRY: Duration = Duration::from_secs(60);

fn single_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut line = mask::mask(
        text.strip_suffix('\n')
            .unwrap_or(&text)
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\x1b', "\\x1b"),
    );
    if line.len() >= MAX_LINE {
        const CUT: &str = " ...[truncated]";
        line.truncate(line.floor_char_boundary(MAX_LINE - CUT.len() - 1));
        line.push_str(CUT);
    }
    line.push('\n');
    line
}

struct Log {
    file: File,
    len: usize,
    scope: Scope,
    limits: (usize, usize),
}

impl Log {
    fn open(dir: &Directory, scope: Scope) -> io::Result<Self> {
        let file = dir.file(scope, 0, true)?;
        let mut len = file.metadata()?.len() as usize;
        // A killed process may have written only part of its last event.
        if len != 0 {
            let mut tail = vec![0; len.min(MAX_LINE)];
            file.read_exact_at(&mut tail, len.saturating_sub(MAX_LINE) as u64)?;
            if tail.last() != Some(&b'\n') {
                len -= tail.iter().rev().take_while(|&&b| b != b'\n').count();
                file.set_len(len as u64)?;
            }
        }
        Ok(Self {
            file,
            len,
            scope,
            limits: scope.limits(),
        })
    }

    fn append(&mut self, dir: &Directory, line: &str) -> io::Result<()> {
        if self.len + line.len() > self.limits.0 {
            dir.rotate(self.scope, self.limits.1)?;
            self.file = dir.file(self.scope, 0, true)?;
            self.len = 0;
        }
        if let Err(e) = self.file.write_all(line.as_bytes()) {
            let _ = self.file.set_len(self.len as u64);
            return Err(e);
        }
        self.len += line.len();
        Ok(())
    }
}

struct Logs {
    dir: Directory,
    problems: Log,
    all: Log,
}

impl Logs {
    fn open(path: &Path) -> io::Result<Self> {
        let dir = Directory::open(path, true)?;
        Ok(Self {
            problems: Log::open(&dir, Scope::Problems)?,
            all: Log::open(&dir, Scope::All)?,
            dir,
        })
    }

    fn append(&mut self, problem: bool, line: &str) -> io::Result<()> {
        if problem {
            self.problems.append(&self.dir, line)?;
        }
        self.all.append(&self.dir, line)
    }
}

#[derive(Default)]
struct Output {
    logs: Option<Logs>,
    failed_at: Option<Instant>,
}

impl Output {
    fn write(
        &mut self,
        open: impl FnOnce() -> io::Result<Logs>,
        line: Option<Line>,
        dropped: &AtomicU64,
        now: Instant,
    ) {
        if self.logs.is_some() && line.is_none() && dropped.load(Ordering::Relaxed) == 0 {
            return;
        }
        let count = u64::from(line.is_some());
        if self
            .failed_at
            .is_some_and(|at| now.duration_since(at) < RETRY)
        {
            dropped.fetch_add(count, Ordering::Relaxed);
            return;
        }
        let mut lost = dropped.swap(0, Ordering::Relaxed);
        let line = line.map(|line| (line.problem, single_line(&line.bytes)));
        let result = (|| -> io::Result<()> {
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            let logs = match &mut self.logs {
                Some(logs) => logs,
                None => self.logs.insert(open()?),
            };
            if lost > 0 {
                let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                logs.append(
                    true,
                    &format!("{time}  WARN router_log: dropped {lost} log lines\n"),
                )?;
                lost = 0;
            }
            if let Some((problem, text)) = line {
                logs.append(problem, &text)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.logs = None;
            dropped.fetch_add(lost + count, Ordering::Relaxed);
            if self.failed_at.replace(now).is_none() {
                // Never report file failures through tracing.
                let _ = writeln!(
                    io::stdout(),
                    "Router log write failed, retrying in 60s: {error}"
                );
            }
        } else {
            self.failed_at = None;
        }
    }
}

pub(super) fn run(pending: Pending, path: &Path) {
    let mut output = Output::default();
    let dropped = &pending.counters.dropped;
    let open = || Logs::open(path);
    // RUST_LOG can suppress every startup event. Serve an empty log in that case.
    output.write(open, None, dropped, Instant::now());
    while !pending.counters.stopping.load(Ordering::Acquire) {
        let line = match pending.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => Some(line),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        output.write(open, line, dropped, Instant::now());
    }
    for line in pending.rx.try_iter() {
        output.write(open, Some(line), dropped, Instant::now());
    }
    output.write(open, None, dropped, Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDirectory;
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn rotation_bounds_both_sets_including_the_current_file_and_restricts_modes() {
        let root = TestDirectory::new().unwrap();
        let path = directory(root.path());
        let mut logs = Logs::open(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o700);
        assert_eq!(logs.problems.limits, (10 * MB, 3));
        assert_eq!(logs.all.limits, (20 * MB, 5));
        // Scale the same retention policy down to bytes.
        logs.problems.limits.0 = 10;
        logs.all.limits.0 = 20;
        for n in 0..16 {
            logs.append(true, &format!("{n:09}\n")).unwrap();
        }
        let mut total = 0;
        for log in [&logs.problems, &logs.all] {
            let (max, count) = log.limits;
            for i in 0..count {
                let path = logs.dir.path(log.scope, i);
                let meta = fs::metadata(&path).unwrap();
                assert_eq!(meta.mode() & 0o777, 0o600);
                assert_eq!(meta.len() as usize, max);
                total += meta.len();
                let text = fs::read_to_string(path).unwrap();
                assert_eq!(
                    text.lines().last().unwrap().parse::<usize>().unwrap(),
                    15 - i * (max / 10)
                );
            }
            assert!(!logs.dir.path(log.scope, count).exists());
        }
        assert_eq!(total, 130);
    }

    fn event() -> Option<Line> {
        Some(Line {
            problem: true,
            bytes: b"entry\n".to_vec(),
        })
    }

    #[test]
    fn permission_denied_skips_retries_until_a_minute_then_recovers() {
        let root = TestDirectory::new().unwrap();
        let path = directory(root.path());
        let now = Instant::now();
        let dropped = AtomicU64::new(0);
        let mut output = Output::default();
        // Inject EACCES even under root, which can bypass directory modes.
        output.write(
            || Err(io::Error::from_raw_os_error(libc::EACCES)),
            event(),
            &dropped,
            now,
        );
        output.write(
            || panic!("early retry"),
            event(),
            &dropped,
            now + Duration::from_secs(59),
        );
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
        output.write(
            || Logs::open(&path),
            event(),
            &dropped,
            now + Duration::from_secs(60),
        );
        let text = fs::read_to_string(path.join("problems.log")).unwrap();
        assert!(text.contains("dropped 2 log lines"));
        assert!(text.ends_with("entry\n"));
        assert!(output.failed_at.is_none());
    }

    #[test]
    fn unwritable_directory_does_not_abort_the_worker() {
        let root = TestDirectory::new().unwrap();
        let path = directory(root.path());
        fs::write(&path, b"not a directory").unwrap();
        let (queue, pending) = queue(1);
        EventWriter(&queue, true).write_all(b"error").unwrap();
        drop(queue);
        run(pending, &path);
        assert_eq!(fs::read(&path).unwrap(), b"not a directory");
    }

    #[test]
    fn append_failure_does_not_poison_future_writes() {
        let root = TestDirectory::new().unwrap();
        let path = directory(root.path());
        let mut logs = Logs::open(&path).unwrap();
        logs.problems.file = File::open(path.join("problems.log")).unwrap();
        assert!(logs.append(true, "readonly\n").is_err());
        #[cfg(target_os = "linux")]
        {
            logs.problems.file = File::options().write(true).open("/dev/full").unwrap();
            assert_eq!(
                logs.append(true, "full\n").unwrap_err().raw_os_error(),
                Some(libc::ENOSPC)
            );
        }
        let mut output = Output {
            logs: Some(logs),
            failed_at: None,
        };
        let dropped = AtomicU64::new(0);
        let now = Instant::now();
        output.write(|| Logs::open(&path), event(), &dropped, now);
        assert!(output.failed_at.is_some());
        output.write(|| Logs::open(&path), event(), &dropped, now + RETRY);
        assert!(
            fs::read_to_string(path.join("router.log"))
                .unwrap()
                .ends_with("entry\n")
        );
    }
}
