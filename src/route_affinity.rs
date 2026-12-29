//! Session affinity for explicit model routes.
//!
//! A conversation that moves between targets loses the upstream prompt cache
//! of every account it leaves. The route queue therefore keeps a session on
//! the target that last answered it, and only new sessions start from the
//! saved order (or, for `balanced` routes, from the least-used target).
//! Session keys are hashed before they are stored; nothing else about the
//! request is kept. Bounded (globally and per user, least recently used
//! first), idle entries expire after an hour, including time offline. A
//! background writer saves changed pins to gateway-sessions.json every
//! 30 seconds and after HTTP drains. Only pins still in the owner's queue
//! are restored. Requests never touch the file.
mod opening;
mod persistence;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const IDLE_TTL: Duration = Duration::from_secs(3600);
const MAX_SESSIONS: usize = 16_384;
/// One user cannot push every other user's pins out of the shared table.
const MAX_SESSIONS_PER_USER: usize = 2_048;
const MAX_SESSION_KEY_BYTES: usize = 512;

/// Request headers that name a client conversation, most specific first.
const SESSION_HEADERS: &[&str] = &[
    "x-claude-code-session-id",
    "claude-code-session-id",
    "session_id",
    "session-id",
    "x-session-id",
    "x-codex-session-id",
    "x-conversation-id",
    "conversation_id",
];

// Grok side calls may carry a different conversation id from the parent's
// prompt_cache_key. Keep all previously recognised identifiers ahead of these.
const FALLBACK_SESSION_HEADERS: &[&str] =
    &["x-session-affinity", "x-grok-session-id", "x-grok-conv-id"];

/// A hashed client session; the raw value is never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionKey([u8; 16]);

#[derive(Deserialize)]
struct BodySession<'a> {
    #[serde(borrow, default)]
    prompt_cache_key: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    conversation_id: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    metadata: Option<BodyMetadata<'a>>,
}

#[derive(Deserialize)]
struct BodyMetadata<'a> {
    #[serde(borrow, default)]
    session_id: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default, rename = "sessionId")]
    session_id_camel: Option<std::borrow::Cow<'a, str>>,
    /// Claude Code puts its session into `metadata.user_id`
    /// (`user_<hash>_account_<uuid>_session_<uuid>`). Other clients put a
    /// stable end-user id there, which would pin every conversation alike,
    /// so only values naming a session are used.
    #[serde(borrow, default)]
    user_id: Option<std::borrow::Cow<'a, str>>,
}

fn usable(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= MAX_SESSION_KEY_BYTES).then_some(value)
}

impl BodySession<'_> {
    fn identifier(&self) -> Option<&str> {
        let metadata = self.metadata.as_ref();
        [
            self.prompt_cache_key.as_deref(),
            self.conversation_id.as_deref(),
            metadata.and_then(|m| m.session_id.as_deref()),
            metadata.and_then(|m| m.session_id_camel.as_deref()),
            metadata
                .and_then(|m| m.user_id.as_deref())
                .filter(|value| value.contains("_session_")),
        ]
        .into_iter()
        .flatten()
        .find_map(usable)
    }
}

impl SessionKey {
    /// Prefer explicit identifiers. Only tool requests with no identifier
    /// can use the opening user text to pick a Share within this route.
    pub fn from_request(user_id: &str, headers: &HeaderMap, body: &[u8]) -> Option<Self> {
        let header = |names: &[&str]| {
            names
                .iter()
                .find_map(|name| usable(headers.get(*name)?.to_str().ok()?))
        };
        let explicit = |value: &str| Self::hash(b"route-affinity\0", user_id, [value]);
        if let Some(value) = header(SESSION_HEADERS) {
            return explicit(value);
        }
        let session = serde_json::from_slice::<BodySession>(body).ok();
        if let Some(value) = session
            .as_ref()
            .and_then(BodySession::identifier)
            .or_else(|| header(FALLBACK_SESSION_HEADERS))
        {
            return explicit(value);
        }
        opening::session_key(user_id, body)
    }

