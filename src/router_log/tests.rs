use super::*;
use crate::error::AppError;
use crate::test_support::TestDirectory;
use futures_util::StreamExt;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::PathBuf;

#[test]
fn pre_lock_queue_splits_levels_escapes_lines_and_drains_on_stop() {
    let root = TestDirectory::new().unwrap();
    let path = directory(root.path());
    let (queue, pending) = queue(8);
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("info"))
        .with(fmt::layer().with_ansi(false).with_writer(queue));
    tracing::subscriber::with_default(subscriber, || {
        tracing::debug!("filtered");
        tracing::info!("normal");
        tracing::warn!("first\nsecond");
        tracing::error!(error_id = "e-1", "failed");
    });
    assert!(!path.exists());
    drop(pending.start(root.path()).unwrap());
    let problems = fs::read_to_string(path.join("problems.log")).unwrap();
    let all = fs::read_to_string(path.join("router.log")).unwrap();
    assert_eq!(problems.lines().count(), 2);
    assert_eq!(all.lines().count(), 3);
    assert!(problems.contains("first\\nsecond"));
    assert!(problems.contains("e-1"));
    assert!(!problems.contains("normal"));
    assert!(all.contains("normal") && !all.contains("filtered") && !all.contains('\x1b'));
}

#[test]
fn no_events_still_produces_empty_history_and_a_ready_tail() {
    let root = TestDirectory::new().unwrap();
    let (_queue, pending) = queue(1);
    drop(pending.start(root.path()).unwrap());
    let path = directory(root.path());
    for scope in [Scope::Problems, Scope::All] {
        let page = history(&path, scope, "", None, 200).unwrap();
        assert!(page.lines.is_empty() && page.next_before.is_none());
        let mut tail = Tail::new(path.clone(), scope);
        assert_eq!(tail.poll().unwrap().event, Some("ready"));
        assert_eq!(tail.poll().unwrap().event, None);
    }
}

#[test]
fn full_queue_discards_without_waiting_and_reports_once() {
    let root = TestDirectory::new().unwrap();
    let (queue, pending) = queue(1);
    for text in ["accepted", "lost1", "lost2"] {
        EventWriter(&queue, false)
            .write_all(text.as_bytes())
            .unwrap();
    }
    assert_eq!(queue.counters.dropped.load(Ordering::Relaxed), 2);
    drop(pending.start(root.path()).unwrap());
    let text = fs::read_to_string(directory(root.path()).join("router.log")).unwrap();
    assert!(text.contains("accepted"));
    assert!(!text.contains("lost1"));
    assert_eq!(text.matches("dropped 2 log lines").count(), 1);
}

fn fixture() -> (TestDirectory, PathBuf) {
    let root = TestDirectory::new().unwrap();
    let path = directory(root.path());
    fs::create_dir(&path).unwrap();
    (root, path)
}

#[test]
fn history_tracks_the_file_across_rotation_and_expires_when_evicted() {
    let (_root, path) = fixture();
    let scope = Scope::Problems;
    let current = path.join(scope.name());
    fs::write(path.join("problems.log.1"), "a\nb\n").unwrap();
    fs::write(&current, "c\nd\ne\n").unwrap();
    let mut page = history(&path, scope, "", None, 2).unwrap();
    let before = page.next_before.clone().unwrap();
    Directory::open(&path, false)
        .unwrap()
        .rotate(scope, 3)
        .unwrap();
    fs::write(&current, "f\n").unwrap();
    let mut seen = Vec::new();
    loop {
        seen.extend(page.lines.into_iter().map(|entry| entry.line));
        let Some(cursor) = page.next_before else {
            break;
        };
        page = history(&path, scope, "", Some(&cursor), 2).unwrap();
    }
    assert_eq!(seen, ["e", "d", "c", "b", "a"]);
    fs::remove_file(path.join("problems.log.1")).unwrap();
    assert!(matches!(
        history(&path, scope, "", Some(&before), 2),
        Err(AppError::Conflict(_))
    ));
}

