use super::*;
use crate::error::AppError;
use axum::body::Body;
use serde::Serialize;
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::time::UNIX_EPOCH;
use tokio::io::AsyncReadExt;

const SEARCH_BYTES: usize = 8 * MB;
const CHUNK: usize = 256 * 1024;

#[derive(Serialize)]
pub struct Entry {
    pub id: String,
    pub line: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub lines: Vec<Entry>,
    pub next_before: Option<String>,
    pub searched_to: Option<String>,
}

struct Segment {
    file: File,
    key: String,
    len: usize,
}

fn snapshot(path: &Path, scope: Scope) -> io::Result<Vec<Segment>> {
    let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let dir = Directory::open(path, false)?;
    let mut files = Vec::new();
    for index in 0..scope.limits().1 {
        let file = match dir.file(scope, index, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let meta = file.metadata()?;
        // Rename leaves the file identity intact. Include birth time to
        // distinguish a recycled inode from an expired cursor.
        let birth = meta
            .created()
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |age| age.as_nanos());
        let key = format!("{:x}-{:x}-{birth:x}", meta.dev(), meta.ino());
        files.push(Segment {
            file,
            key,
            len: meta.len() as usize,
        });
    }
    Ok(files)
}

fn expired() -> AppError {
    AppError::Conflict("router log position expired".into())
}

fn read_error(e: io::Error) -> AppError {
    AppError::Internal(format!("read router log: {e}"))
}

fn position(files: &[Segment], before: &str) -> Result<(usize, usize), AppError> {
    let invalid = || AppError::BadRequest("invalid router log position".into());
    let (key, offset) = before.rsplit_once(':').ok_or_else(invalid)?;
    if key.split('-').count() != 3 || !key.split('-').all(|v| u128::from_str_radix(v, 16).is_ok()) {
        return Err(invalid());
    }
    let offset = offset.parse::<usize>().map_err(|_| invalid())?;
    let index = files
        .iter()
        .position(|f| f.key == key)
        .ok_or_else(expired)?;
    if offset == 0 || offset > files[index].len {
        return Err(expired());
    }
    Ok((index, offset))
}

pub fn history(
    path: &Path,
    scope: Scope,
    q: &str,
    before: Option<&str>,
    limit: usize,
) -> Result<History, AppError> {
    let q = q.trim();
    if q.chars().count() > 200 {
        return Err(AppError::BadRequest(
            "log search exceeds 200 characters".into(),
        ));
    }
    let files = snapshot(path, scope).map_err(read_error)?;
    scan(
        &files,
        &q.to_ascii_lowercase(),
        before,
        limit.clamp(1, 500),
        SEARCH_BYTES,
    )
}

// Read backwards in blocks. A line crossing the byte budget is deferred
// whole to the next page. Never use a client-supplied offset mid-line.
fn scan(
    files: &[Segment],
    query: &str,
    before: Option<&str>,
    limit: usize,
    mut budget: usize,
) -> Result<History, AppError> {
    let mut page = History::default();
    let mut oldest = None;
    let (first, offset) = match before {
        Some(value) => position(files, value)?,
        None => (0, files.first().map_or(0, |f| f.len)),
    };
    for (index, segment) in files.iter().enumerate().skip(first) {
        let mut end = if index == first { offset } else { segment.len };
        let mut pos = end;
        let mut partial = Vec::new();
        while pos > 0 {
            if budget == 0 || page.lines.len() == limit {
                if budget == 0 && page.lines.len() < limit {
                    page.searched_to = oldest;
                }
                page.next_before = Some(format!("{}:{end}", segment.key));
                return Ok(page);
            }
            let size = pos.min(CHUNK).min(budget);
            pos -= size;
            budget -= size;
            let mut bytes = vec![0; size];
            segment
                .file
                .read_exact_at(&mut bytes, pos as u64)
                .map_err(read_error)?;
            bytes.append(&mut partial);
            if bytes.last() != Some(&b'\n') {
                return Err(expired());
            }
            let skip = if pos == 0 {
                0
            } else {
                bytes.iter().position(|&b| b == b'\n').ok_or_else(expired)? + 1
            };
            partial.extend_from_slice(&bytes[..skip]);
            for raw in bytes[skip..].split_inclusive(|&b| b == b'\n').rev() {
                let line = String::from_utf8_lossy(&raw[..raw.len() - 1]);
                if query.is_empty() || line.to_ascii_lowercase().contains(query) {
                    page.lines.push(Entry {
                        id: format!("{}:{end}", segment.key),
                        line: line.to_string(),
                    });
                }
                end -= raw.len();
                if page.lines.len() == limit {
                    if end > 0 {
                        page.next_before = Some(format!("{}:{end}", segment.key));
                        return Ok(page);
                    }
                    break;
                }
            }
            if let Some(last) = bytes[skip..].split_inclusive(|&b| b == b'\n').next() {
                oldest = String::from_utf8_lossy(last)
                    .split_whitespace()
                    .next()
                    .map(str::to_owned);
            }
        }
    }
    Ok(page)
}

