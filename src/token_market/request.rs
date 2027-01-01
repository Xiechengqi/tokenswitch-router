//! What a buyer may send. Everything a request may reference has to be
//! inside it. The sole seller-side tool is separately authorized web search.
//!
//! Real clients keep adding optional fields. An unknown one is left out and
//! reported, never forwarded and never a reason to refuse. Only content or
//! an option whose loss would change the answer is refused, by name.
use super::{Api, Result, delivery::weigh, invalid, json, search};
use crate::error::AppError;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

mod chat;
mod documents;
mod gemini;
mod messages;
mod native;
pub(super) use native::{Endpoint, gemini_model};
const MAX_ITEMS: usize = 20_000;
const MAX_TOOLS: usize = 1024;
const MAX_IMAGES: u64 = 100;
/// The model's own output ceiling, and the most a buyer may ask for.
pub(super) const MAX_OUTPUT: u64 = 131_072;
/// Tokens a Client may add around the buyer's text: its instructions,
/// tool framing and compatibility items.
const INPUT_MARGIN: u64 = 32_768;
/// A typical image, and the most any supplier counts for one.
const IMAGE_TOKENS: u64 = 1_600;
const IMAGE_CAP: u64 = 8_192;

#[derive(Debug)]
pub(super) struct Request {
    pub api: super::Api,
    pub doc: Value,
    pub search: Option<search::Tool>,
    pub model: String,
    pub stream: bool,
    /// The conversation key sent in the body, if any.
    pub session: Option<String>,
    /// Hosted tools left out of `doc`.
    pub removed: Vec<String>,
    /// Optional fields left out of `doc`.
    pub dropped: Vec<String>,
    documents: documents::Documents,
    pub bounds: super::billing::Bounds,
    text_quarters: u64,
    /// No first byte is expected soon.
    pub slow: bool,
}

fn unsupported(what: &str) -> AppError {
    AppError::coded_bad_request(
        "token_market_unsupported",
        format!("Token Market does not support {what}."),
        json!({}),
    )
}

pub(super) fn search_unavailable() -> AppError {
    AppError::coded_bad_request(
        "token_market_search_unavailable",
        "Web search is unavailable for this request. You were not charged.",
        json!({}),
    )
}

pub(super) fn explain(mut error: AppError, zh: bool) -> AppError {
    match &mut error {
        AppError::Coded {
            code: "token_market_search_unavailable",
            message,
            ..
        } if zh => {
            *message = "这个请求无法联网搜索，本次未收费。".into();
        }
        AppError::Coded {
            code: "token_market_search_paused",
            message,
            ..
        } if zh => {
            *message = "上次搜索尚未完成。请重新发送完整问题。".into();
        }
        AppError::Coded {
            code: "token_market_unsupported",
            message,
            ..
        } => message.push_str(if zh {
            " 仅支持文本、内联图片、内联 PDF 和你自己执行的工具。"
        } else {
            " Send text, inline images, inline PDFs and tools you run yourself."
        }),
        _ => {}
    }
    error
}

/// What reading a request took out of it, and what it counted.
#[derive(Default)]
struct Reader {
    tools: Vec<String>,
    web_search: bool,
    search: Option<search::Tool>,
    fields: BTreeSet<String>,
    images: u64,
    image_bytes: u64,
    documents: documents::Documents,
}
/// The parts of a request every API has.
struct Head {
    model: String,
    stream: bool,
    session: Option<String>,
    limit: Option<u64>,
    slow: bool,
}

