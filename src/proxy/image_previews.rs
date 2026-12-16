//! Short-lived opt-in thumbnails for the Share owner's own HTTP requests.
//! No prompt, raw output, access token or thumbnail enters the log protocol.
use super::{Arc, Bytes, Duration, HashMap, Instant, StdMutex, Stream, StreamExt, Value, VecDeque};
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const WINDOW: Duration = Duration::from_secs(600);
const MAX_BYTES: usize = 16 * 1024 * 1024;
struct Window {
    owner: String,
    end: Instant,
    images: VecDeque<(String, String)>,
}

pub(crate) struct Sessions {
    windows: StdMutex<HashMap<String, Window>>,
    capacity: Arc<Semaphore>,
}
impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreviewSessions")
    }
}
impl Default for Sessions {
    fn default() -> Self {
        Self {
            windows: Default::default(),
            capacity: Arc::new(Semaphore::new(2)),
        }
    }
}
impl Sessions {
    pub(crate) fn configure(self: &Arc<Self>, id: &str, owner: &str, enabled: bool) -> bool {
        let Ok(mut windows) = self.windows.lock() else {
            return false;
        };
        if !enabled {
            windows.remove(id);
            return true;
        }
        if windows.len() >= 32 && !windows.contains_key(id) {
            return false;
        }
        if windows
            .get(id)
            .is_some_and(|w| w.owner.eq_ignore_ascii_case(owner) && w.end > Instant::now())
        {
            return true;
        }
        let end = Instant::now() + WINDOW;
        windows.insert(
            id.to_owned(),
            Window {
                owner: owner.to_owned(),
                end,
                images: Default::default(),
            },
        );
        let sessions = Arc::downgrade(self);
        let id = id.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep_until(end.into()).await;
            if let Some(sessions) = sessions.upgrade()
                && let Ok(mut windows) = sessions.windows.lock()
                && windows.get(&id).is_some_and(|w| w.end == end)
            {
                windows.remove(&id);
            }
        });
        true
    }
    pub(crate) fn read(&self, id: &str, owner: &str) -> (u64, HashMap<String, String>) {
        let Ok(windows) = self.windows.lock() else {
            return Default::default();
        };
        let Some(w) = windows
            .get(id)
            .filter(|w| w.end > Instant::now() && w.owner.eq_ignore_ascii_case(owner))
        else {
            return Default::default();
        };
        (
            w.end.saturating_duration_since(Instant::now()).as_secs() + 1,
            w.images.iter().cloned().collect(),
        )
    }
    pub(super) fn capture(
        self: &Arc<Self>,
        share: Option<&str>,
        request: Option<&str>,
        email: Option<&str>,
        path: &str,
    ) -> Option<Capture> {
        let (id, request, owner) = (share?, request?, email?);
        let path = path.trim_matches('/');
        if !matches!(
            path.strip_prefix("v1/").unwrap_or(path),
            "chat/completions" | "responses" | "images/generations" | "images/edits"
        ) {
            return None;
        }
        let windows = self.windows.try_lock().ok()?;
        let w = windows
            .get(id)
            .filter(|w| w.end > Instant::now() && w.owner.eq_ignore_ascii_case(owner))?;
        Some(Capture {
            _permit: self.capacity.clone().try_acquire_owned().ok()?,
            sessions: self.clone(),
            share: id.into(),
            request: request.into(),
            end: w.end,
        })
    }
}

pub(super) struct Capture {
    _permit: OwnedSemaphorePermit,
    sessions: Arc<Sessions>,
    share: String,
    request: String,
    end: Instant,
}

impl Capture {
    pub(super) fn observe(
        self,
        stream: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
        sse: bool,
        content_length: Option<u64>,
    ) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
        async_stream::stream! {
            futures_util::pin_mut!(stream);
            let expected = content_length.filter(|_| !sse);
            let mut pending = Some((self, Vec::new()));
            while let Some(chunk) = stream.next().await {
                if let Some((capture, data)) = &mut pending {
                    if let Ok(bytes) = &chunk
                        && data.len().saturating_add(bytes.len()) <= MAX_BYTES
                        && Instant::now() < capture.end
                    {
                        data.extend_from_slice(bytes);
                        // Hyper may drop the stream after the final fixed-length
                        // chunk without polling for EOF. Finish before yielding it.
                        if expected == Some(data.len() as u64)
                            && let Some((capture, data)) = pending.take()
                        {
                            capture.finish(data, sse);
                        }
                    } else {
                        pending = None;
                    }
                }
                yield chunk;
            }
            if expected.is_none() && let Some((capture, data)) = pending {
                capture.finish(data, sse);
            }
        }
    }

    fn finish(self, data: Vec<u8>, sse: bool) {
        if data.is_empty() || Instant::now() >= self.end {
            return;
        }
        tokio::task::spawn_blocking(move || {
            let _permit = self._permit;
            let Some(thumbnail) = thumbnail(&data, sse) else {
                return;
            };
            if let Ok(mut windows) = self.sessions.windows.lock()
                && let Some(w) = windows
                    .get_mut(&self.share)
                    .filter(|w| w.end == self.end && w.end > Instant::now())
            {
                w.images.push_front((self.request, thumbnail));
                w.images.truncate(10);
            }
        });
    }
}

