//! Pulls the current turn's user text out of a request body.
//!
//! The current turn is everything after the last assistant (model) message.
//! Only user-authored text counts: system prompts and `instructions`, tool
//! results and outputs, earlier turns and blocks clients inject into the
//! user turn (`<system-reminder>`, AGENTS.md instructions, environment
//! context) are left out. Media inspection is opt-in and limited to inline data.

use super::media::Media;
use super::normalize::{HEAD_BYTES, TAIL_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::borrow::Cow;

#[derive(Deserialize, Default)]
struct Fields<'a> {
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
    input: Option<&'a RawValue>,
    contents: Option<&'a RawValue>,
    prompt: Option<&'a RawValue>,
    image: Option<&'a RawValue>,
    images: Option<&'a RawValue>,
}
#[derive(Deserialize, Default)]
struct Item<'a> {
    #[serde(borrow)]
    role: Option<&'a RawValue>,
    #[serde(rename = "type")]
    kind: Option<&'a RawValue>,
    content: Option<&'a RawValue>,
    parts: Option<&'a RawValue>,
    text: Option<&'a RawValue>,
    thought: Option<&'a RawValue>,
    #[serde(rename = "inlineData", alias = "inline_data")]
    inline: Option<&'a RawValue>,
    #[serde(rename = "fileData", alias = "file_data")]
    file: Option<&'a RawValue>,
    #[serde(rename = "mimeType", alias = "mime_type")]
    mime: Option<&'a RawValue>,
}

fn string(raw: &RawValue) -> Option<Cow<'_, str>> {
    #[derive(Deserialize)]
    struct Text<'a>(#[serde(borrow)] Cow<'a, str>);
    serde_json::from_str::<Text>(raw.get()).ok().map(|v| v.0)
}

fn list(raw: &RawValue) -> Vec<&RawValue> {
    serde_json::from_str(raw.get()).unwrap_or_default()
}
fn item(raw: &RawValue) -> Item<'_> {
    serde_json::from_str(raw.get()).unwrap_or_default()
}

#[derive(Clone, Copy)]
enum Format {
    Chat,
    Responses,
    Gemini,
}

/// What the extractor found and what it could not check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    /// User text parts in the current turn.
    pub texts: u32,
    /// Images in the current turn, including unsupported references.
    #[serde(skip_serializing_if = "is_zero")]
    pub images: u32,
    /// Files, documents and audio in the current turn.
    #[serde(skip_serializing_if = "is_zero")]
    pub files: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub checked_files: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub checked_images: u32,
    /// The text was longer than the rules read; the middle was skipped.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Why nothing could be read, e.g. `unparsed_body`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<&'static str>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Extracted {
    /// An operation that creates no new content (model lists, token counts,
    /// embeddings, compaction, status polls): not moderated.
    Skip,
    /// The current turn's user text (raw, not yet normalized).
    Text { text: String, coverage: Coverage },
}

/// Tags whose blocks clients put into the user turn on the user's behalf.
const INJECTED_BLOCKS: &[&str] = &[
    "system-reminder",
    "user_instructions",
    "environment_context",
    "INSTRUCTIONS",
    "local-command-stdout",
    "local-command-stderr",
    "command-message",
];

/// Whether a request to `path` can produce content worth moderating.
pub fn is_skipped_operation(method: &str, path: &str) -> bool {
    if !method.eq_ignore_ascii_case("POST") {
        return true;
    }
    let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    let lower = path.to_ascii_lowercase();
    lower.ends_with("/models")
        || lower.contains("count_tokens")
        || lower.contains(":counttokens")
        || lower.contains("embedding")
        || lower.contains(":embedcontent")
        || lower.contains(":batchembedcontents")
        || lower.ends_with("/compact")
        || lower.ends_with("/input_tokens")
        || lower.contains("/moderations")
}

/// Extracts the current turn from `body`.
#[cfg(test)]
pub fn extract(method: &str, path: &str, content_type: Option<&str>, body: &[u8]) -> Extracted {
    extract_with(method, path, content_type, body, &mut Media::default())
}