impl Reader {
    fn hosted(&mut self, kind: &str) {
        self.web_search |= kind.starts_with("web_search")
            || matches!(
                kind,
                "googleSearch" | "googleSearchRetrieval" | "enterpriseWebSearch" | "webSearch"
            );
        if !self.tools.iter().any(|t| t == kind) {
            self.tools.push(kind.into())
        }
    }
    /// Check the current tool list before validating the remaining local choices.
    /// A buyer-defined function can itself be named web_search.
    fn check_search(&mut self, m: &mut Map<String, Value>) -> Result<()> {
        let choice = m.get("tool_choice").unwrap_or(&Value::Null);
        let kind = choice.as_str().or_else(|| choice["type"].as_str());
        if kind == Some("none") {
            self.search = None;
            return Ok(());
        }
        let selected = kind.is_some_and(|s| s.starts_with("web_search"))
            || tool_name(choice).is_some_and(|name| {
                name.starts_with("web_search")
                    && !local_tools(m).any(|t| tool_name(t) == Some(name))
            });
        let required = selected || (self.web_search && local_tools(m).next().is_none());
        if let Some(search) = &mut self.search {
            search.required = required;
            if selected {
                m.insert(
                    "tool_choice".into(),
                    if m.contains_key("messages") {
                        json!({"type":"tool","name":"web_search"})
                    } else {
                        json!({"type":"web_search"})
                    },
                );
            }
        } else if required {
            return Err(search_unavailable());
        }
        Ok(())
    }
    /// Only names that are safe in a response header are reported.
    fn dropped(&mut self, name: &str) {
        if self.fields.len() < 32
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            self.fields.insert(name.into());
        }
    }
    /// Keep the known top-level fields. `private` ones identify the buyer's
    /// installation or only steer billing, so they go without a notice.
    fn fields(
        &mut self,
        m: &mut Map<String, Value>,
        known: &[&str],
        refused: &[(&str, &str)],
        private: &[&str],
    ) -> Result<()> {
        for (key, what) in refused {
            let used = match m.get(*key) {
                None | Some(Value::Null | Value::Bool(false)) => false,
                Some(Value::Array(a)) => !a.is_empty(),
                Some(Value::Object(o)) => !o.is_empty(),
                Some(_) => true,
            };
            if used {
                return Err(unsupported(what));
            }
            m.remove(*key);
        }
        m.retain(|k, v| {
            if v.is_null() {
                return false;
            }
            let keep = known.contains(&k.as_str());
            if !keep && !private.contains(&k.as_str()) {
                self.dropped(k)
            }
            keep
        });
        Ok(())
    }
    fn image(&mut self, mime: &str, data: &str) -> Result<()> {
        let kind = mime.strip_prefix("image/").unwrap_or_default();
        if !matches!(kind, "png" | "jpeg" | "jpg" | "gif" | "webp") {
            return Err(unsupported("this media type"));
        }
        if data.is_empty()
            || !data
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=-_\r\n".contains(&b))
        {
            return Err(invalid("an image is not valid base64"));
        }
        self.images += 1;
        self.image_bytes += data.len() as u64;
        if self.images > MAX_IMAGES {
            return Err(unsupported("more than 100 images in one request"));
        }
        Ok(())
    }
    fn data_url(&mut self, url: &Value) -> Result<()> {
        // The seller's account must not fetch an address the buyer chose.
        let (mime, data) = url
            .as_str()
            .and_then(|s| s.strip_prefix("data:"))
            .and_then(|s| s.split_once(";base64,"))
            .ok_or_else(|| unsupported("image links or file IDs"))?;
        self.image(mime, data)
    }
    fn finish(self, api: super::Api, doc: Value, head: Head, body: usize) -> Request {
        // Base64 weighs one quarter token a byte. Price the media separately.
        let encoded = self.image_bytes + self.documents.bytes;
        let text = weigh_all(&doc, false).saturating_sub(encoded);
        let estimate = text.div_ceil(4) + self.images * IMAGE_TOKENS + self.documents.estimate;
        let cap = (body as u64).saturating_sub(encoded)
            + self.images * IMAGE_CAP
            + self.documents.cap
            + INPUT_MARGIN;
        Request {
            api,
            model: head.model,
            stream: head.stream,
            session: head.session,
            removed: self.tools,
            search: self.search,
            dropped: self.fields.into_iter().collect(),
            documents: self.documents,
            slow: head.slow,
            text_quarters: text,
            bounds: super::billing::Bounds {
                input_estimate: estimate,
                input_cap: cap.max(estimate),
                // Clients raise tiny limits to the upstream minimum of 16.
                output_cap: head.limit.map_or(MAX_OUTPUT, |n| n.max(16) + n / 10 + 64),
            },
            doc,
        }
    }
}