pub(crate) fn decode(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn thumbnail(data: &[u8], sse: bool) -> Option<String> {
    let extract = |line: &[u8]| {
        let v: Value = serde_json::from_slice(line).ok()?;
        if !v["error"].is_null() {
            return None;
        }
        let root = v.get("response").unwrap_or(&v);
        let item = |v: &Value| {
            v["type"] == "image_generation_call" && v.get("status").is_none_or(|s| s == "completed")
        };
        let encoded = root
            .pointer("/data/0/b64_json")
            .and_then(Value::as_str)
            .or_else(|| {
                matches!(
                    v["type"].as_str(),
                    Some("image_edit.completed" | "image_generation.completed")
                )
                .then(|| v["b64_json"].as_str())
                .flatten()
            })
            .or_else(|| {
                root.get("output")?.as_array()?.iter().find(|v| item(v))?["result"].as_str()
            })
            .or_else(|| {
                (v["type"] == "response.output_item.done" && item(&v["item"]))
                    .then(|| v["item"]["result"].as_str())
                    .flatten()
            })
            .or_else(|| {
                root.pointer("/choices/0/message/images/0/image_url/url")
                    .or_else(|| root.pointer("/choices/0/delta/images/0/image_url/url"))?
                    .as_str()?
                    .strip_prefix("data:image/")?
                    .split_once(";base64,")
                    .map(|p| p.1)
            })?;
        STANDARD.decode(encoded).ok()
    };
    let bytes = if sse {
        data.split(|c| *c == b'\n')
            .filter_map(|line| line.strip_prefix(b"data:"))
            .find_map(extract)?
    } else {
        extract(data)?
    };
    jpeg_thumbnail(&decode(&bytes)?)
}

pub(crate) fn jpeg_thumbnail(decoded: &image::DynamicImage) -> Option<String> {
    let mut jpg = Vec::new();
    let small = decoded.thumbnail(160, 160).to_rgb8();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 75)
        .encode_image(&small)
        .ok()?;
    (jpg.len() <= 48 * 1024).then(|| format!("data:image/jpeg;base64,{}", STANDARD.encode(jpg)))
}

#[tokio::test]
async fn codex_image_preview_finishes_at_content_length_and_drops_interrupted_bodies() {
    let cache = Arc::new(Sessions::default());
    assert!(cache.configure("s", "owner", true));
    let capture = |id| {
        cache
            .capture(Some("s"), Some(id), Some("owner"), "/v1/images/generations")
            .unwrap()
    };
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let body = Bytes::from(serde_json::json!({"data":[{"b64_json":png}]}).to_string());
    let length = body.len() as u64;
    let chunks = || futures_util::stream::iter([Ok(body.slice(..12)), Ok(body.slice(12..))]);
    let mut fixed = Box::pin(capture("fixed").observe(chunks(), false, Some(length)));
    assert_eq!(fixed.next().await.unwrap().unwrap(), body.slice(..12));
    assert_eq!(fixed.next().await.unwrap().unwrap(), body.slice(12..));
    drop(fixed); // No EOF poll from an HTTP/1.1 response writer.
    let mut truncated = Box::pin(capture("short").observe(chunks(), false, Some(length + 1)));
    while truncated.next().await.is_some() {}
    let broken = chunks().chain(futures_util::stream::iter([Err(std::io::Error::from(
        std::io::ErrorKind::UnexpectedEof,
    ))]));
    let mut interrupted = Box::pin(capture("broken").observe(broken, false, None));
    while interrupted.next().await.is_some() {}
    let mut chunked = Box::pin(capture("chunked").observe(chunks(), false, None));
    while chunked.next().await.is_some() {}
    let _finished = tokio::time::timeout(Duration::from_secs(3), cache.capacity.acquire_many(2))
        .await
        .unwrap()
        .unwrap();
    let (_, images) = cache.read("s", "owner");
    assert_eq!(images.len(), 2);
    assert!(images.contains_key("fixed") && images.contains_key("chunked"));
}

#[tokio::test]
async fn codex_image_previews_are_opt_in_ephemeral_and_owner_scoped() {
    let cache = Arc::new(Sessions::default());
    let capture = |email| cache.capture(Some("s"), Some("r"), Some(email), "/v1/chat/completions");
    assert!(capture("owner").is_none());
    assert!(cache.configure("s", "owner", true));
    assert!(capture("guest").is_none());
    assert!(capture("owner").is_some());
    assert_eq!(cache.read("s", "guest").0, 0);
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let event = serde_json::json!({"type":"response.output_item.done","item":{"type":"image_generation_call","result":png}});
    assert!(
        thumbnail(format!("data: {event}\n\n").as_bytes(), true)
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );
    assert!(thumbnail(b"data: {\"partial_image_b64\":\"bad\"}", true).is_none());
    cache.configure("s", "owner", false);
    assert!(capture("owner").is_none());
}
