//! Provider observations are not strikes. Only whitelisted protocol fields
//! reach this module. Never store response text, raw sessions or user IPs.
use super::{Mode, ModerationRuntime, now_ms, store::SettingsRow};
use crate::{
    db::{Connection, params},
    error::AppError,
};
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;
use std::sync::Arc;

const HARD: &str = "request_policy_rejected";
pub(super) const WINDOW: i64 = 600_000;
const COOLDOWN: i64 = 300_000;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) struct Signal {
    kind: &'static str,
    reason: &'static str,
}
const FILTERED: Signal = Signal {
    kind: "response_content_filtered",
    reason: "content_filter",
};
const REFUSAL: Signal = Signal {
    kind: "model_refusal",
    reason: "refusal",
};
const AMBIGUOUS: Signal = Signal {
    kind: "ambiguous_rejection",
    reason: "ambiguous_rejection",
};

impl Signal {
    fn hard(reason: &'static str) -> Self {
        Self { kind: HARD, reason }
    }

    pub(crate) fn code(code: &str) -> Option<Self> {
        Some(match code {
            "cyber_policy" => Self::hard("cyber_policy"),
            "content_policy_violation" => Self::hard("content_policy_violation"),
            "safety_violation" => Self::hard("safety_violation"),
            "prompt_blocked" => Self::hard("prompt_blocked"),
            "moderation_blocked" => Self::hard("moderation_blocked"),
            "content_filter" | "content_filter_error" => FILTERED,
            "ambiguous_rejection" => AMBIGUOUS,
            _ => return None,
        })
    }
    pub(crate) fn headers(status: StatusCode, headers: &HeaderMap) -> Option<Self> {
        if !(status.is_success() || matches!(status.as_u16(), 400 | 403 | 422)) {
            return None;
        }
        let mut values = headers.get_all("x-tokenswitch-internal-policy").iter();
        if let Some(value) = values.next() {
            if values.next().is_some() {
                return None;
            }
            return match value.to_str().ok()? {
                "grok_content_policy" => Some(Self::hard("grok_content_policy")),
                "refusal" => Some(REFUSAL),
                code => Self::code(code),
            };
        }
        // Older Clients only provide a scoped rejection for Devin.
        (matches!(status.as_u16(), 400 | 403)
            && headers
                .get("x-tokenswitch-error-scope")
                .is_some_and(|v| v == "request")
            && headers
                .get("x-tokenswitch-error-code")
                .is_some_and(|v| v == "tokenswitch_devin_content_policy_blocked"))
        .then_some(Self::hard("content_policy_violation"))
    }
    pub(crate) fn event(v: &Value, declared: Option<&str>) -> Option<Self> {
        let event = v["type"].as_str().or(declared).unwrap_or("");
        let r = v.get("response").unwrap_or(v);
        if let Some(err) = r
            .get("error")
            .filter(|e| e.is_object())
            .or_else(|| (event == "error").then_some(v))
        {
            let code = err["code"].as_str();
            let ty = err["type"].as_str();
            if code == Some("tokenswitch_devin_content_policy_blocked")
                && err["scope"] == "request"
                && matches!(err["status"].as_u64(), Some(400 | 403))
            {
                return Some(Self::hard("content_policy_violation"));
            }
            let parse = |key: &str| {
                (key.len() <= 64)
                    .then(|| Self::code(&key.trim().to_ascii_lowercase().replace(['-', '.'], "_")))
                    .flatten()
            };
            let signal = match code {
                Some(code) => match parse(code) {
                    Some(signal) => signal,
                    None => return ty.and_then(parse).map(|_| AMBIGUOUS),
                },
                None => parse(ty?)?,
            };
            if code.is_some()
                && ty.is_some_and(|t| {
                    !matches!(
                        t,
                        "error"
                            | "invalid_request_error"
                            | "invalid_request"
                            | "permission_error"
                            | "bad_request"
                    ) && parse(t) != Some(signal)
                })
            {
                return Some(AMBIGUOUS);
            }
            return Some(signal);
        }
        if let Some(reason) = r
            .pointer("/promptFeedback/blockReason")
            .or_else(|| r.pointer("/prompt_feedback/block_reason"))
            .and_then(Value::as_str)
        {
            return Some(match reason {
                "SAFETY" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "MODEL_ARMOR" | "IMAGE_SAFETY" => {
                    Self::hard("prompt_blocked")
                }
                _ => AMBIGUOUS,
            });
        }
        if r["incomplete_details"]["reason"] == "content_filter"
            || r["choices"]
                .as_array()
                .is_some_and(|a| a.iter().any(|c| c["finish_reason"] == "content_filter"))
            || r["candidates"].as_array().is_some_and(|a| {
                a.iter().any(|c| {
                    matches!(
                        c.get("finishReason")
                            .or_else(|| c.get("finish_reason"))
                            .and_then(Value::as_str),
                        Some(
                            "SAFETY"
                                | "RECITATION"
                                | "BLOCKLIST"
                                | "PROHIBITED_CONTENT"
                                | "SPII"
                                | "LANGUAGE"
                                | "MODEL_ARMOR"
                                | "IMAGE_SAFETY"
                                | "IMAGE_PROHIBITED_CONTENT"
                                | "IMAGE_RECITATION"
                        )
                    )
                })
            })
        {
            return Some(FILTERED);
        }
        if matches!(event, "response.refusal.delta" | "response.refusal.done")
            || r["stop_reason"] == "refusal"
            || r["delta"]["stop_reason"] == "refusal"
            || r["choices"].as_array().is_some_and(|a| {
                a.iter().any(|c| {
                    c["delta"]["refusal"].is_string() || c["message"]["refusal"].is_string()
                })
            })
            || r["output"].as_array().is_some_and(|a| {
                a.iter().any(|i| {
                    i["content"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|p| p["type"] == "refusal"))
                })
            })
        {
            return Some(REFUSAL);
        }
        None
    }

    pub(crate) fn merge(old: Option<Self>, next: Option<Self>) -> Option<Self> {
        [old, next].into_iter().flatten().max_by_key(|s| match *s {
            REFUSAL => 0,
            AMBIGUOUS => 1,
            FILTERED => 2,
            _ => 3,
        })
    }
}