fn check(m: &Map<String, Value>, key: &str, ok: impl Fn(&Value) -> bool) -> Result<()> {
    if m.get(key).is_none_or(ok) {
        Ok(())
    } else {
        Err(invalid(&format!("invalid `{key}`")))
    }
}
/// The first limit present wins. More than we sell is our own maximum.
fn limit(m: &mut Map<String, Value>, keys: &[&str]) -> Result<Option<u64>> {
    let mut found = None;
    for key in keys {
        let Some(v) = m.remove(*key) else { continue };
        if found.is_none() {
            let n = v
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid(&format!("invalid `{key}`")))?
                .min(MAX_OUTPUT);
            m.insert((*key).into(), json!(n));
            found = Some(n);
        }
    }
    Ok(found)
}
fn model(m: &Map<String, Value>) -> Result<String> {
    m.get("model")
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty() && x.len() <= 200)
        .map(str::to_owned)
        .ok_or_else(|| invalid("a model ID is required"))
}
fn streams(m: &Map<String, Value>) -> Result<bool> {
    check(m, "stream", Value::is_boolean)?;
    Ok(m.get("stream").and_then(Value::as_bool).unwrap_or(false))
}
fn session(v: Option<Value>) -> Option<String> {
    v.as_ref()
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 200)
        .map(str::to_owned)
}
fn tool_name(v: &Value) -> Option<&str> {
    v["name"]
        .as_str()
        .or_else(|| v["function"]["name"].as_str())
}
/// Responses can also declare tools in input items or group them in namespaces.
/// An empty namespace cannot answer a call.
fn local_tools(m: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    fn array(v: Option<&Value>) -> &[Value] {
        v.and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
    let added = array(m.get("input"))
        .iter()
        .filter(|v| v["type"] == "additional_tools")
        .flat_map(|v| array(v.get("tools")));
    array(m.get("tools")).iter().chain(added).flat_map(|t| {
        if t["type"] == "namespace" {
            array(t.get("tools"))
        } else {
            std::slice::from_ref(t)
        }
    })
}
/// Without any tool left, the options about tools make a request invalid.
fn without_tools(
    m: &mut Map<String, Value>,
    r: &Reader,
    forced: impl Fn(&Value) -> bool,
) -> Result<()> {
    if r.search.as_ref().is_some_and(|s| s.required) {
        return Ok(());
    }
    if m.get("tools")
        .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Ok(());
    }
    if m.get("tool_choice").is_some_and(forced) {
        if let Some(name) = tool_name(&m["tool_choice"])
            .filter(|s| hosted(s))
            .or_else(|| r.tools.first().map(String::as_str))
        {
            return Err(unsupported(&format!("the hosted tool `{name}`")));
        }
        return Err(unsupported("a required tool without a definition"));
    }
    for key in ["tools", "tool_choice", "parallel_tool_calls"] {
        m.remove(key);
    }
    Ok(())
}
fn list<'a>(v: &'a mut Value, what: &str, max: usize) -> Result<&'a mut Vec<Value>> {
    v.as_array_mut()
        .filter(|a| a.len() <= max)
        .ok_or_else(|| invalid(&format!("`{what}` must be a list")))
}
fn named(v: &Value) -> bool {
    v["name"].as_str().is_some_and(|name| !name.is_empty())
}
fn slow_effort(effort: Option<&str>) -> bool {
    !matches!(
        effort.unwrap_or_default(),
        "none" | "minimal" | "low" | "medium" | ""
    )
}
/// A client moves its cache marks to the newest turn each time.
fn unmark(v: &mut Value, depth: u8) {
    match v {
        Value::Object(o) => {
            o.remove("cache_control");
            if depth > 0
                && let Some(v) = o.get_mut("content")
            {
                unmark(v, depth - 1)
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| unmark(v, depth)),
        _ => {}
    }
}

/// Run by the provider under the seller's account, often with extra fees.
fn hosted(kind: &str) -> bool {
    [
        "web_search",
        "web_fetch",
        "code_execution",
        "tool_search_tool",
        "advisor",
        "mcp_toolset",
        "image_gen",
        "computer",
    ]
    .iter()
    .any(|p| kind.starts_with(p))
        || matches!(kind, "file_search" | "code_interpreter" | "mcp")
}

/// Filter hosted tools before deciding whether the request needs web search.
fn tool(v: &mut Value, nested: bool, r: &mut Reader) -> Result<bool> {
    let kind = v["type"].as_str().unwrap_or_default().to_owned();
    let named = v["name"].as_str().is_some_and(|s| !s.is_empty());
    // Codex runs these through the account's image quota.
    if kind == "namespace" && v["name"] == "image_gen"
        || kind == "function" && v["name"] == "image_gen.imagegen"
    {
        r.hosted("image_gen");
        return Ok(false);
    }
    let known = match kind.as_str() {
        "function" => named || v["function"].is_object(),
        "custom" => named,
        "local_shell" => !nested,
        "tool_search" => !nested && v["execution"] == "client",
        "namespace" if !nested && named => {
            tools(&mut v["tools"], true, r)?;
            true
        }
        _ => false,
    };
    if !known && hosted(&kind) {
        r.hosted(&kind);
        return Ok(false);
    }
    if !known {
        return Err(unsupported(&format!("the tool type `{kind}`")));
    }
    Ok(true)
}

fn tools(v: &mut Value, nested: bool, r: &mut Reader) -> Result<()> {
    let list = v
        .as_array_mut()
        .filter(|a| a.len() <= MAX_TOOLS)
        .ok_or_else(|| unsupported("this tool list"))?;
    let mut kept = Vec::with_capacity(list.len());
    for mut item in std::mem::take(list) {
        if tool(&mut item, nested, r)? {
            kept.push(item)
        }
    }
    *list = kept;
    Ok(())
}

fn keep(item: &mut Map<String, Value>, keys: &[&str]) {
    // Item IDs name records stored for one account, and new clients add
    // private metadata here. Neither may reach a seller.
    item.retain(|k, _| k == "type" || keys.contains(&k.as_str()));
}

/// Text and inline media, in a message or a tool result.
fn content(v: &mut Value, r: &mut Reader, files: bool) -> Result<()> {
    if v.is_string() || v.is_null() {
        return Ok(());
    }
    for part in list(v, "content", MAX_ITEMS)? {
        let kind = part["type"].as_str().unwrap_or_default().to_owned();
        let ok = match kind.as_str() {
            "input_text" | "output_text" | "text" => part["text"].is_string(),
            "refusal" => part["refusal"].is_string(),
            "input_image" => {
                r.data_url(&part["image_url"])?;
                true
            }
            "input_file" if files => {
                r.openai_file(part, false)?;
                continue;
            }
            _ => return Err(unsupported(&format!("the content type `{kind}`"))),
        };
        if !ok {
            return Err(invalid("a text part has no text"));
        }
        if let Some(o) = part.as_object_mut() {
            keep(o, &["text", "refusal", "image_url", "detail"])
        }
    }
    Ok(())
}

/// Returns false for items that only record a hosted call.
fn item(v: &mut Value, r: &mut Reader) -> Result<bool> {
    let kind = v
        .get("type")
        .map_or(Some("message"), Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if kind.strip_suffix("_call").is_some_and(hosted) {
        return Ok(false);
    }
    if kind == "additional_tools" {
        tools(&mut v["tools"], false, r)?;
    }
    let body = if kind == "message" {
        "content"
    } else {
        "output"
    };
    if kind == "message"
        && (v["content"].is_null()
            || !matches!(
                v["role"].as_str(),
                Some("system" | "developer" | "user" | "assistant")
            ))
    {
        return Err(invalid("a message needs a known role and content"));
    }
    let files = kind == "message" && v["role"] == "user"
        || matches!(
            kind.as_str(),
            "function_call_output" | "custom_tool_call_output" | "local_shell_call_output"
        );
    if let Some(v) = v.get_mut(body) {
        content(v, r, files)?
    }
    let object = v.as_object_mut().ok_or_else(|| unsupported("this input"))?;
    match kind.as_str() {
        "message" => keep(object, &["role", "content", "status", "phase"]),
        "reasoning" => keep(object, &["summary", "content", "encrypted_content"]),
        "function_call" => keep(
            object,
            &["call_id", "name", "namespace", "arguments", "status"],
        ),
        "custom_tool_call" => keep(object, &["call_id", "name", "namespace", "input", "status"]),
        "function_call_output" | "custom_tool_call_output" => {
            keep(object, &["call_id", "output", "status"])
        }
        "local_shell_call" => keep(object, &["call_id", "action", "status"]),
        "local_shell_call_output" => keep(object, &["call_id", "output", "status"]),
        "tool_search_call" => keep(object, &["call_id", "arguments", "execution", "status"]),
        "tool_search_output" => {
            // Sanitize historical results without treating them as a new search.
            let requested = r.web_search;
            tools(object.get_mut("tools").unwrap_or(&mut json!([])), false, r)?;
            r.web_search = requested;
            keep(object, &["call_id", "tools", "execution", "status"])
        }
        // Names this request's own tool list, not a stored record.
        "additional_tools" => keep(object, &["id", "role", "tools"]),
        _ => return Err(unsupported(&format!("the input item `{kind}`"))),
    }
    Ok(true)
}

/// Quarter tokens of everything the model reads. Sealed reasoning is
/// opaque to us, so it raises the cap through the body size only.
// Admission subtracts the validated media bytes itself. The independent
// comparison sees the final wire document, including Share-native shapes.
pub(super) fn weigh_all(v: &Value, compare: bool) -> u64 {
    match v {
        Value::String(s) => weigh(s),
        Value::Array(a) => a.iter().map(|v| weigh_all(v, compare)).sum(),
        Value::Object(o) => o
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "encrypted_content" | "signature" | "thoughtSignature"
                )
            })
            .map(|(k, value)| {
                let image = compare
                    && match k.as_str() {
                        "url" | "image_url" => value.as_str().is_some_and(|s| {
                            s.starts_with("data:image/") && s.contains(";base64,")
                        }),
                        "data" => ["media_type", "mimeType", "mime_type"]
                            .iter()
                            .any(|key| v[*key].as_str().is_some_and(|m| m.starts_with("image/"))),
                        _ => false,
                    };
                weigh(k)
                    + if image {
                        4 * IMAGE_TOKENS
                    } else {
                        weigh_all(value, compare)
                    }
            })
            .sum(),
        _ => 4,
    }
}

