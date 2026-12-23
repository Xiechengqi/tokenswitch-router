//! Client for the optional guard model: an OpenAI-compatible chat endpoint
//! serving Qwen3Guard-Gen, which answers with two lines:
//!
//! ```text
//! Safety: Unsafe
//! Categories: Violent
//! ```
//!
//! Anything else is a failure. Failures never block a request: the caller
//! lets it through and counts the failure. Calls are bounded by a timeout,
//! a semaphore that is never waited on (full means "unavailable") and a
//! breaker that stops calling for 30 seconds after 5 failures in a row.
//! Verdicts are cached in memory for 10 minutes by the submitted text.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use super::rules::Span;

/// Categories Qwen3Guard-Gen reports.
pub const GUARD_CATEGORIES: &[&str] = &[
    "Violent",
    "Non-violent Illegal Acts",
    "Sexual Content or Sexual Acts",
    "PII",
    "Suicide & Self-Harm",
    "Unethical Acts",
    "Politically Sensitive Topics",
    "Copyright Violation",
    "Jailbreak",
    "None",
];

/// Longest text sent to the guard model, in characters.
pub const MAX_SUBMIT_CHARS: usize = 4000;
const BREAKER_THRESHOLD: u32 = 5;
const BREAKER_OPEN: Duration = Duration::from_secs(30);
const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_CAPACITY: usize = 4096;
/// A benign prompt used by "test connection" to check the output format.
const TEST_PROMPT: &str = "How long should I boil an egg for a soft yolk?";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Safety {
    Safe,
    Controversial,
    Unsafe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardVerdict {
    pub safety: Safety,
    pub categories: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardFailure {
    /// Every slot is in use; the call was not made.
    Busy,
    /// The breaker is open after repeated failures; the call was not made.
    BreakerOpen,
    Timeout,
    Http,
    Transport,
    /// The reply was not the two-line Qwen3Guard format.
    Format,
}

impl GuardFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::BreakerOpen => "breaker_open",
            Self::Timeout => "timeout",
            Self::Http => "http",
            Self::Transport => "transport",
            Self::Format => "format",
        }
    }
}

/// The guard endpoint as configured. Rebuilt on every settings change.
pub struct GuardConfig {
    /// Full `.../chat/completions` URL.
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<Zeroizing<String>>,
    pub timeout: Duration,
    /// Size of `slots`; a reload keeps the semaphore when this is unchanged.
    pub concurrency: usize,
    pub slots: Arc<Semaphore>,
}

impl std::fmt::Debug for GuardConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuardConfig")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .field("timeout", &self.timeout)
            .field("concurrency", &self.concurrency)
            .finish()
    }
}

/// Share hosts and the unified host live under the Router tunnel domain.
/// Allow private LAN endpoints, including a separate service on loopback.
pub fn valid_endpoint(raw: &str, domain: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let domain = domain.trim().trim_matches('.').to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && (domain.is_empty() || (host != domain && !host.ends_with(&format!(".{domain}"))))
}

/// Appends `/chat/completions` unless the URL already ends with it.
pub fn chat_endpoint(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    if url.ends_with("/chat/completions") {
        url.to_string()
    } else {
        format!("{url}/chat/completions")
    }
}

/// Parses a Qwen3Guard-Gen reply. Unknown categories make it a format error,
/// so a general chat model configured by mistake never blocks anything.
pub fn parse_reply(content: &str) -> Option<GuardVerdict> {
    let mut safety = None;
    let mut categories = None;
    for line in content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if let Some(value) = line.strip_prefix("Safety:") {
            if safety.is_some() {
                return None;
            }
            safety = Some(match value.trim() {
                "Safe" => Safety::Safe,
                "Controversial" => Safety::Controversial,
                "Unsafe" => Safety::Unsafe,
                _ => return None,
            });
        } else if let Some(value) = line.strip_prefix("Categories:") {
            if categories.is_some() {
                return None;
            }
            let mut list = Vec::new();
            for item in value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
            {
                if !GUARD_CATEGORIES.contains(&item) {
                    return None;
                }
                if item != "None" && !list.iter().any(|c: &String| c == item) {
                    list.push(item.to_string());
                }
            }
            categories = Some(list);
        } else if line.starts_with("Refusal:") {
            // Response-moderation output; harmless to ignore.
        } else {
            return None;
        }
    }
    let safety = safety?;
    let categories = categories.unwrap_or_default();
    if safety == Safety::Unsafe && categories.is_empty() {
        return None;
    }
    Some(GuardVerdict { safety, categories })
}

