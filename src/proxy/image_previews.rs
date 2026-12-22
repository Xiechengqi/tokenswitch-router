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

// Retain one candidate and the current SSE line within a shared byte budget.
// Responses can repeat the final image in output_item.done and completed.
// Chat deltas can instead *replace* a partial preview with the final image.
#[derive(Default)]
struct SsePreview {
    data: Vec<u8>,
    kept: usize,
    oversized: bool,
    chat_pending: bool,
    failed: bool,
}

impl SsePreview {
    fn push(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.failed {
                return;
            }
            if self.data.len().saturating_add(part.len()) > MAX_BYTES {
                self.oversized = true;
            }
            if !self.oversized {
                self.data.extend_from_slice(part);
            }
            if part.last() != Some(&b'\n') {
                continue;
            }
            if self.oversized {
                // Never fall back to a partial Chat preview after losing a delta.
                self.failed = self.chat_pending;
            } else {
                self.consume_line();
            }
            self.oversized = false;
            self.data.truncate(self.kept);
        }
    }

    fn consume_line(&mut self) {
        let Some(line) = self.data[self.kept..].strip_prefix(b"data:") else {
            return;
        };
        let Ok(line) = std::str::from_utf8(line) else {
            return;
        };
        if line.contains("\"response.failed\"")
            || line.contains("\"response.incomplete\"")
            || line.contains("\"response.cancelled\"")
            || line.contains("\"error\"")
                && line.len() < 16384
                && serde_json::from_str::<Value>(line)
                    .is_ok_and(|v| !v["error"].is_null() || v["type"] == "error")
        {
            self.failed = true;
            return;
        }
        let chat_image = line.contains("\"images\"") && line.contains("data:image/");
        if chat_image || (self.kept == 0 && Self::final_image(line)) {
            self.chat_pending = chat_image;
            self.data.copy_within(self.kept.., 0);
            self.kept = self.data.len() - self.kept;
        } else if self.chat_pending && line.len() < 16384 && line.contains("\"finish_reason\"") {
            self.chat_pending = !serde_json::from_str::<Value>(line).is_ok_and(|v| {
                matches!(
                    v["choices"][0]["finish_reason"].as_str(),
                    Some("stop" | "tool_calls")
                )
            });
        }
    }

    fn final_image(line: &str) -> bool {
        if line.contains("\"b64_json\"") {
            return line.contains("\"image_generation.completed\"")
                || line.contains("\"image_edit.completed\"");
        }
        line.contains("\"image_generation_call\"")
            && (line.contains("\"response.output_item.done\"")
                || line.contains("\"response.completed\"")
                || line.contains("\"response.done\""))
            && line.split_once("\"result\"").is_some_and(|(_, s)| {
                s.trim_start()
                    .strip_prefix(':')
                    .is_some_and(|v| v.trim_start().starts_with('"'))
            })
    }

    fn complete(mut self) -> Option<Vec<u8>> {
        if self.failed || self.chat_pending || self.oversized || self.kept == 0 {
            return None;
        }
        self.data.truncate(self.kept);
        Some(self.data)
    }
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
            let mut events = SsePreview::default();
            while let Some(chunk) = stream.next().await {
                if let Some((capture, data)) = &mut pending {
                    if let Ok(bytes) = &chunk
                        && (sse || data.len().saturating_add(bytes.len()) <= MAX_BYTES)
                        && Instant::now() < capture.end
                    {
                        if sse {
                            events.push(bytes);
                        } else {
                            data.extend_from_slice(bytes);
                        }
                        // Hyper may drop the stream after the final fixed-length
                        // chunk without polling for EOF. Finish before yielding it.
                        if expected == Some(data.len() as u64)
                            && let Some((capture, data)) = pending.take()
                        {
                            capture.finish(data, sse);
                        }
                    } else {
                        pending = None;
                        events = SsePreview::default();
                    }
                }
                yield chunk;
            }
            if expected.is_none() && let Some((capture, data)) = pending {
                if sse {
                    if let Some(line) = events.complete() { capture.finish(line, true); }
                } else {
                    capture.finish(data, false);
                }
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
        if !root["error"].is_null()
            || matches!(
                root["status"].as_str(),
                Some("failed" | "cancelled" | "incomplete")
            )
        {
            return None;
        }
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

#[tokio::test]
async fn codex_image_previews_keep_completed_responses_across_split_events() {
    let sessions = Arc::new(Sessions::default());
    assert!(sessions.configure("s", "owner", true));
    let capture = sessions
        .capture(Some("s"), Some("req_one"), Some("owner"), "responses")
        .unwrap();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let item =
        serde_json::json!({"type":"image_generation_call","result":png,"status":"completed"});
    let partial = serde_json::json!({"type":"response.image_generation_call.partial_image","partial_image_b64":png});
    let event = serde_json::json!({"type":"response.output_item.done","item":item});
    let terminal = serde_json::json!({"type":"response.completed","response":{"output":[item]}});
    let added = serde_json::json!({"type":"response.output_item.added","item":{"type":"image_generation_call","result":null}});
    let bytes =
        format!("data: {added}\n\ndata: {partial}\r\n\r\ndata: {event}\n\ndata: {terminal}\n\n");
    let input = bytes
        .as_bytes()
        .chunks(19)
        .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
        .collect::<Vec<_>>();
    let mut output = Box::pin(capture.observe(futures_util::stream::iter(input), true, None));
    let mut received = Vec::new();
    while let Some(chunk) = output.next().await {
        received.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(received, bytes.as_bytes());
    let _all = tokio::time::timeout(Duration::from_secs(3), sessions.capacity.acquire_many(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sessions.read("s", "owner").1.len(), 1);
    assert!(sessions.read("s", "guest").1.is_empty());
}

#[test]
fn codex_image_preview_chat_uses_last_delta_only_after_success() {
    let image = |s: &str| {
        format!(
            "data: {}\n\n",
            serde_json::json!({"choices":[{"delta":{"images":[{"image_url":{"url":format!("data:image/png;base64,{s}")}}]},"finish_reason":null}]})
        )
    };
    let mut partial = SsePreview::default();
    partial.push(image("partial").as_bytes());
    assert!(partial.complete().is_none());
    let mut events = SsePreview::default();
    events.push(image("partial").as_bytes());
    events.push(image("final").as_bytes());
    events.push(b"data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\n\n");
    assert_eq!(
        events.complete().unwrap(),
        image("final").strip_suffix('\n').unwrap().as_bytes()
    );
    let mut failed = SsePreview::default();
    failed.push(image("partial").as_bytes());
    failed.push(b"data: {\"error\":{\"message\":\"aborted\"}}\n\n");
    assert!(failed.complete().is_none());
}