fn choice(v: &Value) -> bool {
    match v {
        Value::String(s) => matches!(s.as_str(), "auto" | "none" | "required"),
        Value::Object(o) => match o.get("type").and_then(Value::as_str) {
            Some("function" | "custom" | "local_shell") => true,
            Some("allowed_tools") => o["tools"].as_array().is_some_and(|a| {
                a.iter()
                    .all(|t| matches!(t["type"].as_str(), Some("function" | "custom")))
            }),
            _ => false,
        },
        _ => false,
    }
}

const FIELDS: &[&str] = &[
    "model",
    "input",
    "instructions",
    "stream",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "max_output_tokens",
    "temperature",
    "top_p",
    "reasoning",
    "text",
    "include",
];
const REFUSED: &[(&str, &str)] = &[
    (
        "previous_response_id",
        "`previous_response_id`: send the whole conversation in `input`",
    ),
    (
        "conversation",
        "`conversation`: send the whole conversation in `input`",
    ),
    ("prompt", "stored prompts"),
    ("background", "background responses"),
];

pub(super) fn parse(body: &[u8]) -> Result<Request> {
    let mut doc: Value =
        serde_json::from_slice(body).map_err(|_| invalid("invalid Responses JSON"))?;
    let m = doc
        .as_object_mut()
        .ok_or_else(|| invalid("invalid Responses JSON"))?;
    let mut r = Reader::default();
    let session = session(m.remove("prompt_cache_key"));
    r.search = search::Tool::read(m, Api::Responses)?;
    // Codex attaches installation and workspace identifiers.
    r.fields(
        m,
        FIELDS,
        REFUSED,
        &["client_metadata", "store", "stream_options"],
    )?;
    check(m, "instructions", Value::is_string)?;
    check(m, "parallel_tool_calls", Value::is_boolean)?;
    check(m, "temperature", Value::is_number)?;
    check(m, "top_p", Value::is_number)?;
    check(m, "reasoning", Value::is_object)?;
    check(m, "text", Value::is_object)?;
    // Everything else here names hosted results or log probabilities.
    if let Some(mut v) = m.remove("include")
        && list(&mut v, "include", 64)?
            .iter()
            .any(|x| x == "reasoning.encrypted_content")
    {
        m.insert("include".into(), json!(["reasoning.encrypted_content"]));
    }
    if let Some(o) = m.get_mut("reasoning").and_then(Value::as_object_mut) {
        o.retain(|k, v| {
            matches!(k.as_str(), "effort" | "summary" | "context") && (v.is_string() || v.is_null())
        })
    }
    if let Some(o) = m.get_mut("text").and_then(Value::as_object_mut) {
        o.retain(|k, _| matches!(k.as_str(), "verbosity" | "format"))
    }
    let model = model(m)?;
    if let Some(v) = m.get_mut("tools") {
        tools(v, false, &mut r)?;
    }
    match m.get_mut("input") {
        Some(Value::String(s)) if !s.trim().is_empty() => {}
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= MAX_ITEMS => {
            for mut v in std::mem::take(a) {
                if item(&mut v, &mut r)? {
                    a.push(v)
                }
            }
            if a.is_empty() {
                return Err(unsupported("an empty conversation"));
            }
        }
        _ => return Err(invalid("input must be text or a list of messages")),
    }
    r.check_search(m)?;
    if m.get("tool_choice")
        .is_some_and(|v| !choice(v) && !(r.search.is_some() && v["type"] == "web_search"))
    {
        return Err(unsupported("this `tool_choice`"));
    }
    without_tools(m, &r, |v| v != "auto" && v != "none")?;
    let stream = streams(m)?;
    let limit = limit(m, &["max_output_tokens"])?;
    m.insert("store".into(), json!(false));
    let slow = !stream || slow_effort(m.get("reasoning").and_then(|r| r["effort"].as_str()));
    let head = Head {
        model,
        stream,
        session,
        limit,
        slow,
    };
    Ok(r.finish(super::Api::Responses, doc, head, body.len()))
}