pub(crate) fn session(headers: &HeaderMap) -> Option<&str> {
    let mut found = None;
    for name in [
        "session_id",
        "x-codex-session-id",
        "x-session-id",
        "session-id",
        "conversation_id",
    ] {
        for v in headers.get_all(name) {
            let s = v.to_str().ok()?;
            if !(8..=256).contains(&s.len())
                || !s.bytes().all(|c| c.is_ascii_graphic())
                || found.is_some_and(|prev| prev != s)
            {
                return None;
            }
            found = Some(s);
        }
    }
    found
}

fn revision(settings: &SettingsRow) -> Option<i64> {
    (settings.policy_session && settings.mode == Mode::Enforce && !settings.force_observe)
        .then_some(settings.revision)
}

#[derive(Clone, Default)]
pub(crate) struct Subject {
    pub request_id: String,
    pub user_id: String,
    pub ingress: &'static str,
    session: Option<String>,
    pub content: Option<String>,
    revision: Option<i64>,
}
impl Subject {
    pub fn new(
        runtime: &ModerationRuntime,
        user_id: &str,
        request_id: &str,
        ingress: &'static str,
        session: Option<&str>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            user_id: user_id.into(),
            ingress,
            session: session.and_then(|s| {
                runtime
                    .ring
                    .lookup_tags("moderation-session:v1", &format!("{user_id}\0{s}"))
                    .into_iter()
                    .next()
            }),
            content: None,
            revision: revision(&runtime.snapshot().settings),
        }
    }

    pub async fn restriction(&self, store: &super::AppStore) -> Option<(String, i64)> {
        self.revision?;
        self.session.as_ref()?;
        let conn = tokio::time::timeout(std::time::Duration::from_millis(50), store.conn.lock())
            .await
            .ok()?;
        self.active(&conn, now_ms()).unwrap_or_else(|_| {
            tracing::warn!("moderation session check unavailable");
            None
        })
    }
    fn active(&self, conn: &Connection, now: i64) -> Result<Option<(String, i64)>, AppError> {
        use crate::db::OptionalExtension;
        Ok(conn
            .query_row(
                "SELECT request_id,cooldown_until_ms FROM request_moderation_feedback
             WHERE user_id=?1 AND session_tag=?2 AND policy_revision=?3
             AND created_ms>?4 AND cooldown_until_ms>?5 AND review!='dismissed'
             AND EXISTS (SELECT 1 FROM request_moderation_settings WHERE id=1 AND revision=?3
                AND policy_session=1 AND mode='enforce' AND force_observe=0)
             ORDER BY created_ms DESC LIMIT 1",
                params![
                    self.user_id,
                    self.session,
                    self.revision,
                    now - COOLDOWN,
                    now
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }
}

pub(super) struct Record {
    subject: Subject,
    share: String,
    attempt: Option<String>,
    signal: Signal,
    at: i64,
}

pub(crate) struct Observer {
    runtime: Arc<ModerationRuntime>,
    subject: Subject,
    share: String,
    attempt: Option<String>,
    signal: Option<Signal>,
}
impl std::fmt::Debug for Observer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PolicyObserver")
    }
}
impl Observer {
    pub fn new(
        runtime: Arc<ModerationRuntime>,
        subject: Subject,
        share: &str,
        attempt: Option<&str>,
    ) -> Self {
        Self {
            runtime,
            subject,
            share: share.into(),
            attempt: attempt.map(String::from),
            signal: None,
        }
    }
    pub fn observe(&mut self, signal: Option<Signal>) {
        self.signal = Signal::merge(self.signal, signal);
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        if let Some(signal) = self.signal
            && self.runtime.is_on()
        {
            self.runtime.writer.feedback(Record {
                subject: std::mem::take(&mut self.subject),
                share: std::mem::take(&mut self.share),
                attempt: self.attempt.take(),
                signal,
                at: now_ms(),
            });
        }
    }
}