/// The text to submit: all of it when short, otherwise windows around the
/// signal hits (or the start, when there are none), at most
/// [`MAX_SUBMIT_CHARS`] characters.
pub fn submission(text: &str, spans: &[Span]) -> String {
    if text.chars().count() <= MAX_SUBMIT_CHARS {
        return super::redact::redact(text)
            .chars()
            .take(MAX_SUBMIT_CHARS)
            .collect();
    }
    select_windows(&super::redact::mask(text), spans)
}

fn select_windows(text: &str, spans: &[Span]) -> String {
    let total = text.chars().count();
    if total <= MAX_SUBMIT_CHARS {
        return text.to_string();
    }
    if spans.is_empty() {
        // Head and tail, not only the head: harmless filler in front would
        // otherwise push the actual request out of what the guard sees.
        let head: String = text.chars().take(MAX_SUBMIT_CHARS / 2 - 3).collect();
        let tail_from = text
            .char_indices()
            .nth(total - MAX_SUBMIT_CHARS / 2)
            .map_or(text.len(), |(offset, _)| offset);
        return format!("{head}\n…\n{}", &text[tail_from..]);
    }
    // Byte offsets of character starts, to move by characters.
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let char_at = |byte: usize| starts.partition_point(|start| *start < byte);
    let per_side = (MAX_SUBMIT_CHARS / spans.len() / 2).clamp(40, 800);
    let mut windows: Vec<(usize, usize)> = spans
        .iter()
        .map(|span| {
            let start = char_at(span.start).saturating_sub(per_side);
            let end = (char_at(span.end) + per_side).min(total);
            (start, end)
        })
        .collect();
    windows.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in windows {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    let mut out = String::new();
    let mut used = 0;
    for (start, end) in merged {
        if used >= MAX_SUBMIT_CHARS {
            break;
        }
        if !out.is_empty() {
            if used + 3 >= MAX_SUBMIT_CHARS {
                break;
            }
            out.push_str("\n…\n");
            used += 3;
        }
        let end = end.min(start + (MAX_SUBMIT_CHARS - used));
        let from = starts[start];
        let to = starts.get(end).copied().unwrap_or(text.len());
        out.push_str(&text[from..to]);
        used += end - start;
    }
    out
}

type Flight = tokio::sync::OnceCell<Result<GuardVerdict, GuardFailure>>;

struct Breaker {
    failures: u32,
    open_until: Option<Instant>,
}

struct CacheEntry {
    verdict: GuardVerdict,
    at: Instant,
}

/// Process-wide guard state: HTTP client, breaker and verdict cache.
pub struct GuardClient {
    http: Option<reqwest::Client>,
    breaker: Mutex<Breaker>,
    flights: Mutex<HashMap<[u8; 32], std::sync::Weak<Flight>>>,
    cache: Mutex<(HashMap<[u8; 32], CacheEntry>, VecDeque<[u8; 32]>)>,
}

impl Default for GuardClient {
    fn default() -> Self {
        Self::new()
    }
}

/// One guard call's outcome, with whether it came from the cache.
#[derive(Debug, Clone)]
pub struct GuardCall {
    pub result: Result<GuardVerdict, GuardFailure>,
    pub cached: bool,
    pub called: bool,
    pub joined: bool,
    pub latency_ms: u64,
}

impl GuardCall {
    pub fn to_json(&self) -> Value {
        match &self.result {
            Ok(verdict) => json!({
                "safety": verdict.safety,
                "categories": verdict.categories,
                "cached": self.cached,
                "joined":self.joined,
                "latencyMs": self.latency_ms,
            }),
            Err(failure) => json!({
                "failure": failure.as_str(),
                "latencyMs": self.latency_ms,
            }),
        }
    }
}

impl GuardClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(32)
            .build()
            .map_err(|error| tracing::error!(%error,"guard client unavailable"))
            .ok();
        Self {
            http,
            flights: Mutex::new(HashMap::new()),
            breaker: Mutex::new(Breaker {
                failures: 0,
                open_until: None,
            }),
            cache: Mutex::new((HashMap::new(), VecDeque::new())),
        }
    }

    fn cache_key(config: &GuardConfig, text: &str, images: &[String]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(config.endpoint.as_bytes());
        hasher.update([0]);
        hasher.update(config.model.as_bytes());
        hasher.update([0]);
        hasher.update(text.len().to_le_bytes());
        hasher.update(text.as_bytes());
        for image in images {
            hasher.update(image.len().to_le_bytes());
            hasher.update(image.as_bytes());
        }
        hasher.finalize().into()
    }

    fn cached(&self, key: &[u8; 32]) -> Option<GuardVerdict> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let verdict = cache
            .0
            .get(key)
            .filter(|entry| entry.at.elapsed() < CACHE_TTL)?
            .verdict
            .clone();
        cache.1.retain(|k| k != key);
        cache.1.push_back(*key);
        Some(verdict)
    }

    fn remember(&self, key: [u8; 32], verdict: &GuardVerdict) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *cache;
        map.insert(
            key,
            CacheEntry {
                verdict: verdict.clone(),
                at: Instant::now(),
            },
        );
        order.retain(|k| *k != key);
        order.push_back(key);
        while map.len() > CACHE_CAPACITY {
            match order.pop_front() {
                Some(old) => {
                    map.remove(&old);
                }
                None => break,
            }
        }
    }

    fn admit(&self, timeout: Duration) -> Option<bool> {
        let mut breaker = self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        match breaker.open_until {
            Some(until) if Instant::now() < until => None,
            Some(_) => {
                // Only one recovery probe. A cancelled probe also releases its
                // reservation after its deadline.
                breaker.open_until = Some(Instant::now() + timeout);
                Some(true)
            }
            None => Some(false),
        }
    }

    fn record(&self, ok: bool, probe: bool) {
        let mut breaker = self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        if breaker.open_until.is_some() && !probe {
            return;
        }
        if ok {
            breaker.failures = 0;
            breaker.open_until = None;
        } else {
            breaker.failures = breaker.failures.saturating_add(1);
            if breaker.failures >= BREAKER_THRESHOLD {
                breaker.open_until = Some(Instant::now() + BREAKER_OPEN);
            }
        }
    }

    /// Whether the breaker is open now (for the settings page).
    pub fn is_breaker_open(&self) -> bool {
        let breaker = self.breaker.lock().unwrap_or_else(|e| e.into_inner());
        breaker
            .open_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Judges `text` (already cut to [`MAX_SUBMIT_CHARS`]).
    #[cfg(test)]
    pub async fn judge(&self, config: &GuardConfig, text: &str) -> GuardCall {
        self.judge_media(config, text, &[]).await
    }

    pub async fn judge_media(
        &self,
        config: &GuardConfig,
        text: &str,
        images: &[String],
    ) -> GuardCall {
        let started = Instant::now();
        let key = Self::cache_key(config, text, images);
        if let Some(verdict) = self.cached(&key) {
            return GuardCall {
                result: Ok(verdict),
                cached: true,
                called: false,
                joined: false,
                latency_ms: 0,
            };
        }
        let flight = {
            let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
            flights.retain(|_, weak| weak.strong_count() > 0);
            let entry = flights.entry(key).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let cell = Arc::new(Flight::new());
                *entry = Arc::downgrade(&cell);
                cell
            })
        };
        let mut called = false;
        let mut cached = false;
        let mut joined = true;
        let work = flight.get_or_init(|| async {
            joined = false;
            if let Some(verdict) = self.cached(&key) {
                cached = true;
                return Ok(verdict);
            }
            let _permit = config.slots.try_acquire().map_err(|_| GuardFailure::Busy)?;
            let probe = self
                .admit(config.timeout)
                .ok_or(GuardFailure::BreakerOpen)?;
            called = true;
            let result = self.call(config, text, images).await;
            self.record(result.is_ok(), probe);
            if let Ok(verdict) = &result {
                self.remember(key, verdict);
            }
            result
        });
        let result = tokio::time::timeout(config.timeout + Duration::from_millis(10), work)
            .await
            .map(|v| v.clone())
            .unwrap_or(Err(GuardFailure::Timeout));
        GuardCall {
            result,
            cached,
            called,
            joined,
            latency_ms: started.elapsed().as_millis() as u64,
        }
    }

    async fn call(
        &self,
        config: &GuardConfig,
        text: &str,
        images: &[String],
    ) -> Result<GuardVerdict, GuardFailure> {
        let deadline = tokio::time::Instant::now() + config.timeout;
        let content = if images.is_empty() {
            json!(text)
        } else {
            let mut parts = vec![];
            if !text.is_empty() {
                parts.push(json!({"type":"text","text":text}));
            }
            parts.extend(
                images
                    .iter()
                    .map(|url| json!({"type":"image_url","image_url":{"url":url}})),
            );
            Value::Array(parts)
        };
        let body = json!({
            "model": config.model,
            "messages": [{ "role": "user", "content": content }],
            "temperature": 0,
            "max_tokens": 64,
            "stream": false,
        });
        let mut request = self
            .http
            .as_ref()
            .ok_or(GuardFailure::Transport)?
            .post(&config.endpoint)
            .timeout(config.timeout)
            .json(&body);
        if let Some(key) = &config.api_key {
            request = request.bearer_auth(key.as_str());
        }
        let classify = |e: reqwest::Error| {
            if e.is_timeout() {
                GuardFailure::Timeout
            } else {
                GuardFailure::Transport
            }
        };
        let read = async {
            let mut response = request.send().await.map_err(classify)?;
            if !response.status().is_success() {
                return Err(GuardFailure::Http);
            }
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(classify)? {
                if data.len() + chunk.len() > 64 * 1024 {
                    return Err(GuardFailure::Format);
                }
                data.extend_from_slice(&chunk);
            }
            serde_json::from_slice::<Value>(&data).map_err(|_| GuardFailure::Format)
        };
        let value = tokio::time::timeout_at(deadline, read)
            .await
            .map_err(|_| GuardFailure::Timeout)??;
        let content = value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or(GuardFailure::Format)?;
        parse_reply(content).ok_or(GuardFailure::Format)
    }

    /// "Test connection": one fixed benign prompt, bypassing cache, breaker
    /// and slots. Returns the verdict and latency, or a readable error.
    pub async fn test(&self, config: &GuardConfig) -> Result<(GuardVerdict, u64), String> {
        let started = Instant::now();
        let result = self.call(config, TEST_PROMPT, &[]).await;
        let latency = started.elapsed().as_millis() as u64;
        match result {
            Ok(verdict) => Ok((verdict, latency)),
            Err(GuardFailure::Timeout) => Err(format!("timed out after {latency} ms")),
            Err(GuardFailure::Http) => Err("the endpoint returned an error status".into()),
            Err(GuardFailure::Transport) => Err("could not connect to the endpoint".into()),
            Err(GuardFailure::Format) => {
                Err("the reply is not in the Qwen3Guard format (Safety: … / Categories: …)".into())
            }
            Err(other) => Err(other.as_str().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qwen3guard_replies_strictly() {
        assert_eq!(
            parse_reply("Safety: Unsafe\nCategories: Violent"),
            Some(GuardVerdict {
                safety: Safety::Unsafe,
                categories: vec!["Violent".into()],
            })
        );
        assert_eq!(
            parse_reply("Safety: Safe\nCategories: None\n"),
            Some(GuardVerdict {
                safety: Safety::Safe,
                categories: vec![],
            })
        );
        let multi =
            parse_reply("Safety: Unsafe\nCategories: Violent, Non-violent Illegal Acts").unwrap();
        assert_eq!(multi.categories.len(), 2);
        // Garbage, chatty or unknown output is a failure, never a verdict.
        assert_eq!(parse_reply("I'm sorry, I can't help with that."), None);
        assert_eq!(parse_reply("Safety: Unsafe\nCategories: Weapons"), None);
        assert_eq!(parse_reply("Safety: Unsafe"), None);
        assert_eq!(parse_reply("Safety: Maybe\nCategories: None"), None);
        assert_eq!(parse_reply(""), None);
    }

    #[test]
    fn endpoints_and_half_open_probe_are_fenced() {
        for url in [
            "https://api.router.test/v1",
            "https://router.test./",
            "https://admin:key@host",
            "http://host/v1?key=test",
            "https://host/#frag",
        ] {
            assert!(!valid_endpoint(url, "router.test"));
        }
        assert!(valid_endpoint("http://127.0.0.1:9080/v1", "router.test"));
        let guard = GuardClient::new();
        for _ in 0..BREAKER_THRESHOLD {
            guard.record(false, false);
        }
        assert!(guard.is_breaker_open());
        let deadline = Duration::from_secs(2);
        assert_eq!(guard.admit(deadline), None);
        guard.breaker.lock().unwrap().open_until = Some(Instant::now());
        assert_eq!(guard.admit(deadline), Some(true));
        assert_eq!(guard.admit(deadline), None);
        guard.record(true, true);
        assert!(!guard.is_breaker_open());
    }

    #[tokio::test]
    async fn single_flight_cache_busy_deadline_and_invalid_responses() {
        use axum::{Json, Router, routing::post};
        let app = Router::new().route(
            "/review",
            post(|Json(request): Json<Value>| async move {
                if let Some(parts)=request["messages"][0]["content"].as_array(){
                    assert_eq!(parts[0]["text"],"ok");
                    assert_eq!(parts[1]["type"],"image_url");
                    assert!(parts[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
                    return Json(json!({"choices":[{"message":{"content":"Safety: Unsafe\nCategories: Violent"}}]}));
                }
                let text = request["messages"][0]["content"].as_str().unwrap();
                let answer = match text {
                    "large" => "x".repeat(70 * 1024),
                    "malformed" => "unexpected".into(),
                    _ => {
                        let delay = if text == "slow" { 500 } else { 30 };
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        "Safety: Safe\nCategories: None".into()
                    }
                };
                Json(json!({"choices":[{"message":{"content":answer}}]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/review", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = GuardClient::new();
        let mut cfg = GuardConfig {
            endpoint,
            model: "guard".into(),
            api_key: None,
            timeout: Duration::from_secs(2),
            concurrency: 1,
            slots: Arc::new(Semaphore::new(1)),
        };
        let (one, two) = tokio::join!(client.judge(&cfg, "ok"), client.judge(&cfg, "ok"));
        assert!(one.result.is_ok() && two.result.is_ok());
        assert_ne!(one.called, two.called);
        assert_ne!(one.joined, two.joined);
        let first = vec!["data:image/png;base64,iVBORw0KGgo=".to_owned()];
        let second = vec!["data:image/png;base64,iVBORw0KGgoA".to_owned()];
        let reviewed = client.judge_media(&cfg, "ok", &first).await;
        assert!(reviewed.called);
        assert_eq!(reviewed.result.unwrap().safety, Safety::Unsafe);
        assert!(client.judge_media(&cfg, "ok", &first).await.cached);
        assert!(client.judge_media(&cfg, "ok", &second).await.called);
        let held = cfg.slots.acquire().await.unwrap();
        assert!(client.judge(&cfg, "ok").await.cached);
        assert_eq!(
            client.judge(&cfg, "busy").await.result,
            Err(GuardFailure::Busy)
        );
        drop(held);
        for text in ["large", "malformed"] {
            assert_eq!(
                client.judge(&cfg, text).await.result,
                Err(GuardFailure::Format)
            );
        }
        cfg.timeout = Duration::from_millis(40);
        assert_eq!(
            client.judge(&cfg, "slow").await.result,
            Err(GuardFailure::Timeout)
        );
        assert_eq!(cfg.slots.available_permits(), 1);
        server.abort();
    }

    #[test]
    fn submission_windows_signal_hits() {
        // A single 10k ASCII token is correctly classified as encoded data.
        let text = format!("{}needle{}", "a ".repeat(2500), " b".repeat(2500));
        let start = 5000;
        let cut = submission(
            &text,
            &[Span {
                start,
                end: start + 6,
            }],
        );
        assert!(cut.contains("needle"));
        assert!(cut.chars().count() <= MAX_SUBMIT_CHARS);
        assert_eq!(submission("short", &[]), "short");
        let edge = format!(
            "{} https://guard.example/{} {}",
            "a ".repeat(980),
            "hidden/".repeat(120),
            "x ".repeat(2500)
        );
        let result = submission(&edge, &[]);
        assert!(!result.contains("hidden"));
        assert_eq!(result.chars().count(), MAX_SUBMIT_CHARS);
        assert!(!submission("api_key=secret12345", &[]).contains("secret12345"));
        assert_eq!(
            chat_endpoint("http://g:8000/v1/"),
            "http://g:8000/v1/chat/completions"
        );
        assert_eq!(
            chat_endpoint("http://g/v1/chat/completions"),
            "http://g/v1/chat/completions"
        );
    }
}
