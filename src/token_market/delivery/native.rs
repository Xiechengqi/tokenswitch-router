//! Terminal states are protocol-specific. In particular a Chat finish_reason
//! can precede the usage frame, and Messages splits usage between two events.
use super::*;

#[derive(Default)]
pub(super) struct State {
    started: bool,
    pub finished: bool,
    initial: Value,
}

fn number(v: &Value, key: &str) -> Option<u64> {
    match v.get(key) {
        None | Some(Value::Null) => Some(0),
        Some(n) => n.as_u64(),
    }
}
/// Vendors name the cached part of a prompt differently.
fn chat_read(v: &Value) -> Option<&Value> {
    [
        &v["prompt_tokens_details"]["cached_tokens"],
        &v["cached_tokens"],
        &v["prompt_cache_hit_tokens"],
    ]
    .into_iter()
    .find(|n| !n.is_null())
}
fn tokens(api: Api, v: &Value) -> Option<ValueTokens> {
    let mut out = ValueTokens::default();
    match api {
        Api::Chat => {
            out.cache_read = chat_read(v).map_or(Some(0), Value::as_u64)?;
            out.cache_write_unknown = number(&v["prompt_tokens_details"], "cache_write_tokens")?;
            out.fresh_input = v["prompt_tokens"]
                .as_u64()?
                .checked_sub(out.cache_read)?
                .checked_sub(out.cache_write_unknown)?;
            out.output = v["completion_tokens"].as_u64()?;
            if let Some(total) = v["total_tokens"].as_u64() {
                let extra = total
                    .checked_sub(v["prompt_tokens"].as_u64()?)?
                    .checked_sub(out.output)?;
                // Some vendors report reasoning beside the completion.
                if extra != 0 {
                    if v["completion_tokens_details"]["reasoning_tokens"] != extra {
                        return None;
                    }
                    out.output += extra
                }
            }
        }
        Api::Messages => {
            out.fresh_input = v["input_tokens"].as_u64()?;
            out.output = v["output_tokens"].as_u64()?;
            out.cache_read = number(v, "cache_read_input_tokens")?;
            let write = number(v, "cache_creation_input_tokens")?;
            if let Some(d) = v.get("cache_creation").filter(|d| !d.is_null()) {
                if !d.is_object() {
                    return None;
                }
                out.cache_write5m = number(d, "ephemeral_5m_input_tokens")?;
                out.cache_write1h = number(d, "ephemeral_1h_input_tokens")?;
                if out.cache_write5m.checked_add(out.cache_write1h)? != write {
                    return None;
                }
            } else {
                out.cache_write_unknown = write
            }
        }
        Api::Gemini => {
            out.cache_read = number(v, "cachedContentTokenCount")?;
            out.fresh_input = v["promptTokenCount"]
                .as_u64()?
                .checked_sub(out.cache_read)?;
            // A limit reached while thinking reports no candidate tokens.
            if v.get("candidatesTokenCount").is_none() && v.get("thoughtsTokenCount").is_none() {
                return None;
            }
            out.output =
                number(v, "candidatesTokenCount")?.checked_add(number(v, "thoughtsTokenCount")?)?;
            if v.get("totalTokenCount").is_some()
                && v["totalTokenCount"].as_u64()?
                    != v["promptTokenCount"].as_u64()?.checked_add(out.output)?
            {
                return None;
            }
        }
        _ => return None,
    }
    out.raw_input().ok()?;
    Some(out)
}
impl Observer {
    fn measure(&mut self, v: &Value) {
        if v.is_null() {
            return;
        }
        let Some(t) = tokens(self.api, v) else {
            self.malformed = true;
            return;
        };
        if self.usage.is_some_and(|u| u != t) {
            self.malformed = true
        }
        self.observed_read = match self.api {
            Api::Chat => chat_read(v).is_some(),
            Api::Messages => v["cache_read_input_tokens"].is_u64(),
            Api::Gemini => v["cachedContentTokenCount"].is_u64(),
            _ => false,
        };
        self.usage = Some(t);
    }
    fn output_text(&mut self, v: &Value) {
        if let Some(s) = v.as_str() {
            self.answer += weigh(s);
            self.usable |= !s.is_empty()
        }
    }
    fn finish_native(&mut self, reason: &Value) {
        if self.native.finished {
            self.failed = true;
            return;
        }
        match (self.api, reason.as_str()) {
            (Api::Chat, Some("stop" | "tool_calls" | "function_call"))
            | (Api::Messages, Some("end_turn" | "tool_use" | "stop_sequence"))
            | (Api::Gemini, Some("STOP")) => {}
            (Api::Chat, Some("length"))
            | (
                Api::Messages,
                Some("max_tokens" | "model_context_window_exceeded" | "pause_turn"),
            )
            | (Api::Gemini, Some("MAX_TOKENS")) => self.truncated = true,
            (
                _,
                Some(
                    "content_filter" | "refusal" | "SAFETY" | "RECITATION" | "PROHIBITED_CONTENT"
                    | "BLOCKLIST" | "SPII",
                ),
            ) => self.refused = true,
            _ => {
                self.failed = true;
                return;
            }
        }
        self.native.finished = true;
    }
    fn message_block(&mut self, v: &Value) {
        match v["type"].as_str() {
            Some("text" | "text_delta") => self.output_text(&v["text"]),
            Some("tool_use") => {
                self.usable = v["name"].is_string() || self.usable;
                if v["input"].as_object().is_some_and(|o| !o.is_empty()) {
                    self.answer += weigh(&v["input"].to_string())
                }
            }
            Some("input_json_delta") => self.output_text(&v["partial_json"]),
            Some("thinking" | "thinking_delta") => {
                self.reasoning += v["thinking"].as_str().map_or(0, weigh)
            }
            Some("server_tool_use") if v["name"] == "web_search" => {}
            Some(
                "web_search_tool_result"
                | "citations_delta"
                | "signature_delta"
                | "redacted_thinking",
            ) => {}
            _ => self.failed = true,
        }
    }
    pub(super) fn native_frame(&mut self, v: &Value, stream: bool) {
        if self.completed || !v.is_object() || !v["error"].is_null() {
            self.failure(v);
            return;
        }
        self.identity(v);
        match self.api {
            Api::Chat => {
                let Some(choices) = v["choices"].as_array() else {
                    self.failed = true;
                    return;
                };
                if choices.len() > 1 || (self.native.finished && !choices.is_empty()) {
                    self.failed = true;
                    return;
                }
                if let Some(c) = choices.first() {
                    if c.get("index").is_some_and(|i| i != 0) {
                        self.failed = true
                    }
                    let m = if stream { &c["delta"] } else { &c["message"] };
                    self.output_text(&m["content"]);
                    self.refused |= !m["refusal"].is_null();
                    self.reasoning += m["reasoning_content"].as_str().map_or(0, weigh);
                    for call in m["tool_calls"].as_array().into_iter().flatten() {
                        self.usable |= call["function"]["name"].is_string();
                        self.output_text(&call["function"]["arguments"]);
                    }
                    if !c["finish_reason"].is_null() {
                        self.finish_native(&c["finish_reason"])
                    }
                }
                if !v["usage"].is_null() && self.native.finished {
                    self.measure(&v["usage"])
                }
                self.completed = !stream && self.native.finished;
            }
            Api::Messages if !stream => {
                if v["type"] != "message" || !v["content"].is_array() {
                    self.failed = true;
                    return;
                }
                for block in v["content"].as_array().into_iter().flatten() {
                    self.message_block(block)
                }
                self.finish_native(&v["stop_reason"]);
                self.measure(&v["usage"]);
                self.completed = self.native.finished;
            }
            Api::Messages => match v["type"].as_str() {
                Some("ping") => {}
                Some("message_start") if !self.native.started => {
                    self.identity(&v["message"]);
                    self.native.started = true;
                    self.native.initial = v["message"]["usage"].clone();
                    self.partial = tokens(Api::Messages, &self.native.initial)
                        .filter(|t| t.raw_input().is_ok_and(|n| n > 0));
                }
                Some("message_stop") if self.native.finished => self.completed = true,
                _ if !self.native.started || self.native.finished => self.failed = true,
                Some("content_block_start") => self.message_block(&v["content_block"]),
                Some("content_block_stop") => {}
                Some("content_block_delta") => self.message_block(&v["delta"]),
                Some("message_delta") => {
                    self.finish_native(&v["delta"]["stop_reason"]);
                    let mut merged = self.native.initial.take();
                    if let Some(o) = merged.as_object_mut() {
                        o.remove("output_tokens");
                    }
                    if v["usage"]["cache_creation_input_tokens"].is_u64()
                        && v["usage"]["cache_creation"].is_null()
                        && merged["cache_creation_input_tokens"]
                            != v["usage"]["cache_creation_input_tokens"]
                        && let Some(o) = merged.as_object_mut()
                    {
                        // The split described the earlier count.
                        o.remove("cache_creation");
                    }
                    // The last count is the cumulative one. A converted
                    // stream cannot know its input before the end, so it
                    // starts at zero. Only a count that shrinks is wrong.
                    for (k, n) in v["usage"].as_object().into_iter().flatten() {
                        let (before, after) = (merged[k.as_str()].as_u64(), n.as_u64());
                        if before.is_some_and(|b| after.is_some_and(|a| a < b)) {
                            self.malformed = true;
                        }
                        if merged.is_null() || merged.is_object() {
                            if !n.is_null() {
                                merged[k] = n.clone()
                            }
                        } else {
                            self.malformed = true
                        }
                    }
                    if merged.get("output_tokens").is_some() {
                        self.measure(&merged)
                    }
                }
                _ => self.failed = true,
            },
            Api::Gemini => {
                if let Some(name) = v.get("modelVersion") {
                    if let Some(m) = name.as_str() {
                        self.identity(&json!({"model":m.strip_prefix("models/").unwrap_or(m)}))
                    } else {
                        self.malformed = true
                    }
                }
                if !v["promptFeedback"]["blockReason"].is_null() {
                    self.refused = true;
                    return;
                }
                let Some(candidates) = v["candidates"].as_array() else {
                    self.failed = true;
                    return;
                };
                if candidates.len() > 1 {
                    self.failed = true;
                    return;
                }
                if let Some(c) = candidates.first() {
                    for p in c["content"]["parts"].as_array().into_iter().flatten() {
                        if p["thought"] == true {
                            self.reasoning += p["text"].as_str().map_or(0, weigh)
                        } else if p["functionCall"]["name"].is_string() {
                            self.usable = true;
                            self.answer += weigh(&p["functionCall"]["args"].to_string())
                        } else if p["text"].is_string() {
                            self.output_text(&p["text"])
                        } else if p["thoughtSignature"].is_string() {
                            // Sent on its own at the end of a thought.
                        } else {
                            self.failed = true
                        }
                    }
                    if !c["finishReason"].is_null() {
                        self.finish_native(&c["finishReason"])
                    }
                }
                if self.native.finished {
                    self.measure(&v["usageMetadata"]);
                    self.completed = true;
                }
            }
            Api::Responses => unreachable!(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn frame(o: &mut Observer, v: Value) {
        for bytes in format!("data: {v}\n\n").as_bytes().chunks(3) {
            o.push(bytes)
        }
    }
    #[test]
    fn chat_requires_terminal_and_reconciles_trailing_usage() {
        let mut o = Observer::new(Api::Chat);
        frame(
            &mut o,
            json!({"model":"m","choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]}),
        );
        assert!(o.evidence().is_err());
        frame(
            &mut o,
            json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":4}}}),
        );
        o.push(b"data: [DONE]\n\n");
        assert_eq!(o.evidence().unwrap().unwrap().fresh_input, 8);
        assert!(!o.matches_execution("wrong"));
        frame(&mut o, json!({"choices":[]}));
        assert!(o.evidence().is_err());
    }
    #[test]
    fn messages_usage_is_cumulative_and_requires_message_stop() {
        let mut o = Observer::new(Api::Messages);
        frame(
            &mut o,
            json!({"type":"message_start","message":{"model":"m","usage":{"input_tokens":7,"cache_read_input_tokens":4,"output_tokens":1}}}),
        );
        frame(
            &mut o,
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}),
        );
        frame(
            &mut o,
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        );
        assert!(o.evidence().is_err());
        frame(&mut o, json!({"type":"message_stop"}));
        let t = o.evidence().unwrap().unwrap();
        assert_eq!((t.fresh_input, t.cache_read, t.output), (7, 4, 3));
        assert!(o.usable);
    }
    /// A stream converted from another protocol learns its input at the end.
    #[test]
    fn a_converted_messages_stream_reports_its_input_last() {
        let stream = |start: Value, end: Value| {
            let mut o = Observer::new(Api::Messages);
            for v in [
                json!({"type":"message_start","message":{"model":"m","usage":start}}),
                json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"hello"}}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":end}),
                json!({"type":"message_stop"}),
            ] {
                frame(&mut o, v)
            }
            o
        };
        let o = stream(
            json!({"input_tokens":0,"output_tokens":0}),
            json!({"input_tokens":2030,"output_tokens":9,"cache_read_input_tokens":8000}),
        );
        assert!(o.matches_execution("m") && o.observed_read);
        let t = o.evidence().unwrap().unwrap();
        assert_eq!((t.fresh_input, t.cache_read, t.output), (2030, 8000, 9));
        // Nothing was known about the input while it ran.
        assert!(o.measured().is_none());
        let o = stream(
            json!({"input_tokens":7,"cache_read_input_tokens":90,"output_tokens":1,
                "cache_creation_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}),
            json!({"output_tokens":9,"cache_creation_input_tokens":40}),
        );
        let t = o.evidence().unwrap().unwrap();
        assert_eq!((t.fresh_input, t.cache_write_unknown), (7, 40));
        let partial = o.measured().unwrap();
        assert_eq!((partial.fresh_input, partial.cache_read), (7, 90));
        // A count that shrinks contradicts itself.
        let o = stream(
            json!({"input_tokens":50}),
            json!({"input_tokens":7,"output_tokens":9}),
        );
        assert!(!o.matches_execution("m"));
        // The whole field may be missing. That is not a zero we were told.
        let o = stream(Value::Null, json!({"input_tokens":7,"output_tokens":9}));
        assert!(o.matches_execution("m") && !o.observed_read);
        assert_eq!(o.evidence().unwrap().unwrap().fresh_input, 7);
    }
    #[test]
    fn chat_vendors_report_cache_and_reasoning_in_their_own_fields() {
        let read = |usage: Value| tokens(Api::Chat, &usage);
        for (usage, expected) in [
            (
                json!({"prompt_tokens":10,"completion_tokens":5,"cached_tokens":4}),
                (6, 4, 5),
            ),
            (
                json!({"prompt_tokens":10,"completion_tokens":5,"prompt_cache_hit_tokens":4}),
                (6, 4, 5),
            ),
            (
                json!({"prompt_tokens":10,"completion_tokens":5,"total_tokens":18,"prompt_tokens_details":null,
                    "completion_tokens_details":{"reasoning_tokens":3}}),
                (10, 0, 8),
            ),
        ] {
            let t = read(usage).unwrap();
            assert_eq!((t.fresh_input, t.cache_read, t.output), expected);
        }
        assert!(
            read(json!({"prompt_tokens":10,"completion_tokens":5,"total_tokens":18})).is_none()
        );
    }
    #[test]
    fn an_alias_may_answer_with_its_dated_snapshot_only() {
        for (declared, same) in [
            ("m", true),
            ("m-20250929", true),
            ("m-2024-08-06", true),
            ("m-mini", false),
            ("m-99999999", false),
            ("m-2", false),
        ] {
            assert_eq!(same_model(declared, "m"), same, "{declared}");
        }
    }
    #[test]
    fn gemini_counts_thoughts_and_rejects_inconsistent_totals() {
        let mut v = json!({"modelVersion":"models/m","candidates":[{"content":{"parts":[{"text":"hi"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":7,"cachedContentTokenCount":3,"candidatesTokenCount":4,"thoughtsTokenCount":2,"totalTokenCount":13}});
        let mut o = Observer::new(Api::Gemini);
        assert!(o.document(v.to_string().as_bytes()));
        assert!(o.matches_execution("m"));
        assert_eq!(o.evidence().unwrap().unwrap().output, 6);
        v["usageMetadata"]["totalTokenCount"] = json!(12);
        let mut o = Observer::new(Api::Gemini);
        frame(&mut o, v);
        assert!(o.malformed);
    }
}