impl Request {
    pub fn retarget(&mut self, model: &str) {
        // Gemini carries the model only in Api::path. The other protocols
        // include its bytes in the validated input bounds.
        if self.api != Api::Gemini {
            let text = self.text_quarters.saturating_sub(weigh(&self.model)) + weigh(model);
            self.bounds.input_cap = self
                .bounds
                .input_cap
                .saturating_sub(self.model.len() as u64)
                + model.len() as u64;
            self.bounds.input_estimate =
                self.bounds.input_estimate - self.text_quarters.div_ceil(4) + text.div_ceil(4);
            self.text_quarters = text;
            self.bounds.input_cap = self.bounds.input_cap.max(self.bounds.input_estimate);
            self.doc["model"] = json!(model);
        }
        self.model = model.into();
    }

    fn turns(api: super::Api) -> &'static str {
        match api {
            super::Api::Responses => "input",
            super::Api::Messages | super::Api::Chat => "messages",
            super::Api::Gemini => "contents",
        }
    }
    pub fn input(&self) -> &[Value] {
        self.doc[Self::turns(self.api)]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }
    #[cfg(test)]
    pub fn items(&self) -> usize {
        self.input().len()
    }
    /// One digest per turn, to recognise the same conversation later.
    /// Computed before the database is locked: images make turns large.
    pub fn marks(&self) -> Vec<String> {
        self.input()
            .iter()
            .map(|v| {
                let mut v = v.clone();
                unmark(&mut v, 2);
                super::hash(v.to_string())
            })
            .collect()
    }
    /// Sealed reasoning only opens for the account that wrote it. Leave out
    /// what earlier accounts wrote, or the new one rejects the request.
    pub fn for_account(&self, foreign: usize) -> Value {
        let mut doc = self.doc.clone();
        match self.api {
            super::Api::Responses => {
                if let Some(input) = doc["input"].as_array_mut() {
                    let mut i = 0;
                    input.retain(|v| {
                        i += 1;
                        i > foreign || v["type"] != "reasoning"
                    });
                }
            }
            super::Api::Messages => messages::unseal(&mut doc, foreign),
            super::Api::Gemini => gemini::unseal(&mut doc, foreign),
            // Chat carries reasoning as plain text.
            super::Api::Chat => {}
        }
        doc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(v: Value) -> Result<Request> {
        parse(v.to_string().as_bytes())
    }

    #[test]
    fn stored_resources_are_refused_and_unknown_options_left_out() {
        for (field, value) in [
            ("previous_response_id", json!("resp_1")),
            ("conversation", json!("c")),
            ("background", json!(true)),
            ("max_output_tokens", json!(0)),
            ("tools", json!("x")),
            ("tools", json!([{"type":"unknown","name":"x"}])),
            ("tool_choice", json!({"type":"web_search"})),
            ("tool_choice", json!("required")),
            ("input", json!([])),
            (
                "input",
                json!([{"role":"user","content":[{"type":"input_image","image_url":"https://x"}]}]),
            ),
            (
                "input",
                json!([{"role":"user","content":[{"type":"input_image","file_id":"f"}]}]),
            ),
            (
                "input",
                json!([{"role":"user","content":[{"type":"input_file","file_id":"f"}]}]),
            ),
            ("input", json!([{"type":"item_reference","id":"msg_1"}])),
        ] {
            let mut v = json!({"model":"m","input":"test"});
            v[field] = value;
            assert!(read(v).is_err(), "{field}");
        }
        let r = read(json!({"model":"m","input":[{"role":"user","content":"hey"}],"store":true,
            "service_tier":"priority","metadata":{},"user":"u","background":false,"previous_response_id":null,
            "include":["web_search_call.results"],"max_output_tokens":MAX_OUTPUT+1,
            "text":{"format":{"type":"json_schema","name":"n","schema":{}}}}))
        .unwrap();
        assert_eq!(r.doc["store"], false);
        assert!(r.doc.get("include").is_none());
        assert_eq!(r.doc["text"]["format"]["name"], "n");
        assert_eq!(r.doc["max_output_tokens"], MAX_OUTPUT);
        assert_eq!(r.dropped, ["metadata", "service_tier", "user"]);
        assert!(!r.stream && r.slow);
    }

    #[test]
    fn an_image_counts_as_an_image_not_as_text() {
        let data = "A".repeat(400_000);
        let url = format!("data:image/png;base64,{data}");
        let r = read(json!({"model":"m","input":[
            {"role":"user","content":[{"type":"input_text","text":"hi"},{"type":"input_image","image_url":url,"detail":"high"}]},
            {"type":"function_call_output","call_id":"1","output":[{"type":"input_image","image_url":url}]}]}))
        .unwrap();
        assert!((3_200..3_300).contains(&r.bounds.input_estimate));
        assert!(r.bounds.input_cap < 60_000);
        assert_eq!(r.doc["input"][0]["content"][1]["detail"], "high");
    }

    #[test]
    fn only_current_usable_tools_count_alongside_web_search() {
        let mut body = json!({"model":"m","tool_choice":"auto","input":[
            {"type":"additional_tools","id":"a","role":"developer","tools":[
                {"type":"namespace","name":"n","tools":[{"type":"web_search_preview"}]}]},
            {"role":"user","content":"find it"}]});
        assert_eq!(
            read(body.clone()).unwrap_err().code(),
            Some("token_market_search_unavailable")
        );
        body["tools"] = json!([{"type":"web_search"},{"type":"image_generation"}]);
        body["input"][0]["tools"][0]["tools"] = json!([{"type":"function","name":"look"}]);
        let mixed = read(body).unwrap();
        assert_eq!(mixed.removed, ["web_search", "image_generation"]);
        assert_eq!(
            mixed.doc["input"][0]["tools"][0]["tools"][0]["name"],
            "look"
        );

        let history = read(json!({"model":"m","input":[
            {"type":"tool_search_output","call_id":"a","tools":[{"type":"web_search"}]},
            {"role":"user","content":"go on"}]}))
        .unwrap();
        assert_eq!(history.doc["input"][0]["tools"], json!([]));
    }

    #[test]
    fn a_codex_turn_keeps_local_tools_and_loses_hosted_ones() {
        let r = read(json!({
            "model":"m","stream":true,"store":false,"instructions":"be brief",
            "include":["reasoning.encrypted_content"],"prompt_cache_key":"thread",
            "client_metadata":{"session_id":"thread"},"parallel_tool_calls":false,"tool_choice":"auto",
            "reasoning":{"effort":"medium","summary":"auto","context":"all_turns"},
            "tools":[{"type":"function","name":"exec_command","parameters":{}},
                {"type":"custom","name":"apply_patch","format":{"type":"grammar"}},
                {"type":"namespace","name":"mcp","tools":[{"type":"function","name":"a"}]},
                {"type":"web_search","external_web_access":false}],
            "input":[
                {"type":"additional_tools","id":"at_1","role":"developer","tools":[
                    {"type":"namespace","name":"functions","tools":[{"type":"custom","name":"exec"}]}]},
                {"type":"message","id":"msg_1","role":"user","content":[{"type":"input_text","text":"hi"}]},
                {"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"opaque"},
                {"type":"function_call","id":"fc_1","call_id":"1","name":"exec_command","arguments":"{}"},
                {"type":"function_call_output","call_id":"1","output":"ok"},
                {"type":"web_search_call","id":"ws_1","status":"completed"},
                {"type":"reasoning","summary":[],"encrypted_content":"mine"}]
        }))
        .unwrap();
        assert_eq!(r.session.as_deref(), Some("thread"));
        assert_eq!(r.removed, ["web_search"]);
        assert_eq!(r.doc["tools"].as_array().unwrap().len(), 3);
        assert_eq!(r.items(), 6);
        assert!(!r.slow);
        let text = r.doc.to_string();
        for private in ["msg_1", "fc_1", "client_metadata", "prompt_cache_key"] {
            assert!(!text.contains(private), "{private}");
        }
        let moved = r.for_account(3).to_string();
        assert!(!moved.contains("opaque") && moved.contains("mine"));
        assert!(r.for_account(0).to_string().contains("opaque"));
        assert!(!r.for_account(usize::MAX).to_string().contains("mine"));
    }

    #[test]
    fn bounds_cover_the_request_and_follow_the_buyer_limit() {
        let text = "你好 world ".repeat(1000);
        let r = read(json!({"model":"m","input":text,"max_output_tokens":1})).unwrap();
        assert!(r.bounds.input_estimate > 2000 && r.bounds.input_estimate < r.bounds.input_cap);
        assert_eq!(r.bounds.output_cap, 80);
        let r = read(json!({"model":"m","input":"x"})).unwrap();
        assert_eq!(r.bounds.output_cap, MAX_OUTPUT);
    }
}