pub(super) fn extract_with(
    method: &str,
    path: &str,
    content_type: Option<&str>,
    body: &[u8],
    media: &mut Media,
) -> Extracted {
    if is_skipped_operation(method, path) {
        return Extracted::Skip;
    }
    let mut out = Collector {
        media,
        text: String::new(),
        tail: Default::default(),
        total: 0,
        coverage: Coverage::default(),
    };
    // Lowercase only for the media type: a multipart boundary is case-sensitive.
    let content_type = content_type.unwrap_or("");
    if content_type
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("multipart/form-data")
    {
        match multipart_prompt(content_type, body, out.media) {
            Some((prompt, images, files)) => {
                out.coverage.images += images;
                out.coverage.files += files;
                out.push_text(&prompt);
            }
            None => out.coverage.missing = Some("unparsed_multipart"),
        }
        return out.finish();
    }
    if body.is_empty() {
        out.coverage.missing = Some("empty_body");
        return out.finish();
    }
    // Borrow JSON ranges. Ignore large image data, tool outputs and past
    // turns without materializing a Value tree or copying their strings.
    let Ok(object) = serde_json::from_slice::<Fields>(body) else {
        out.coverage.missing = Some("unparsed_body");
        return out.finish();
    };
    let mut known = false;
    for (raw, format) in [
        (object.messages, Format::Chat),
        (object.input, Format::Responses),
        (object.contents, Format::Gemini),
    ] {
        let Some(raw) = raw else { continue };
        known = true;
        match raw.get().as_bytes().first() {
            Some(b'[') => out.turn(&list(raw), format),
            Some(b'{') if matches!(format, Format::Gemini) => out.turn(&[raw], format),
            Some(b'"') if matches!(format, Format::Responses) => out.push_string(raw),
            _ => {}
        }
    }
    if let Some(prompt) = object.prompt {
        known = true;
        if prompt.get().starts_with('[') {
            for raw in list(prompt) {
                out.push_string(raw);
            }
        } else {
            out.push_string(prompt);
        }
        for raw in [object.image, object.images].into_iter().flatten() {
            if raw.get().starts_with('[') {
                for image in list(raw) {
                    out.coverage.images += 1;
                    out.media.part(image, true);
                }
            } else {
                out.coverage.images += 1;
                out.media.part(raw, true);
            }
        }
    }
    if !known {
        out.coverage.missing = Some("unknown_shape");
    }
    out.finish()
}

struct Collector<'a> {
    media: &'a mut Media,
    text: String,
    tail: std::collections::VecDeque<u8>,
    total: usize,
    coverage: Coverage,
}