    fn hash(
        prefix: &[u8],
        user_id: &str,
        parts: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Option<Self> {
        let mut hasher = Sha256::new();
        hasher.update(prefix);
        hasher.update(user_id.as_bytes());
        hasher.update(b"\0");
        let mut has_text = false;
        for part in parts {
            let text = part.as_ref();
            has_text |= !text.trim().is_empty();
            hasher.update(text.as_bytes());
        }
        if !has_text {
            return None;
        }
        let digest = hasher.finalize();
        let mut key = [0u8; 16];
        key.copy_from_slice(&digest[..16]);
        Some(Self(key))
    }
}

/// Recency order: `(last use, insertion number)`, unique per pin.
type Stamp = (Instant, u64);
type PinId = (String, [u8; 16]);

#[derive(Debug)]
struct Entry {
    target: String,
    stamp: Stamp,
}

#[derive(Debug, Default)]
struct RouteSessions {
    user_id: String,
    sessions: HashMap<[u8; 16], Entry>,
    /// Live pins per target, kept in step with `sessions`.
    counts: HashMap<String, usize>,
}

#[derive(Debug, Default)]
struct Inner {
    routes: HashMap<String, RouteSessions>,
    order: BTreeMap<Stamp, PinId>,
    user_order: HashMap<String, BTreeMap<Stamp, PinId>>,
    /// Per-route turn counters for `balanced` routes; bounded by a reset.
    round_robin: HashMap<String, u64>,
    next_seq: u64,
    dirty: bool,
}

impl Inner {
    fn len(&self) -> usize {
        self.order.len()
    }

    fn remove(&mut self, route: &str, key: &[u8; 16]) {
        let Some(sessions) = self.routes.get_mut(route) else {
            return;
        };
        let Some(entry) = sessions.sessions.remove(key) else {
            return;
        };
        self.dirty = true;
        if let Some(count) = sessions.counts.get_mut(&entry.target) {
            *count -= 1;
            if *count == 0 {
                sessions.counts.remove(&entry.target);
            }
        }
        self.order.remove(&entry.stamp);
        let user_id = sessions.user_id.clone();
        if sessions.sessions.is_empty() {
            self.routes.remove(route);
        }
        if let Some(order) = self.user_order.get_mut(&user_id) {
            order.remove(&entry.stamp);
            if order.is_empty() {
                self.user_order.remove(&user_id);
            }
        }
    }

    /// Drop pins idle past the TTL, oldest first; stops at the first live one.
    fn expire(&mut self, now: Instant) {
        while let Some((stamp, _)) = self.order.first_key_value() {
            if now.saturating_duration_since(stamp.0) < IDLE_TTL {
                break;
            }
            let stamp = *stamp;
            let (route, key) = self.order[&stamp].clone();
            self.remove(&route, &key);
        }
    }
}

#[derive(Debug, Default)]
pub struct RouteAffinity {
    inner: Mutex<Inner>,
}
impl RouteAffinity {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The target this session last succeeded on, if still fresh.
    pub fn sticky_target(&self, route: &str, session: SessionKey) -> Option<String> {
        let now = Instant::now();
        let inner = self.lock();
        inner
            .routes
            .get(route)?
            .sessions
            .get(&session.0)
            .filter(|entry| now.saturating_duration_since(entry.stamp.0) < IDLE_TTL)
            .map(|entry| entry.target.clone())
    }

    /// Pin the session to the target that just answered it.
    pub fn assign(&self, route: &str, user_id: &str, session: SessionKey, target: &str) {
        let now = Instant::now();
        let mut inner = self.lock();
        inner.expire(now);
        Self::assign_at(&mut inner, route, user_id, session, target, now);
    }

    fn assign_at(
        inner: &mut Inner,
        route: &str,
        user_id: &str,
        session: SessionKey,
        target: &str,
        now: Instant,
    ) {
        inner.dirty = true;
        // Re-pinning replaces the old entry and its place in the order.
        inner.remove(route, &session.0);
        // A lost pin only costs one cache miss, never a failed request.
        let user_full = inner
            .user_order
            .get(user_id)
            .is_some_and(|order| order.len() >= MAX_SESSIONS_PER_USER);
        if user_full {
            if let Some((_, (old_route, old_key))) = inner
                .user_order
                .get(user_id)
                .and_then(|order| order.first_key_value())
                .map(|(stamp, pin)| (*stamp, pin.clone()))
            {
                inner.remove(&old_route, &old_key);
            }
        } else if inner.len() >= MAX_SESSIONS
            && let Some((old_route, old_key)) =
                inner.order.first_key_value().map(|(_, pin)| pin.clone())
        {
            inner.remove(&old_route, &old_key);
        }
        let stamp = (now, inner.next_seq);
        inner.next_seq = inner.next_seq.wrapping_add(1);
        let pin = (route.to_string(), session.0);
        inner.order.insert(stamp, pin.clone());
        inner
            .user_order
            .entry(user_id.to_string())
            .or_default()
            .insert(stamp, pin);
        let sessions = inner
            .routes
            .entry(route.to_string())
            .or_insert_with(|| RouteSessions {
                user_id: user_id.to_string(),
                ..RouteSessions::default()
            });
        *sessions.counts.entry(target.to_string()).or_insert(0) += 1;
        sessions.sessions.insert(
            session.0,
            Entry {
                target: target.to_string(),
                stamp,
            },
        );
    }

