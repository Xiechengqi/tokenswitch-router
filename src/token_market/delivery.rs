//! Delivery evidence is independent from transport status. Only a clean
//! protocol terminal and intact body can advance an order to billing.
use super::*;
use crate::share_value_pricing::ValueTokens;

mod native;
const MAX_EVENT: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Observer {
    pub search: search::Count,
    api: Api,
    native: native::State,
    buffer: Vec<u8>,
    completed: bool,
    failed: bool,
    pub retry_at_ms: i64,
    failure: Option<(scheduler::Effect, &'static str)>,
    done: bool,
    usage: Option<ValueTokens>,
    pub refused: bool,
    /// The output limit was reached. This is a normal, billable delivery.
    pub truncated: bool,
    answer: u64,
    reasoning: u64,
    terminal_summary: u64,
    items: std::collections::HashMap<String, u64>,
    parts: std::collections::HashMap<String, std::collections::HashMap<u64, u64>>,
    part_count: usize,
    finished_items: std::collections::HashSet<String>,
    aliases: std::collections::HashMap<String, String>,
    anonymous_done: std::collections::HashSet<String>,
    pub model: Option<String>,
    pub tier: Option<String>,
    pub observed_read: bool,
    pub malformed: bool,
    pub usable: bool,
    /// Usage the upstream declared before the answer was complete.
    partial: Option<ValueTokens>,
    pub reported: super::evidence::Fields,
    pub invalid_partial: bool,
}

/// Quarter tokens. Only used where no measurement can exist: a stopped
/// generation, and the admission bound for one.
pub(super) fn weigh(s: &str) -> u64 {
    let ascii = s.bytes().filter(u8::is_ascii).count();
    let wide = s.chars().filter(|c| !c.is_ascii()).count();
    (ascii + 4 * wide) as u64
}

/// An alias answers with the dated snapshot it points to.
pub(super) fn same_model(declared: &str, sold: &str) -> bool {
    fn dated(name: &str, base: &str) -> bool {
        name.strip_prefix(base)
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(|date| {
                matches!(date.len(), 8 | 10)
                    && date.starts_with("20")
                    && date.bytes().enumerate().all(|(i, b)| {
                        if date.len() == 10 && matches!(i, 4 | 7) {
                            b == b'-'
                        } else {
                            b.is_ascii_digit()
                        }
                    })
            })
    }
    declared == sold || dated(declared, sold) || dated(sold, declared)
}

fn amounts(root: &Value) -> Option<ValueTokens> {
    let input = root["input_tokens"].as_u64()?;
    let output = root["output_tokens"].as_u64()?;
    let read = root
        .pointer("/input_tokens_details/cached_tokens")
        .map(Value::as_u64)
        .unwrap_or(Some(0))?;
    let write = root
        .pointer("/input_tokens_details/cache_write_tokens")
        .map(Value::as_u64)
        .unwrap_or(Some(0))?;
    let detail = &root["input_tokens_details"];
    let (cache_write5m, cache_write1h, cache_write_unknown) = match (
        detail.get("cache_write_5m_tokens"),
        detail.get("cache_write_1h_tokens"),
    ) {
        (None, None) => (0, 0, write),
        (Some(a), Some(b)) => {
            let (five, hour) = (a.as_u64()?, b.as_u64()?);
            if five.checked_add(hour)? != write {
                return None;
            }
            (five, hour, 0)
        }
        _ => return None,
    };
    Some(ValueTokens {
        fresh_input: input.checked_sub(read)?.checked_sub(write)?,
        cache_read: read,
        cache_write5m,
        cache_write1h,
        cache_write_unknown,
        output,
    })
}

/// What a buyer can use from a finished item: text or a tool call.
pub(super) fn item_weight(item: &Value) -> u64 {
    match item["type"].as_str() {
        Some("message") => item["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["text"].as_str().or_else(|| p["refusal"].as_str()))
            .map(weigh)
            .sum(),
        Some("function_call") => item["arguments"].as_str().map_or(0, weigh),
        Some("custom_tool_call") => item["input"].as_str().map_or(0, weigh),
        _ => 0,
    }
}

impl Observer {
    pub fn new(api: Api) -> Self {
        Self {
            api,
            ..Self::default()
        }
    }
    pub fn terminal_seen(&self) -> bool {
        self.completed || self.failed || self.done || self.refused
    }
    pub fn completed(&self) -> bool {
        self.completed && !self.failed
    }
    /// Grows whenever the upstream produces text or tool input.
    pub fn answer(&self) -> u64 {
        self.answer
    }
    /// Estimated output so far, including visible reasoning summaries.
    pub fn output_estimate(&self) -> u64 {
        (self.answer + self.reasoning).div_ceil(4)
    }
    /// Full Responses documents can include summaries without any deltas.
    /// Keep those out of the historical stop and metered billing estimate.
    pub fn visible(&self) -> u64 {
        self.output_estimate()
            .max((self.answer + self.terminal_summary).div_ceil(4))
    }
    /// What a stop at this point can charge for: the declared input, and
    /// the output that was sent.
    pub fn measured(&self) -> Option<ValueTokens> {
        self.partial.map(|t| ValueTokens {
            output: t.output.max(self.output_estimate()),
            ..t
        })
    }
    pub fn failure_effect(&self) -> scheduler::Effect {
        if self.refused {
            scheduler::Effect::Neutral
        } else {
            self.failure.map_or(scheduler::Effect::Model, |x| x.0)
        }
    }
    fn failure(&mut self, v: &Value) {
        use scheduler::Effect;
        self.failed = true;
        let wait = failure::recovery_seconds(v, "");
        if wait > 0 {
            self.retry_at_ms = now() + wait * 1000;
        }
        self.failure = if v["status"] == "cancelled" {
            Some((Effect::Neutral, "other_cancellation"))
        } else if v.pointer("/incomplete_details/reason") == Some(&json!("content_filter")) {
            Some((Effect::Neutral, "content_filtered"))
        } else {
            failure::provider(failure::code(v), v, None)
        };
    }
    // Responses can declare the model and service tier before any usage
    // arrives. Later frames must not erase a conflicting declaration.
    fn identity(&mut self, v: &Value) {
        if !v["model"].is_null() {
            if let Some(m) = v["model"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
            {
                self.malformed |= self.model.as_deref().is_some_and(|old| old != m);
                if self.model.is_none() {
                    self.model = Some(m.into())
                }
            } else {
                self.malformed = true;
            }
        }
        if !v["service_tier"].is_null() {
            if let Some(t) = v["service_tier"].as_str().filter(|s| s.len() <= 64) {
                self.malformed |= !super::evidence::standard(Some(t));
                if self.tier.is_none() {
                    self.tier = Some(t.into())
                }
            } else {
                self.malformed = true;
            }
        }
    }
    pub fn matches_execution(&self, model: &str) -> bool {
        !self.malformed && self.model.as_deref().is_none_or(|s| same_model(s, model))
    }
    fn terminal(&mut self, v: &Value) {
        let truncated = v["status"] == "incomplete"
            && v.pointer("/incomplete_details/reason") == Some(&json!("max_output_tokens"));
        if self.completed
            || !(truncated || v["status"] == "completed")
            || !v["error"].is_null()
            || !v["output"].is_array()
        {
            self.failure(v);
            return;
        }
        self.identity(v);
        self.completed = true;
        self.truncated = truncated;
        self.refused |= v["output"].as_array().is_some_and(|a| {
            a.iter().any(|item| {
                item["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["type"] == "refusal"))
            })
        });
        // A terminal can carry new text which never appeared in a delta.
        // A downstream that closed before that text did not get the answer.
        let mut total = 0;
        let mut additional = 0;
        let mut seen = std::collections::HashSet::new();
        for (index, item) in v["output"].as_array().into_iter().flatten().enumerate() {
            self.terminal_summary += usage_check::summary(item);
            let n = item_weight(item);
            total += n;
            let id = item["id"].as_str().filter(|id| !id.is_empty());
            if id.is_some_and(|id| !seen.insert(id)) {
                self.malformed = true;
            }
            let key = format!("#{index}");
            // Prefer a stable item id over its position. Terminal documents
            // may omit items already sent in full or reorder the output.
            let prior = id
                .and_then(|i| {
                    self.aliases
                        .get(i)
                        .and_then(|k| self.items.get(k))
                        .or_else(|| self.items.get(&format!("@{i}")))
                })
                .or_else(|| self.items.get(&key));
            if let Some(prior) = prior {
                additional += n.saturating_sub(*prior);
            } else if id.is_some() && !self.aliases.is_empty() && !self.items.contains_key("") {
                additional += n;
            }
        }
        self.answer = (self.answer + additional).max(total);
        self.usage = amounts(&v["usage"]);
        self.observed_read = v
            .pointer("/usage/input_tokens_details/cached_tokens")
            .is_some();
        self.reported = super::evidence::Fields::terminal(&v["usage"]);
        self.malformed |= !v["usage"].is_null()
            && (!v["usage"].is_object()
                || ["input_tokens", "output_tokens"]
                    .iter()
                    .any(|key| v["usage"].get(*key).is_some_and(|n| !n.is_u64()))
                || v["usage"]
                    .get("input_tokens_details")
                    .is_some_and(|d| !d.is_null() && !d.is_object())
                || (self.usage.is_none()
                    && self.reported.total.is_some()
                    && self.reported.output.is_some()));
        self.usable = self.answer > 0
            || v["output"].as_array().is_some_and(|a| {
                a.iter().any(|i| {
                    item_weight(i) > 0
                        || matches!(
                            i["type"].as_str(),
                            Some("function_call" | "custom_tool_call")
                        )
                })
            });
    }
    /// Returns whether the document is a finished response the buyer may
    /// read, even when it is not billable.
    pub fn document(&mut self, data: &[u8]) -> bool {
        if let Ok(v) = serde_json::from_slice::<Value>(data) {
            self.search.observe(self.api, &v);
            if self.api != Api::Responses {
                self.native_frame(&v, false);
                return self.completed() || self.refused;
            }
            self.terminal(&v);
            v["output"].is_array()
                && (self.completed || matches!(self.failure, Some((_, "content_filtered"))))
        } else {
            self.failed = true;
            false
        }
    }
    fn event(&mut self, raw: &[u8]) {
        let Ok(s) = std::str::from_utf8(raw) else {
            self.failed = true;
            return;
        };
        let data = s
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            return;
        }
        if self.done {
            self.failed = true;
            return;
        }
        if data == "[DONE]" {
            if self.api == Api::Chat {
                self.completed = self.native.finished;
            } else if self.api == Api::Messages || (self.api == Api::Gemini && !self.completed) {
                self.failed = true
            }
            self.done = true;
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(&data) else {
            self.failed = true;
            return;
        };
        self.search.observe(self.api, &v);
        if self.api != Api::Responses {
            self.native_frame(&v, true);
            return;
        }
        self.identity(&v);
        self.identity(&v["response"]);
        let delta = || v["delta"].as_str().map_or(0, weigh);
        match v["type"].as_str() {
            Some("response.completed" | "response.incomplete") => self.terminal(&v["response"]),
            Some("response.failed" | "response.cancelled") => self.failure(&v["response"]),
            Some("error") | None => self.failure(&v),
            Some(kind) if kind.starts_with("response.reasoning") => {
                if kind.ends_with(".delta") {
                    self.reasoning += delta();
                }
            }
            Some(kind) => {
                self.refused |= kind.starts_with("response.refusal.");
                let id = v["item_id"]
                    .as_str()
                    .or(v["item"]["id"].as_str())
                    .filter(|s| !s.is_empty());
                if id.is_some_and(|s| s.len() > 256)
                    || self.items.len() > 8192
                    || self.part_count > 8192
                    || self.aliases.len() > 8192
                    || self.anonymous_done.len() > 8192
                {
                    self.failed = true;
                    return;
                }
                let index = v["output_index"].as_u64().map(|i| format!("#{i}"));
                let key = match (index, id) {
                    (Some(index), Some(id)) => {
                        let old = self
                            .aliases
                            .entry(id.to_owned())
                            .or_insert_with(|| index.clone());
                        if old != &index {
                            self.failed = true;
                            return;
                        }
                        let alias = format!("@{id}");
                        if let Some(parts) = self.parts.remove(&alias) {
                            let dest = self.parts.entry(index.clone()).or_default();
                            for (part, n) in parts {
                                let current = dest.entry(part).or_default();
                                *current = (*current).max(n);
                            }
                        }
                        if self.finished_items.remove(&alias) {
                            self.finished_items.insert(index.clone());
                        }
                        if let Some(old) = self.items.remove(&alias) {
                            let n = self.items.entry(index.clone()).or_default();
                            // Two views of the same item can overlap. Err on
                            // the side of a lower estimate at the stop boundary.
                            self.answer = self.answer.saturating_sub((*n).min(old));
                            *n = (*n).max(old);
                        }
                        index
                    }
                    (Some(index), None) => index,
                    (None, Some(id)) => self
                        .aliases
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| format!("@{id}")),
                    _ => String::new(),
                };
                let grown = match kind {
                    "response.output_text.delta"
                    | "response.refusal.delta"
                    | "response.function_call_arguments.delta"
                    | "response.custom_tool_call_input.delta"
                    | "response.output_text.done"
                    | "response.function_call_arguments.done"
                    | "response.custom_tool_call_input.done"
                    | "response.content_part.done" => {
                        if self.finished_items.contains(&key) {
                            self.failed |= kind.ends_with(".delta") && delta() > 0;
                            return;
                        }
                        // Full parts and their deltas may alternate, including
                        // parallel text parts on the same output item.
                        let parts = self.parts.entry(key.clone()).or_default();
                        let index = v["content_index"].as_u64().unwrap_or_default();
                        let prior = parts.entry(index).or_insert_with(|| {
                            self.part_count += 1;
                            0
                        });
                        let n = if kind.ends_with(".delta") {
                            delta()
                        } else {
                            let whole = match kind {
                                "response.function_call_arguments.done" => &v["arguments"],
                                "response.custom_tool_call_input.done" => &v["input"],
                                "response.content_part.done" => &v["part"]["text"],
                                _ => &v["text"],
                            };
                            whole.as_str().map_or(0, weigh).saturating_sub(*prior)
                        };
                        *prior += n;
                        *self.items.entry(key).or_default() += n;
                        n
                    }
                    // Some upstreams send a whole item without deltas.
                    "response.output_item.done" => {
                        let anonymous = key.is_empty();
                        let anonymous_delta = if anonymous {
                            0
                        } else {
                            self.items.remove("").unwrap_or_default()
                        };
                        self.parts.remove(&key);
                        if !anonymous {
                            self.parts.remove("");
                            self.finished_items.insert(key.clone());
                        }
                        let prior = self.items.entry(key).or_default();
                        if anonymous
                            && !self.anonymous_done.insert(hash(v["item"].to_string()))
                            && *prior == 0
                        {
                            return;
                        }
                        let n = item_weight(&v["item"]).saturating_sub(*prior + anonymous_delta);
                        *prior = if anonymous {
                            0
                        } else {
                            *prior + anonymous_delta + n
                        };
                        n
                    }
                    _ => 0,
                };
                self.answer += grown;
                if grown > 0 && !v["usage"].is_null() {
                    match amounts(&v["usage"]) {
                        Some(t) => self.partial = Some(t),
                        None => self.invalid_partial = true,
                    }
                }
                // More content after the terminal contradicts it. Unknown
                // housekeeping events do not.
                self.failed |= self.completed && grown > 0;
            }
        }
    }
    pub fn push(&mut self, bytes: &[u8]) {
        if self.failed {
            return;
        }
        for &b in bytes {
            self.buffer.push(b);
            if self.buffer.len() > MAX_EVENT {
                self.failed = true;
                return;
            }
            if b == b'\n' && (self.buffer.ends_with(b"\n\n") || self.buffer.ends_with(b"\r\n\r\n"))
            {
                let mut buf = std::mem::take(&mut self.buffer);
                self.event(&buf);
                buf.clear();
                self.buffer = buf;
            }
        }
    }
    pub fn evidence(&self) -> std::result::Result<Option<ValueTokens>, &'static str> {
        if self.refused {
            return Err("content_refusal");
        }
        if let Some((_, reason)) = self.failure {
            return Err(reason);
        }
        if self.failed || !self.completed || !self.buffer.iter().all(u8::is_ascii_whitespace) {
            return Err("incomplete_response");
        }
        Ok(self.usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: Value) -> Vec<u8> {
        format!("data: {v}\n\n").into_bytes()
    }
    fn finished(status: &str, reason: Value) -> Value {
        json!({"status":status,"incomplete_details":{"reason":reason},"output":[],
            "usage":{"input_tokens":9,"output_tokens":4}})
    }

    #[test]
    fn merged_item_ids_and_terminal_only_tail_count_once() {
        let mut obs = Observer::default();
        for v in [
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"a"}}),
            json!({"type":"response.output_text.delta","item_id":"a","delta":"ans"}),
            json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{}"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","content":[{"text":"answer"}]}}),
            json!({"type":"response.output_item.done","output_index":1,"item":{"id":"b","type":"function_call","arguments":"{}"}}),
        ] {
            for b in frame(v).chunks(2) {
                obs.push(b)
            }
        }
        assert_eq!(obs.answer(), 8);
        obs.push(&frame(json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"message","content":[{"text":"answer!"}]},{"type":"function_call","arguments":"{}"}]}})));
        assert_eq!(obs.answer(), 9);
        assert!(obs.evidence().is_ok());
    }
    #[test]
    fn execution_metadata_and_per_item_tail_survive_mixed_stream_frames() {
        let mut obs = Observer::default();
        obs.push(&frame(
            json!({"type":"response.created","response":{"model":"m","service_tier":"priority"}}),
        ));
        assert!(!obs.matches_execution("m"));
        let mut obs = Observer::default();
        obs.push(&frame(
            json!({"type":"response.created","response":{"model":"wrong"}}),
        ));
        obs.push(&frame(
            json!({"type":"response.output_text.delta","delta":"hi","usage":{"input_tokens":2}}),
        ));
        assert!(obs.invalid_partial && !obs.matches_execution("m"));
        let mut obs = Observer::default();
        obs.push(&frame(json!({"type":"response.output_text.delta","item_id":"a","output_index":0,"delta":"some-long-text"})));
        obs.push(&frame(
            json!({"type":"response.output_text.delta","item_id":"b","output_index":1,"delta":"b"}),
        ));
        let before = obs.answer();
        obs.push(&frame(json!({"type":"response.completed","response":{"status":"completed","output":[{"id":"b","type":"message","content":[{"text":"b-tail"}]}]}})));
        assert_eq!(obs.answer(), before + 5);
    }
    #[test]
    fn full_parts_reconcile_with_each_delta_and_never_count_twice() {
        let mut obs = Observer::default();
        for v in [
            json!({"type":"response.output_text.delta","item_id":"a","content_index":1,"delta":"ab"}),
            json!({"type":"response.output_text.done","item_id":"a","output_index":0,"content_index":0,"text":"zero"}),
            json!({"type":"response.output_text.done","item_id":"a","content_index":1,"text":"abc"}),
            json!({"type":"response.content_part.done","output_index":0,"content_index":1,"part":{"text":"abc"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","content":[{"text":"zero"},{"text":"abc"}]}}),
            json!({"type":"response.function_call_arguments.done","item_id":"b","arguments":"{}"}),
        ] {
            obs.push(&frame(v))
        }
        assert_eq!(obs.answer(), 9);
        let mut anonymous = Observer::default();
        anonymous.push(&frame(
            json!({"type":"response.output_text.delta","delta":"abc"}),
        ));
        for _ in 0..2 {
            anonymous.push(&frame(json!({"type":"response.output_item.done","item":{"type":"message","content":[{"text":"abc"}]}})))
        }
        assert_eq!(anonymous.answer(), 3);
    }

    #[test]
    fn cache_write_subtotals_must_equal_the_reported_total() {
        let mut usage = json!({"input_tokens":100,"output_tokens":8,"input_tokens_details":{"cached_tokens":10,"cache_write_tokens":20,"cache_write_5m_tokens":12,"cache_write_1h_tokens":8}});
        let t = amounts(&usage).unwrap();
        assert_eq!(
            (
                t.fresh_input,
                t.cache_write5m,
                t.cache_write1h,
                t.cache_write_unknown
            ),
            (70, 12, 8, 0)
        );
        usage["input_tokens_details"]["cache_write_5m_tokens"] = json!(13);
        assert!(amounts(&usage).is_none());
    }
    #[test]
    fn failed_documents_and_streams_keep_the_same_reset_window() {
        let v = json!({"status":"failed","error":{"type":"usage_limit_reached","resets_in_seconds":7200}});
        let before = now();
        let mut doc = Observer::default();
        assert!(!doc.document(&serde_json::to_vec(&v).unwrap()));
        let mut stream = Observer::default();
        stream.push(&frame(json!({"type":"response.failed","response":v})));
        for obs in [doc, stream] {
            assert!(!obs.completed());
            assert_eq!(obs.failure_effect(), scheduler::Effect::Account);
            assert_eq!(obs.evidence().unwrap_err(), "account_unavailable");
            assert!((before + 7_200_000..=now() + 7_200_000).contains(&obs.retry_at_ms));
        }
    }
    #[test]
    fn policy_failures_are_neutral_in_stream_and_document() {
        for error in [
            json!({"code":"cyber_policy"}),
            json!({"code":"content-filter"}),
            json!({"type":"safety_violation"}),
            json!({"code":"model_access_denied","type":"cyber_policy"}),
        ] {
            let v = json!({"status":"failed","error":error});
            let mut doc = Observer::default();
            assert!(!doc.document(&serde_json::to_vec(&v).unwrap()));
            let mut stream = Observer::default();
            let event = frame(json!({"type":"response.failed","response":v}));
            for chunk in event.chunks(3) {
                stream.push(chunk);
            }
            for obs in [doc, stream] {
                assert!(!obs.completed());
                assert_eq!(obs.failure_effect(), scheduler::Effect::Neutral);
                assert_eq!(obs.evidence().unwrap_err(), "invalid_request");
            }
        }
    }
    #[test]
    fn split_frames_conflicts_and_cache() {
        let data=b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":90,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":80}}}}\r\n\r\n";
        for i in 0..data.len() {
            let mut x = Observer::default();
            x.push(&data[..i]);
            assert!(x.evidence().is_err());
            x.push(&data[i..]);
            let v = x.evidence().unwrap().unwrap();
            assert_eq!((v.fresh_input, v.cache_read, v.output), (10, 80, 2));
            x.push(b"data: {\"type\":\"response.failed\"}\n\n");
            assert!(x.evidence().is_err());
        }
    }

    #[test]
    fn an_output_limit_is_billable_and_a_content_filter_is_not() {
        for (kind, billable) in [("max_output_tokens", true), ("content_filter", false)] {
            let response = finished("incomplete", json!(kind));
            let mut stream = Observer::default();
            stream.push(&frame(
                json!({"type":"response.incomplete","response":response}),
            ));
            let mut document = Observer::default();
            // Both are readable by the buyer.
            assert!(document.document(response.to_string().as_bytes()));
            for x in [stream, document] {
                assert_eq!(x.truncated, billable);
                assert_eq!(x.evidence().is_ok(), billable);
                assert!(!x.refused);
            }
        }
        let mut x = Observer::default();
        assert!(!x.document(br#"{"status":"failed","output":[]}"#));
    }

    #[test]
    fn content_is_counted_once_and_only_content_contradicts_a_terminal() {
        let mut x = Observer::default();
        x.push(&frame(
            json!({"type":"response.reasoning_summary_text.delta","delta":"abcd"}),
        ));
        assert_eq!((x.answer(), x.output_estimate()), (0, 1));
        x.push(&frame(
            json!({"type":"response.output_text.delta","delta":"abcd"}),
        ));
        let item = json!({"type":"message","content":[{"type":"output_text","text":"abcd"}]});
        x.push(&frame(
            json!({"type":"response.output_item.done","item":item}),
        ));
        assert_eq!(x.answer(), 4);
        // No deltas were sent for this call.
        x.push(&frame(
            json!({"type":"response.output_item.done","item":{"type":"function_call","arguments":"{\"a\":1}"}}),
        ));
        assert_eq!(x.answer(), 11);
        x.push(&frame(
            json!({"type":"response.completed","response":finished("completed",Value::Null)}),
        ));
        x.push(&frame(json!({"type":"codex.rate_limits"})));
        assert!(x.evidence().is_ok());
        x.push(&frame(
            json!({"type":"response.output_text.delta","delta":"x"}),
        ));
        assert!(x.evidence().is_err());
        assert_eq!(weigh("你好ab"), 10);
    }
}