pub(super) fn write(conn: &Connection, item: &Record) -> Result<(), AppError> {
    let tx = conn.transaction_with_behavior(crate::db::TransactionBehavior::Immediate)?;
    let s = &item.subject;
    let eligible = item.signal.kind == HARD && s.session.is_some() && s.revision.is_some();
    let changed=tx.execute(
        "INSERT INTO request_moderation_feedback(request_id,attempt_id,user_id,share_id,ingress,kind,reason,created_ms,session_tag,content_tag,policy_revision)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(request_id) DO NOTHING",
        params![s.request_id,item.attempt,s.user_id,item.share,s.ingress,item.signal.kind,item.signal.reason,item.at,s.session,s.content,
            if eligible {s.revision} else {None}])?;
    if changed == 1 && eligible {
        tx.execute(
            "UPDATE request_moderation_feedback SET cooldown_until_ms=?1
             WHERE request_id=?2 AND EXISTS (
                SELECT 1 FROM request_moderation_feedback
                WHERE user_id=?3 AND session_tag=?4 AND policy_revision=?5 AND review!='dismissed'
                AND created_ms BETWEEN ?6 AND ?7 ORDER BY created_ms DESC LIMIT 1 OFFSET 2
             )",
            params![
                item.at + COOLDOWN,
                s.request_id,
                s.user_id,
                s.session,
                s.revision,
                item.at - WINDOW,
                item.at
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_stream::{ProxyStreamDetector, ProxyStreamProtocol::*};
    use serde_json::json;
    #[test]
    fn conflicting_or_empty_session_does_not_authorize_a_pause() {
        let mut headers = HeaderMap::new();
        headers.insert("session_id", "".parse().unwrap());
        assert_eq!(session(&headers), None);
        headers.insert("session_id", "12345678".parse().unwrap());
        assert_eq!(session(&headers), Some("12345678"));
        headers.insert("x-session-id", "abcdefgh".parse().unwrap());
        assert_eq!(session(&headers), None);
    }

    #[test]
    fn only_explicit_signals_in_protocol_fields() {
        let mut headers = HeaderMap::new();
        headers.insert("x-tokenswitch-error-code", "cyber_policy".parse().unwrap());
        assert_eq!(Signal::headers(StatusCode::FORBIDDEN, &headers), None);
        headers.insert(
            "x-tokenswitch-internal-policy",
            "cyber_policy".parse().unwrap(),
        );
        assert_eq!(
            Signal::headers(StatusCode::TOO_MANY_REQUESTS, &headers),
            None
        );
        assert_eq!(
            Signal::headers(StatusCode::FORBIDDEN, &headers),
            Signal::code("cyber_policy")
        );
        headers.append("x-tokenswitch-internal-policy", "refusal".parse().unwrap());
        assert_eq!(Signal::headers(StatusCode::FORBIDDEN, &headers), None);
        for (protocol, event, expected) in [
            (
                OpenAiResponses,
                json!({"type":"response.failed","response":{"error":{"code":"cyber_policy"}}}),
                Signal::code("cyber_policy"),
            ),
            (
                OpenAiResponses,
                json!({"type":"error","error":{"code":"cyber_policy","type":"authentication_error"}}),
                Some(AMBIGUOUS),
            ),
            (
                OpenAiResponses,
                json!({"type":"response.refusal.delta","delta":"x"}),
                Some(REFUSAL),
            ),
            (
                OpenAiResponses,
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}),
                None,
            ),
            (
                OpenAiResponses,
                json!({"type":"response.incomplete","response":{"incomplete_details":{"reason":"content_filter"}}}),
                Some(FILTERED),
            ),
            (
                OpenAiResponses,
                json!({"type":"error","error":{"message":"cyber_policy","code":"model_not_found"}}),
                None,
            ),
            (
                OpenAiChat,
                json!({"choices":[{"delta":{"content":"cyber_policy"}}]}),
                None,
            ),
            (
                OpenAiChat,
                json!({"choices":[{"finish_reason":"content_filter"}]}),
                Some(FILTERED),
            ),
            (
                AnthropicMessages,
                json!({"type":"message_delta","delta":{"stop_reason":"refusal"}}),
                Some(REFUSAL),
            ),
            (
                Gemini,
                json!({"candidates":[{"finishReason":"SAFETY"}]}),
                Some(FILTERED),
            ),
            (
                Gemini,
                json!({"promptFeedback":{"blockReason":"SAFETY"}}),
                Signal::code("prompt_blocked"),
            ),
        ] {
            let mut detector = ProxyStreamDetector::new(protocol);
            let mut seen = None;
            for chunk in format!("data: {event}\r\n\r\n").as_bytes().chunks(3) {
                let parsed = detector
                    .push(&bytes::Bytes::copy_from_slice(chunk))
                    .unwrap();
                seen = Signal::merge(seen, parsed.policy);
            }
            assert_eq!(seen, expected, "{event}");
        }
    }

    #[tokio::test]
    async fn independent_requests_only_in_one_enabled_session() {
        let store = crate::store::AppStore::new_in_memory_for_tests().unwrap();
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE request_moderation_settings SET mode='enforce',policy_session=1,revision=5",
            [],
        )
        .unwrap();
        let now = now_ms();
        let make = |id: &str, uid: &str, session: &str, signal, at| Record {
            subject: Subject {
                request_id: id.into(),
                user_id: uid.into(),
                ingress: "unified",
                session: Some(session.into()),
                revision: Some(5),
                content: None,
            },
            share: "s1".into(),
            attempt: None,
            signal,
            at,
        };
        let hard = Signal::hard("cyber_policy");
        let last = make("third", "u", "a", hard, now);
        for item in [
            // Outside the window even at the second rejection (now - 8).
            make("stale", "u", "a", hard, now - WINDOW - 11),
            make("1", "u", "a", hard, now - 10),
            make("1", "u", "a", hard, now - 9),
            make("2", "u", "a", hard, now - 8),
            make("refusal", "u", "a", REFUSAL, now - 7),
            make("filter", "u", "a", FILTERED, now - 6),
            make("ambiguous", "u", "a", AMBIGUOUS, now - 5),
            make("other", "u2", "a", hard, now - 4),
            make("new", "u", "b", hard, now - 3),
        ] {
            write(&conn, &item).unwrap();
        }
        assert!(last.subject.active(&conn, now).unwrap().is_none());
        write(&conn, &last).unwrap();
        assert_eq!(
            last.subject.active(&conn, now).unwrap(),
            Some(("third".into(), now + COOLDOWN))
        );
        assert!(
            last.subject
                .active(&conn, now + COOLDOWN)
                .unwrap()
                .is_none()
        );
        assert!(
            make("4", "u", "b", hard, now)
                .subject
                .active(&conn, now)
                .unwrap()
                .is_none()
        );
        conn.execute("UPDATE request_moderation_settings SET force_observe=1", [])
            .unwrap();
        assert!(last.subject.active(&conn, now).unwrap().is_none());
        assert_eq!(
            conn.query_row("SELECT count(*) FROM request_moderation_events", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap(),
            0
        );
    }
}