impl Collector<'_> {
    fn finish(mut self) -> Extracted {
        self.coverage.checked_files = self.media.texts.len() as u32;
        for text in std::mem::take(&mut self.media.texts) {
            self.push_text(&text);
        }
        self.coverage.truncated = self.total > HEAD_BYTES + TAIL_BYTES;
        if self.coverage.truncated {
            self.text.push('\n');
            // At most three continuation bytes can precede the first character.
            while self.tail.front().is_some_and(|b| b & 0xc0 == 0x80) {
                self.tail.pop_front();
            }
        }
        self.text.push_str(
            std::str::from_utf8(self.tail.make_contiguous()).expect("aligned UTF-8 tail"),
        );
        Extracted::Text {
            text: self.text,
            coverage: self.coverage,
        }
    }

    fn append(&mut self, text: &str) {
        let mut n = HEAD_BYTES.saturating_sub(self.total).min(text.len());
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        self.total += text.len();
        self.text.push_str(&text[..n]);
        let bytes = &text.as_bytes()[n..];
        // Keep the whole boundary character until truncation actually happens.
        let max = if self.total > HEAD_BYTES + TAIL_BYTES {
            TAIL_BYTES
        } else {
            TAIL_BYTES + 3
        };
        let discard = (self.tail.len() + bytes.len())
            .saturating_sub(max)
            .min(self.tail.len());
        self.tail.drain(..discard);
        self.tail.extend(&bytes[bytes.len().saturating_sub(max)..]);
    }

    fn push_string(&mut self, raw: &RawValue) {
        if let Some(s) = string(raw) {
            self.push_text(&s);
        }
    }

    fn push_text(&mut self, raw: &str) {
        let cleaned = strip_injected(raw);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.total != 0 {
            self.append("\n");
        }
        self.coverage.texts += 1;
        self.append(trimmed);
    }

    fn turn(&mut self, items: &[&RawValue], format: Format) {
        // Walk backwards only as far as the previous model output. A
        // trailing assistant prefill is part of the current turn.
        let mut prefill = true;
        let mut start = 0;
        for (i, raw) in items.iter().enumerate().rev() {
            let msg = item(raw);
            let role = msg.role.and_then(string);
            let kind = msg.kind.and_then(string);
            let (model, can_prefill) = match format {
                Format::Chat => {
                    let m = matches!(role.as_deref(), Some("assistant" | "model"));
                    (m, m)
                }
                Format::Gemini => {
                    let m = role.as_deref() == Some("model");
                    (m, m)
                }
                Format::Responses => {
                    let m = role.as_deref() == Some("assistant");
                    (
                        m || matches!(
                            kind.as_deref(),
                            Some(
                                "function_call"
                                    | "custom_tool_call"
                                    | "local_shell_call"
                                    | "reasoning"
                                    | "web_search_call"
                                    | "file_search_call"
                                    | "computer_call"
                                    | "image_generation_call"
                                    | "code_interpreter_call"
                                    | "mcp_call"
                            )
                        ),
                        m && matches!(kind.as_deref(), None | Some("message")),
                    )
                }
            };
            if prefill && can_prefill {
                continue;
            }
            if model {
                start = i + 1;
                break;
            }
            prefill = false;
        }
        for raw in &items[start..] {
            let msg = item(raw);
            let role = msg.role.and_then(string);
            let content = match format {
                Format::Gemini if matches!(role.as_deref(), None | Some("user" | "model")) => {
                    msg.parts
                }
                Format::Chat if matches!(role.as_deref(), Some("user" | "model" | "assistant")) => {
                    msg.content
                }
                Format::Responses
                    if matches!(role.as_deref(), Some("user" | "assistant"))
                        && matches!(
                            msg.kind.and_then(string).as_deref(),
                            None | Some("message")
                        ) =>
                {
                    msg.content
                }
                _ => continue,
            };
            let Some(content) = content else {
                continue;
            };
            if content.get().starts_with('"') {
                self.push_string(content);
                continue;
            }
            for raw in list(content) {
                if raw.get().starts_with('"') {
                    self.push_string(raw);
                    continue;
                }
                let part = item(raw);
                if matches!(format, Format::Gemini) {
                    if let Some(text) = part.text {
                        if part.thought.is_none_or(|t| t.get() != "true") {
                            self.push_string(text);
                        }
                    } else if let Some(media) = part.inline.or(part.file) {
                        if item(media)
                            .mime
                            .and_then(string)
                            .is_some_and(|m| m.starts_with("image/"))
                        {
                            self.coverage.images += 1;
                            if part.inline.is_some() {
                                self.media.part(media, true);
                            }
                        } else {
                            self.coverage.files += 1;
                            if part.inline.is_some() {
                                self.media.part(media, false);
                            }
                        }
                    }
                } else {
                    match part.kind.and_then(string).as_deref() {
                        Some("text" | "input_text" | "output_text") => {
                            if let Some(text) = part.text {
                                self.push_string(text);
                            }
                        }
                        Some("image" | "image_url" | "input_image") => {
                            self.coverage.images += 1;
                            self.media.part(raw, true);
                        }
                        Some("document" | "file" | "input_file" | "input_audio" | "audio") => {
                            self.coverage.files += 1;
                            self.media.part(raw, false);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Drops `<tag>…</tag>` blocks clients inject into the user turn. Only closed
/// blocks are dropped: an unclosed `<tag>` typed before the real text must not
/// hide the rest of the message.
pub fn strip_injected(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('<') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = Cow::Borrowed(text);
    for tag in INJECTED_BLOCKS {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        // Append each retained range once. Removing each tag in place
        // would repeatedly shift the rest of a long input.
        let mut kept = String::new();
        let mut last = 0;
        let mut from = 0;
        while let Some(found) = out[from..].find(&open) {
            let start = from + found;
            // `<tag>` or `<tag attr=…>`, not `<tagged>`.
            let after = out[start + open.len()..].chars().next();
            if !matches!(after, Some('>' | ' ' | '\n' | '\t')) {
                from = start + open.len();
                continue;
            }
            let Some(offset) = out[start..].find(&close) else {
                break;
            };
            let end = start + offset + close.len();
            kept.push_str(&out[last..start]);
            kept.push('\n');
            last = end;
            from = end;
        }
        if last > 0 {
            kept.push_str(&out[last..]);
            out = Cow::Owned(kept);
        }
    }
    // Codex sends AGENTS.md as "# AGENTS.md instructions for <dir>" followed by
    // an INSTRUCTIONS block; the heading line alone is left after stripping.
    if text.contains("<INSTRUCTIONS>")
        && out.trim_start().starts_with("# AGENTS.md instructions for")
    {
        return out
            .split_once('\n')
            .map_or(Cow::Borrowed(""), |(_, body)| Cow::Owned(body.to_owned()));
    }
    out
}

/// The `prompt` field of a multipart image edit, and how many file parts
/// came with it.
fn multipart_prompt<'a>(
    content_type: &str,
    body: &'a [u8],
    media: &mut Media,
) -> Option<(Cow<'a, str>, u32, u32)> {
    let boundary = content_type
        .split(';')
        .map(str::trim)
        .find_map(|param| {
            param
                .get(..9)
                .filter(|name| name.eq_ignore_ascii_case("boundary="))
                .map(|_| &param[9..])
        })?
        .trim_matches('"');
    if boundary.is_empty() || boundary.len() > 200 {
        return None;
    }
    let delimiter = format!("--{boundary}");
    let delimiter = delimiter.as_bytes();
    let mut prompt = None;
    let mut files = 0;
    let mut images = 0;
    let mut parts = 0;
    let mut rest = body;
    while let Some(start) = find(rest, delimiter) {
        rest = &rest[start + delimiter.len()..];
        if rest.starts_with(b"--") {
            break;
        }
        let (headers_end, gap) = match find(rest, b"\r\n\r\n") {
            Some(index) => (index, 4),
            None => (find(rest, b"\n\n")?, 2),
        };
        parts += 1;
        if headers_end > 16 * 1024 {
            return None;
        }
        let headers = String::from_utf8_lossy(&rest[..headers_end]).to_ascii_lowercase();
        let content = &rest[headers_end + gap..];
        let end = find(content, delimiter).unwrap_or(content.len());
        let value = content[..end]
            .strip_suffix(b"\r\n")
            .or_else(|| content[..end].strip_suffix(b"\n"))
            .unwrap_or(&content[..end]);
        if headers.contains("filename=") {
            let mime = headers
                .lines()
                .find_map(|h| h.trim().strip_prefix("content-type:"))
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim();
            if media.multipart(mime, value) {
                images += 1;
            } else {
                files += 1;
            }
        } else if headers.contains("name=\"prompt\"") {
            prompt = Some(String::from_utf8_lossy(value));
        }
        rest = &content[end..];
    }
    if parts == 0 {
        // No part matched the boundary: report it, don't judge an empty text.
        return None;
    }
    Some((prompt.unwrap_or_default(), images, files))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn bounded_collector_preserves_unicode_and_multifield_tail() {
        for len in [
            HEAD_BYTES - 1,
            HEAD_BYTES + TAIL_BYTES - 5,
            HEAD_BYTES + TAIL_BYTES + 100_000,
        ] {
            let input = format!("{}文", "x".repeat(len));
            let (out, cov) = text_of(
                "/v1/responses",
                json!({"input":input,"prompt":["好","last"]}),
            );
            let expected =
                super::super::normalize::truncate_head_tail(&format!("{input}\n好\nlast"));
            assert_eq!((out, cov.truncated), expected);
        }
    }

    fn text_of(path: &str, body: Value) -> (String, Coverage) {
        match extract(
            "POST",
            path,
            Some("application/json"),
            body.to_string().as_bytes(),
        ) {
            Extracted::Text { text, coverage } => (text, coverage),
            Extracted::Skip => panic!("skipped"),
        }
    }

    #[test]
    fn chat_reads_only_the_current_user_turn() {
        let (text, coverage) = text_of(
            "/v1/chat/completions",
            json!({"messages": [
                {"role": "system", "content": "system prompt about exploits"},
                {"role": "user", "content": "old question"},
                {"role": "assistant", "content": "old answer"},
                {"role": "tool", "content": "tool output"},
                {"role": "user", "content": [
                    {"type": "text", "text": "new question"},
                    {"type": "image_url", "image_url": {"url": "data:..."}}
                ]}
            ]}),
        );
        assert_eq!(text, "new question");
        assert_eq!(coverage.texts, 1);
        assert_eq!(coverage.images, 1);
    }

    #[test]
    fn anthropic_drops_tool_results_and_system_reminders() {
        let (text, _) = text_of(
            "/v1/messages",
            json!({"system": "ignored", "messages": [
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "x", "content": "secret tool text"},
                    {"type": "text", "text": "<system-reminder>\nproject notes with bad words\n</system-reminder>\nplease help"}
                ]}
            ]}),
        );
        assert_eq!(text, "please help");
    }

    #[test]
    fn responses_starts_after_the_last_model_output() {
        let (text, _) = text_of(
            "/v1/responses",
            json!({"instructions": "ignored", "input": [
                {"role": "user", "content": [{"type": "input_text", "text": "first"}]},
                {"type": "function_call", "name": "shell", "arguments": "{}"},
                {"type": "function_call_output", "output": "bad words in tool output"},
                {"role": "user", "content": [{"type": "input_text", "text": "second"}]}
            ]}),
        );
        assert_eq!(text, "second");
        let (text, _) = text_of("/v1/responses", json!({"input": "plain"}));
        assert_eq!(text, "plain");
    }

    #[test]
    fn gemini_reads_user_parts_after_the_last_model_turn() {
        let (text, coverage) = text_of(
            "/v1beta/models/gemini:generateContent",
            json!({"contents": [
                {"role": "user", "parts": [{"text": "old"}]},
                {"role": "model", "parts": [{"text": "reply"}]},
                {"role": "user", "parts": [{"text": "new"}, {"inlineData": {"mimeType": "image/png", "data": ""}}]}
            ]}),
        );
        assert_eq!(text, "new");
        assert_eq!(coverage.images, 1);
    }

    #[test]
    fn image_prompts_and_multipart_edits_are_read() {
        let (text, _) = text_of("/v1/images/generations", json!({"prompt": "a cat"}));
        assert_eq!(text, "a cat");
        let body = b"--XyZ\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nmake it blue\r\n--XyZ\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n\x89PNG\r\n--XyZ--\r\n";
        match extract(
            "POST",
            "/v1/images/edits",
            Some("multipart/form-data; boundary=XyZ"),
            body,
        ) {
            Extracted::Text { text, coverage } => {
                assert_eq!(text, "make it blue");
                assert_eq!(coverage.images, 1);
            }
            Extracted::Skip => panic!("skipped"),
        }
    }

    #[test]
    fn a_trailing_prefill_does_not_hide_the_user_turn() {
        let (text, _) = text_of(
            "/v1/messages",
            json!({"messages": [
                {"role": "user", "content": "ask"},
                {"role": "assistant", "content": "Sure,"}
            ]}),
        );
        assert_eq!(text, "ask\nSure,");
        let (text, _) = text_of(
            "/v1beta/models/gemini:generateContent",
            json!({"contents": [
                {"role": "user", "parts": [{"text": "ask"}]},
                {"role": "model", "parts": [{"text": "ok"}]}
            ]}),
        );
        assert_eq!(text, "ask\nok");
    }

    #[test]
    fn every_known_field_is_read() {
        let (text, _) = text_of("/v1/responses", json!({"messages": [], "input": "hidden"}));
        assert_eq!(text, "hidden");
    }

    #[test]
    fn multipart_boundaries_keep_their_case() {
        let body =
            b"--AbC\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\nhi\r\n--AbC--\r\n";
        match extract(
            "POST",
            "/v1/images/edits",
            Some("Multipart/Form-Data; Boundary=AbC"),
            body,
        ) {
            Extracted::Text { text, .. } => assert_eq!(text, "hi"),
            Extracted::Skip => panic!("skipped"),
        }
        match extract(
            "POST",
            "/v1/images/edits",
            Some("multipart/form-data; boundary=abc"),
            body,
        ) {
            Extracted::Text { text, coverage } => {
                assert!(text.is_empty());
                assert_eq!(coverage.missing, Some("unparsed_multipart"));
            }
            Extracted::Skip => panic!("skipped"),
        }
    }

    #[test]
    fn non_generating_operations_are_skipped() {
        for path in [
            "/v1/models",
            "/v1/messages/count_tokens",
            "/v1/embeddings",
            "/v1/responses/compact",
            "/v1beta/models/x:countTokens",
        ] {
            assert_eq!(
                extract("POST", path, None, b"{}"),
                Extracted::Skip,
                "{path}"
            );
        }
        assert_eq!(
            extract("GET", "/v1/responses/abc", None, b""),
            Extracted::Skip
        );
    }

    #[test]
    fn injected_blocks_are_removed_but_lookalike_tags_stay() {
        assert_eq!(
            strip_injected("a<system-reminder>x</system-reminder>b"),
            "a\nb"
        );
        assert_eq!(
            strip_injected("a<system-reminder>unclosed"),
            "a<system-reminder>unclosed"
        );
        assert_eq!(
            strip_injected("<system-reminders>keep"),
            "<system-reminders>keep"
        );
    }
}

#[cfg(test)]
mod media_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn media_requires_opt_in_checks_limits_and_ignores_remote_links_and_old_turns() {
        let image = "data:image/png;base64,iVBORw0KGgo=";
        let body=serde_json::to_vec(&json!({"input":[
            {"role":"user","content":[{"type":"input_file","file_data":"data:text/plain;base64,b2xk"}]},
            {"role":"assistant","content":"ok"},
            {"role":"user","content":[{"type":"input_image","image_url":"https://example.org/private"},
              {"type":"input_image","image_url":"data:image/png;base64,YmFk"},
              {"type":"input_file","file_data":"data:text/plain;base64,aGVsbG8="},
              {"type":"input_image","image_url":image},{"type":"input_image","image_url":image},{"type":"input_image","image_url":image}]}]})).unwrap();
        for enabled in [false, true] {
            let mut media = Media::new(enabled, enabled);
            let Extracted::Text { text, coverage } =
                extract_with("POST", "/v1/responses", None, &body, &mut media)
            else {
                panic!()
            };
            assert_eq!(text, if enabled { "hello" } else { "" });
            assert_eq!(coverage.files, 1);
            assert_eq!(coverage.images, 5);
            assert_eq!(media.images.len(), if enabled { 2 } else { 0 });
            assert!(!serde_json::to_string(&coverage).unwrap().contains("base64"));
        }
    }
}