#[test]
fn search_is_literal_case_insensitive_and_bounded_even_across_long_lines() {
    let (_root, path) = fixture();
    let scope = Scope::All;
    let mut file = File::create(path.join(scope.name())).unwrap();
    let stamp = "2026-12-27T08:00:00Z";
    for i in 0..129 {
        let text = if i == 0 || i == 128 {
            "[Id].42"
        } else {
            "IdX42"
        };
        writeln!(
            file,
            "{:<width$}",
            format!("{stamp}  WARN {i} {text}"),
            width = MAX_LINE - 1
        )
        .unwrap();
    }
    let first = history(&path, scope, " [iD].42 ", None, 200).unwrap();
    assert_eq!(first.lines.len(), 1);
    assert!(first.lines[0].line.contains("128 [Id]"));
    assert_eq!(first.searched_to.as_deref(), Some(stamp));
    let cursor = first.next_before.unwrap();
    let last = history(&path, scope, "[ID].42", Some(&cursor), 200).unwrap();
    assert_eq!(last.lines.len(), 1);
    assert!(last.lines[0].line.contains("WARN 0 "));
    assert!(last.next_before.is_none());
}

#[test]
fn invalid_queries_and_links_cannot_select_other_files() {
    let (root, path) = fixture();
    let scope = Scope::All;
    fs::write(path.join(scope.name()), "abc\n".repeat(600)).unwrap();
    assert_eq!(
        history(&path, scope, "", None, 999).unwrap().lines.len(),
        500
    );
    assert!(matches!(
        history(&path, scope, &"界".repeat(201), None, 1),
        Err(AppError::BadRequest(_))
    ));
    for bad in ["", "../secret:4", "1-2-3:oops"] {
        assert!(matches!(
            history(&path, scope, "", Some(bad), 1),
            Err(AppError::BadRequest(_))
        ));
    }
    let outside = root.path().join("secret");
    fs::write(&outside, "private\n").unwrap();
    symlink(&outside, path.join("router.log.1")).unwrap();
    assert!(history(&path, scope, "", None, 1).is_err());
    assert!(Tail::new(path.clone(), scope).poll().is_err());
    assert!(download(&path, scope).is_err());
    let alias = root.path().join("alias");
    symlink(&path, &alias).unwrap();
    assert!(download(&alias, scope).is_err());
}

#[test]
fn tail_replays_100_then_drains_every_file_once_even_when_the_new_file_is_longer() {
    let (_root, path) = fixture();
    let current = path.join("router.log");
    fs::write(
        path.join("router.log.1"),
        (0..105).map(|i| format!("{i}\n")).collect::<String>(),
    )
    .unwrap();
    fs::write(&current, "105\n").unwrap();
    let mut tail = Tail::new(path.clone(), Scope::All);
    let first = tail.poll().unwrap();
    assert_eq!(first.event, Some("ready"));
    assert_eq!(first.lines.len(), 100);
    assert_eq!(first.lines[0].line, "6");
    assert_eq!(first.lines[99].line, "105");
    File::options()
        .append(true)
        .open(&current)
        .unwrap()
        .write_all(b"106\n")
        .unwrap();
    fs::rename(&current, path.join("router.log.1")).unwrap();
    fs::write(&current, "107\n108\n109\n").unwrap();
    let new = tail.poll().unwrap();
    assert_eq!(new.event, None);
    assert_eq!(
        new.lines
            .iter()
            .map(|l| l.line.as_str())
            .collect::<Vec<_>>(),
        ["106", "107", "108", "109"]
    );
    assert!(tail.poll().unwrap().lines.is_empty());
}

#[tokio::test]
async fn download_streams_oldest_first_and_stops_at_snapshot_length() {
    let (_root, path) = fixture();
    let old = "old\n".repeat(20_000);
    fs::write(path.join("router.log.1"), &old).unwrap();
    let current = path.join("router.log");
    fs::write(&current, "new\n").unwrap();
    let mut stream = download(&path, Scope::All).unwrap().into_data_stream();
    File::options()
        .append(true)
        .open(&current)
        .unwrap()
        .write_all(b"later\n")
        .unwrap();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        assert!(chunk.len() <= MAX_LINE);
        bytes.extend_from_slice(&chunk);
    }
    assert_eq!(bytes, format!("{old}new\n").as_bytes());
}