pub struct Batch {
    pub event: Option<&'static str>,
    pub lines: Vec<Entry>,
    pub more: bool,
}

pub struct Tail {
    path: PathBuf,
    scope: Scope,
    cursor: Option<(String, usize)>,
}

impl Tail {
    pub fn new(path: PathBuf, scope: Scope) -> Self {
        Self {
            path,
            scope,
            cursor: None,
        }
    }

    pub fn poll(&mut self) -> Result<Batch, AppError> {
        let files = snapshot(&self.path, self.scope).map_err(read_error)?;
        let Some(current) = files.first() else {
            return Ok(Batch {
                event: Some("missing"),
                lines: vec![],
                more: false,
            });
        };
        let prior = self.cursor.as_ref().and_then(|(key, offset)| {
            files
                .iter()
                .position(|f| f.key == *key && *offset <= f.len)
                .map(|i| (i, *offset))
        });
        let Some((index, mut offset)) = prior else {
            let event = if self.cursor.is_some() {
                "reset"
            } else {
                "ready"
            };
            let mut lines = scan(&files, "", None, 100, SEARCH_BYTES)?.lines;
            lines.reverse();
            self.cursor = Some((current.key.clone(), current.len));
            return Ok(Batch {
                event: Some(event),
                lines,
                more: false,
            });
        };
        // Drain the old file first, even if it rotated between polls.
        let mut lines = Vec::new();
        for segment in files[..=index].iter().rev() {
            if offset < segment.len {
                let mut bytes = vec![0; (segment.len - offset).min(CHUNK)];
                segment
                    .file
                    .read_exact_at(&mut bytes, offset as u64)
                    .map_err(read_error)?;
                if !bytes.contains(&b'\n') {
                    return Err(read_error(io::Error::other("incomplete router log line")));
                }
                for raw in bytes.split_inclusive(|&b| b == b'\n') {
                    if raw.last() != Some(&b'\n') {
                        break;
                    }
                    offset += raw.len();
                    lines.push(Entry {
                        id: format!("{}:{offset}", segment.key),
                        line: String::from_utf8_lossy(&raw[..raw.len() - 1]).into_owned(),
                    });
                }
            }
            self.cursor = Some((segment.key.clone(), offset));
            if offset < segment.len {
                return Ok(Batch {
                    event: None,
                    lines,
                    more: true,
                });
            }
            offset = 0;
        }
        Ok(Batch {
            event: None,
            lines,
            more: false,
        })
    }
}

pub fn download(path: &Path, scope: Scope) -> Result<Body, AppError> {
    let files = snapshot(path, scope).map_err(read_error)?;
    Ok(Body::from_stream(chunks(files)))
}

fn chunks(files: Vec<Segment>) -> impl futures_util::Stream<Item = io::Result<Vec<u8>>> {
    async_stream::try_stream! {
        for segment in files.into_iter().rev() {
            let mut file = tokio::fs::File::from_std(segment.file).take(segment.len as u64);
            while file.limit() > 0 {
                let mut bytes = vec![0; file.limit().min(MAX_LINE as u64) as usize];
                file.read_exact(&mut bytes).await?;
                yield bytes;
            }
        }
    }
}
