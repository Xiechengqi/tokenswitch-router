//! Local Router logs, independent of the service manager.
use std::borrow::Cow;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use tracing_subscriber::{EnvFilter, fmt, prelude::*};

mod files;
mod mask;
mod read;
#[cfg(test)]
mod tests;
mod write;
use files::Directory;
pub use files::{Scope, directory};
pub use read::{History, Tail, download, history};

const MB: usize = 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;
const QUEUE_SIZE: usize = 1024;
// Only the log thread and blocking readers hold this while appending or
// opening a consistent set of handles. Readers release it before scanning.
static FILES: Mutex<()> = Mutex::new(());

/// For tracing fields only. Never decode or rebuild the actual request target.
pub fn log_path(value: &str) -> Cow<'_, str> {
    let Some((path, query)) = value.split_once('?') else {
        return Cow::Borrowed(value);
    };
    let mut out = String::from(path);
    out.push('?');
    for (i, part) in query.split('&').enumerate() {
        if i != 0 {
            out.push('&');
        }
        if let Some((name, _)) = part.split_once('=') {
            out.push_str(name);
            out.push_str("=_");
        } else {
            out.push_str(part);
        }
    }
    Cow::Owned(out)
}

#[derive(Default)]
struct Counters {
    dropped: AtomicU64,
    stopping: AtomicBool,
}

struct Line {
    problem: bool,
    bytes: Vec<u8>,
}

struct Queue {
    tx: mpsc::SyncSender<Line>,
    counters: Arc<Counters>,
}

struct EventWriter<'a>(&'a Queue, bool);

impl<'a> fmt::MakeWriter<'a> for Queue {
    type Writer = EventWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        EventWriter(self, false)
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        EventWriter(self, *meta.level() <= tracing::Level::WARN)
    }
}

impl Write for EventWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // fmt writes one complete event. Bound both queue length and entry size.
        let queue = self.0;
        if !queue.counters.stopping.load(Ordering::Relaxed) {
            let line = Line {
                problem: self.1,
                bytes: bytes[..bytes.len().min(MAX_LINE)].to_vec(),
            };
            if queue.tx.try_send(line).is_err() {
                queue.counters.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Pending {
    rx: mpsc::Receiver<Line>,
    counters: Arc<Counters>,
}

fn queue(size: usize) -> (Queue, Pending) {
    let (tx, rx) = mpsc::sync_channel(size);
    let counters = Arc::new(Counters::default());
    (
        Queue {
            tx,
            counters: counters.clone(),
        },
        Pending { rx, counters },
    )
}

pub fn init(filter: EnvFilter) -> Pending {
    let (queue, pending) = queue(QUEUE_SIZE);
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer())
        .with(fmt::layer().with_ansi(false).with_writer(queue))
        .init();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!(location = ?panic.location(), thread = thread::current().name().unwrap_or("unnamed"), "thread panicked");
        previous(panic);
    }));
    pending
}

pub struct Worker {
    counters: Arc<Counters>,
    done: mpsc::Receiver<()>,
}

impl Pending {
    pub fn start(self, data_dir: &Path) -> Option<Worker> {
        let path = directory(data_dir);
        let (tx, done) = mpsc::channel();
        let counters = self.counters.clone();
        if let Err(error) = thread::Builder::new()
            .name("router-log".into())
            .spawn(move || {
                write::run(self, &path);
                let _ = tx.send(());
            })
        {
            let _ = writeln!(io::stdout(), "Router log worker unavailable: {error}");
            return None;
        }
        Some(Worker { counters, done })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.counters.stopping.store(true, Ordering::Release);
        let _ = self.done.recv_timeout(Duration::from_secs(2));
    }
}