    /// Live sessions pinned to each target of a route, for `balanced` routes.
    pub fn session_counts(&self, route: &str) -> HashMap<String, usize> {
        let mut inner = self.lock();
        inner.expire(Instant::now());
        inner
            .routes
            .get(route)
            .map(|sessions| sessions.counts.clone())
            .unwrap_or_default()
    }

    /// A per-route turn counter for `balanced` routes: it spreads
    /// session-less requests and breaks ties between equally used targets.
    pub fn next_round_robin(&self, route: &str) -> u64 {
        let mut inner = self.lock();
        if !inner.round_robin.contains_key(route) && inner.round_robin.len() >= MAX_SESSIONS {
            inner.round_robin.clear();
        }
        let counter = inner.round_robin.entry(route.to_string()).or_insert(0);
        let value = *counter;
        *counter = value.wrapping_add(1);
        value
    }

    pub fn sweep(&self) {
        self.lock().expire(Instant::now());
    }

    /// After a saved configuration change: forget pins to removed routes or
    /// targets. Reordering keeps them, like the breakers.
    pub fn retain_configuration(
        &self,
        old_routes: &HashSet<String>,
        current: &HashSet<(String, String)>,
    ) {
        let mut inner = self.lock();
        inner.round_robin.retain(|route, _| {
            !old_routes.contains(route) || current.iter().any(|(r, _)| r == route)
        });
        for route in old_routes {
            let Some(sessions) = inner.routes.get(route) else {
                continue;
            };
            let removed: Vec<[u8; 16]> = sessions
                .sessions
                .iter()
                .filter(|(_, entry)| !current.contains(&(route.clone(), entry.target.clone())))
                .map(|(key, _)| *key)
                .collect();
            for key in removed {
                inner.remove(route, &key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::{Value, json};

    #[test]
    fn session_key_reads_headers_then_body_and_is_scoped_to_the_user() {
        let mut headers = HeaderMap::new();
        let body = br#"{"model":"m","prompt_cache_key":"pk-1","input":[]}"#;
        let from_body = SessionKey::from_request("u", &headers, body).unwrap();
        assert_eq!(
            Some(from_body),
            SessionKey::from_request("u", &headers, br#"{"prompt_cache_key":"pk-1"}"#)
        );
        assert_ne!(
            Some(from_body),
            SessionKey::from_request("other", &headers, body)
        );
        let claude = br#"{"metadata":{"user_id":"user_x_account_y_session_z"}}"#;
        assert!(SessionKey::from_request("u", &headers, claude).is_some());
        assert!(SessionKey::from_request("u", &headers, br#"{"model":"m"}"#).is_none());
        assert!(SessionKey::from_request("u", &headers, b"not json").is_none());
        headers.insert("x-claude-code-session-id", HeaderValue::from_static("s-1"));
        let from_header = SessionKey::from_request("u", &headers, body).unwrap();
        assert_ne!(from_header, from_body);
        headers.insert("x-claude-code-session-id", HeaderValue::from_static("  "));
        assert_eq!(
            SessionKey::from_request("u", &headers, body),
            Some(from_body)
        );
    }

    #[test]
    fn fallback_headers_preserve_existing_session_keys_and_precedence() {
        let key = |headers: &HeaderMap, body: &str| {
            SessionKey::from_request("u", headers, body.as_bytes())
        };
        let saved = |value: &str| {
            let digest = Sha256::digest(format!("route-affinity\0u\0{value}"));
            Some(SessionKey(digest[..16].try_into().unwrap()))
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-client-request-id",
            HeaderValue::from_static("per-request"),
        );
        for name in ["x-session-affinity", "x-grok-session-id", "x-grok-conv-id"] {
            headers.insert(name, HeaderValue::from_static("  "));
            assert_eq!(key(&headers, "{}"), None);
            headers.insert(name, HeaderValue::from_static(" child "));
            assert_eq!(
                key(&headers, r#"{"tools":[{}],"input":"start"}"#),
                saved("child")
            );
            assert_eq!(
                key(&headers, r#"{"prompt_cache_key":"parent"}"#),
                saved("parent")
            );
            headers.remove(name);
        }
        headers.insert("x-grok-conv-id", HeaderValue::from_static("conv"));
        headers.insert("x-grok-session-id", HeaderValue::from_static("session"));
        assert_eq!(key(&headers, "{}"), saved("session"));
        headers.insert("x-session-affinity", HeaderValue::from_static("affinity"));
        assert_eq!(key(&headers, "{}"), saved("affinity"));
        for body in [
            r#"{"conversation_id":"parent"}"#,
            r#"{"metadata":{"session_id":"parent"}}"#,
            r#"{"metadata":{"sessionId":"parent"}}"#,
        ] {
            assert_eq!(key(&headers, body), saved("parent"));
        }
        assert_eq!(
            key(&headers, r#"{"metadata":{"user_id":"u_session_1"}}"#),
            saved("u_session_1")
        );
        for name in SESSION_HEADERS {
            headers.insert(*name, HeaderValue::from_static("original"));
            assert_eq!(
                key(&headers, r#"{"prompt_cache_key":"parent"}"#),
                saved("original")
            );
            headers.remove(*name);
        }
    }

    #[test]
    fn tool_conversations_keep_the_first_user_text_across_turns() {
        let key = |user: &str, mut request: Value| {
            request["tools"] = json!([{"name":"read"}]);
            SessionKey::from_request(
                user,
                &HeaderMap::new(),
                &serde_json::to_vec(&request).unwrap(),
            )
            .unwrap()
        };
        let first = |text: &str| {
            [
                json!({"system":"now","messages":[{"role":"user","content":[
                    {"type":"text","text":text,"cache_control":{"type":"ephemeral"}}
                ]}]}),
                json!({"messages":[{"role":"system","content":"now"},{"role":"user","content":text}]}),
                json!({"input":text}),
                json!({"contents":[{"parts":[{"text":text}]}]}),
            ]
        };
        let text = "read\nthis";
        let third = [
            json!({"system":"later","messages":[
                {"role":"user","content":[{"type":"tool_result","content":"ignore"}]},
                {"role":"user","content":text},
                {"role":"assistant","content":"ok"},{"role":"user","content":"next"},
                {"role":"assistant","content":"ok"},{"role":"user","content":[
                    {"type":"text","text":"last","cache_control":{"type":"ephemeral"}}
                ]}
            ]}),
            json!({"messages":[
                {"role":"system","content":"later"},{"role":"user","content":[
                    {"type":"image_url","image_url":{"url":"ignore"}},
                    {"type":"text","text":"read\n"},{"type":"text","text":"this"}
                ]},
                {"role":"assistant","content":"ok"},{"role":"user","content":"next"},
                {"role":"assistant","content":"ok"},{"role":"user","content":"last"}
            ]}),
            json!({"instructions":"later","input":[
                {"role":"developer","content":"ignore"},
                {"type":"message","role":"user","content":[
                    {"type":"input_file","file_id":"ignore"},{"type":"input_text","text":text}
                ]},
                {"role":"assistant","content":"ok"},{"role":"user","content":"next"},
                {"role":"assistant","content":"ok"},{"role":"user","content":"last"}
            ]}),
            json!({"contents":[
                {"role":"user","parts":[{"thought":true,"text":"ignore"},{"text":text}]},
                {"role":"model","parts":[{"text":"ok"}]},{"role":"user","parts":[{"text":"next"}]},
                {"role":"model","parts":[{"text":"ok"}]},{"role":"user","parts":[{"text":"last"}]}
            ]}),
        ];
        for ((start, later), different) in first(text).into_iter().zip(third).zip(first("changed"))
        {
            let opening = key("u", start);
            assert_eq!(opening, key("u", later.clone()));
            assert_ne!(opening, key("other", later));
            assert_ne!(opening, key("u", different));
            assert_ne!(
                opening,
                key("u", json!({"prompt_cache_key":text,"input":text}))
            );
        }
    }

    #[test]
    fn no_opening_for_plain_chat_deltas_or_missing_user_text() {
        for body in [
            r#"{"input":"start"}"#,
            r#"{"tools":[],"input":"start"}"#,
            r#"{"tools":{},"input":"start"}"#,
            r#"{"tools":[{}],"previous_response_id":"resp_1","input":"next"}"#,
            r#"{"tools":[{}],"thread":{"type":"continue"},"input":"next"}"#,
            r#"{"tools":[{}],"messages":[{"role":"user","content":[{"type":"image","source":{}}]}]}"#,
            r#"{"tools":[{}],"messages":[{"role":"user","content":[{"type":"tool_result","content":"x"}]}]}"#,
            r#"{"tools":[{}],"contents":[{"role":"model","parts":[{"text":"reply"}]}]}"#,
            r#"{"tools":[{}],"input":[{"role":"system","content":"system only"}]}"#,
            r#"{"tools":[{}],"input":"  "}"#,
            r#"{"tools":[{}],"input":"start","broken":}"#,
        ] {
            assert_eq!(
                SessionKey::from_request("u", &HeaderMap::new(), body.as_bytes()),
                None
            );
        }
    }

    #[test]
    fn affinity_pins_counts_and_forgets_removed_targets() {
        let affinity = RouteAffinity::default();
        let a = SessionKey([1; 16]);
        let b = SessionKey([2; 16]);
        assert_eq!(affinity.sticky_target("r", a), None);
        affinity.assign("r", "u", a, "t1");
        affinity.assign("r", "u", b, "t1");
        affinity.assign("r", "u", b, "t2");
        assert_eq!(affinity.sticky_target("r", a).as_deref(), Some("t1"));
        assert_eq!(affinity.sticky_target("r", b).as_deref(), Some("t2"));
        assert_eq!(affinity.sticky_target("other", a), None);
        let counts = affinity.session_counts("r");
        assert_eq!(counts.get("t1"), Some(&1));
        assert_eq!(counts.get("t2"), Some(&1));
        assert_eq!(affinity.next_round_robin("r"), 0);
        assert_eq!(affinity.next_round_robin("r"), 1);
        assert_eq!(affinity.next_round_robin("other"), 0);
        affinity.retain_configuration(
            &HashSet::from(["r".to_string()]),
            &HashSet::from([("r".to_string(), "t2".to_string())]),
        );
        assert_eq!(affinity.sticky_target("r", a), None);
        assert_eq!(affinity.sticky_target("r", b).as_deref(), Some("t2"));
    }

    fn key(index: usize) -> SessionKey {
        let mut key = [0u8; 16];
        key[..8].copy_from_slice(&(index as u64).to_le_bytes());
        SessionKey(key)
    }

    #[test]
    fn affinity_capacity_evicts_the_least_recent_pin_per_user_first() {
        let affinity = RouteAffinity::default();
        affinity.assign("other-route", "other-user", key(usize::MAX), "t");
        for index in 0..MAX_SESSIONS_PER_USER {
            affinity.assign("r", "u", key(index), "t");
        }
        // Using a pin makes it recent again.
        affinity.assign("r", "u", key(0), "t");
        affinity.assign("r", "u", key(MAX_SESSIONS_PER_USER), "t2");
        let inner = affinity.lock();
        assert_eq!(inner.user_order["u"].len(), MAX_SESSIONS_PER_USER);
        assert!(inner.routes["r"].sessions.contains_key(&key(0).0));
        assert!(!inner.routes["r"].sessions.contains_key(&key(1).0));
        assert!(inner.routes.contains_key("other-route"));
        assert_eq!(inner.routes["r"].counts["t"], MAX_SESSIONS_PER_USER - 1);
        assert_eq!(inner.routes["r"].counts["t2"], 1);
        assert_eq!(inner.len(), MAX_SESSIONS_PER_USER + 1);
    }

    #[test]
    fn affinity_global_capacity_and_expiry_keep_the_indexes_in_step() {
        let affinity = RouteAffinity::default();
        for index in 0..MAX_SESSIONS {
            affinity.assign(
                &format!("r{}", index % 16),
                &format!("u{}", index % 16),
                key(index),
                "t",
            );
        }
        affinity.assign("new", "fresh", key(MAX_SESSIONS), "t");
        {
            let inner = affinity.lock();
            assert_eq!(inner.len(), MAX_SESSIONS);
            assert!(!inner.routes["r0"].sessions.contains_key(&key(0).0));
        }
        affinity.lock().expire(Instant::now() + IDLE_TTL);
        let inner = affinity.lock();
        assert_eq!(inner.len(), 0);
        assert!(inner.routes.is_empty());
        assert!(inner.user_order.is_empty());
    }
}
