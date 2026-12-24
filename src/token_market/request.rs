//! The accepted Responses subset. Everything a request may reference has to
//! be inside it: no stored resources, media or tools run by the seller's
//! account. Tools the buyer runs locally only ever exchange text.
use super::{Result, delivery::weigh, invalid, json};
use crate::error::AppError;
use serde_json::{Map, Value};

mod native;
pub(super) use native::{Endpoint, gemini_model};
const MAX_ITEMS: usize = 20_000;
const MAX_TOOLS: usize = 1024;
/// The model's own output ceiling, and the most a buyer may ask for.
pub(super) const MAX_OUTPUT: u64 = 131_072;
/// Tokens a Client may add around the buyer's text: its instructions,
/// tool framing and compatibility items.
const INPUT_MARGIN: u64 = 32_768;

#[derive(Debug)]
pub(super) struct Request {
    pub api: super::Api,
    pub doc: Value,
    pub model: String,
    pub stream: bool,
    /// The conversation key sent in the body, if any.
    pub session: Option<String>,
    /// Hosted tools left out of `doc`.
    pub removed: Vec<String>,
    pub bounds: super::billing::Bounds,
    /// No first byte is expected soon.
    pub slow: bool,
}

fn unsupported(what: &str) -> AppError {
    AppError::coded_bad_request(
        "token_market_unsupported",
        format!(
            "Token Market does not support {what}. Send text and tools you run yourself, without media or stored resources"
        ),
        json!({}),
    )
}

/// Run by the provider under the seller's account, often with extra fees.
fn hosted(kind: &str) -> bool {
    kind.starts_with("web_search")
        || kind.starts_with("image_gen")
        || kind.starts_with("computer")
        || matches!(kind, "file_search" | "code_interpreter" | "mcp")
}

/// Returns false for a hosted tool, which is dropped rather than refused:
/// Codex declares web search by default even when nothing needs it.
fn tool(v: &mut Value, nested: bool, removed: &mut Vec<String>) -> Result<bool> {
    let kind = v["type"].as_str().unwrap_or_default().to_owned();
    let named = v["name"].as_str().is_some_and(|s| !s.is_empty());
    // Codex runs these through the account's image quota.
    if kind == "namespace" && v["name"] == "image_gen"
        || kind == "function" && v["name"] == "image_gen.imagegen"
    {
        if !removed.iter().any(|r| r == "image_gen") {
            removed.push("image_gen".into())
        }
        return Ok(false);
    }
    let known = match kind.as_str() {
        "function" => named || v["function"].is_object(),
        "custom" => named,
        "local_shell" => !nested,
        "tool_search" => !nested && v["execution"] == "client",
        "namespace" if !nested && named => {
            tools(&mut v["tools"], true, removed)?;
            true
        }
        _ => false,
    };
    if !known && hosted(&kind) {
        if !removed.contains(&kind) {
            removed.push(kind)
        }
        return Ok(false);
    }
    if !known {
        return Err(unsupported(&format!("the tool type `{kind}`")));
    }
    Ok(true)
}

fn tools(v: &mut Value, nested: bool, removed: &mut Vec<String>) -> Result<()> {
    let list = v
        .as_array_mut()
        .filter(|a| a.len() <= MAX_TOOLS)
        .ok_or_else(|| unsupported("this tool list"))?;
    let mut kept = Vec::with_capacity(list.len());
    for mut item in std::mem::take(list) {
        if tool(&mut item, nested, removed)? {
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

fn text_parts(v: &Value) -> bool {
    v.is_string()
        || v.as_array().is_some_and(|a| {
            a.iter().all(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("input_text" | "output_text" | "text" | "refusal")
                ) && (p["text"].is_string() || p["refusal"].is_string())
            })
        })
}

/// Returns false for items that only record a hosted call.
fn item(v: &mut Value, removed: &mut Vec<String>) -> Result<bool> {
    let kind = v
        .get("type")
        .map_or(Some("message"), Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if kind.strip_suffix("_call").is_some_and(hosted) {
        return Ok(false);
    }
    if kind == "additional_tools" {
        tools(&mut v["tools"], false, removed)?;
    }
    let body = if kind == "message" {
        "content"
    } else {
        "output"
    };
    let textual = match kind.as_str() {
        "message" => {
            matches!(
                v["role"].as_str(),
                Some("system" | "developer" | "user" | "assistant")
            ) && !v["content"].is_null()
        }
        _ => true,
    } && (v.get(body).is_none() || text_parts(&v[body]));
    if !textual {
        return Err(unsupported("images, files or other non-text content"));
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
            tools(
                object.get_mut("tools").unwrap_or(&mut json!([])),
                false,
                removed,
            )?;
            keep(object, &["call_id", "tools", "execution", "status"])
        }
        // Names this request's own tool list, not a stored record.
        "additional_tools" => keep(object, &["id", "role", "tools"]),
        _ => return Err(unsupported(&format!("the input item `{kind}`"))),
    }
    Ok(true)
}

/// Quarter tokens of everything the model reads. Encrypted reasoning is
/// opaque to us, so it raises the cap through the body size only.
fn weigh_all(v: &Value) -> u64 {
    match v {
        Value::String(s) => weigh(s),
        Value::Array(a) => a.iter().map(weigh_all).sum(),
        Value::Object(o) => o
            .iter()
            .filter(|(k, _)| *k != "encrypted_content")
            .map(|(k, v)| weigh(k) + weigh_all(v))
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

pub(super) fn parse(body: &[u8]) -> Result<Request> {
    let mut doc: Value =
        serde_json::from_slice(body).map_err(|_| invalid("invalid Responses JSON"))?;
    let m = doc
        .as_object_mut()
        .ok_or_else(|| invalid("invalid Responses JSON"))?;
    // Codex attaches installation and workspace identifiers here.
    m.remove("client_metadata");
    let session = m
        .remove("prompt_cache_key")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 200)
                .map(str::to_owned)
                .ok_or_else(|| invalid("invalid prompt_cache_key"))
        })
        .transpose()?;
    let unit = |v: &Value, max: f64| v.as_f64().is_some_and(|t| (0.0..=max).contains(&t));
    for (key, v) in m.iter() {
        let ok = match key.as_str() {
            "model" | "input" | "tools" => true,
            "instructions" => v.is_string(),
            "stream" | "parallel_tool_calls" => v.is_boolean(),
            "store" => v == false,
            "temperature" => unit(v, 2.0),
            "top_p" => unit(v, 1.0),
            "service_tier" => matches!(v.as_str(), Some("auto" | "default" | "standard")),
            "max_output_tokens" => v.as_u64().is_some_and(|n| (1..=MAX_OUTPUT).contains(&n)),
            "tool_choice" => choice(v),
            "include" => v
                .as_array()
                .is_some_and(|a| a.iter().all(|x| x == "reasoning.encrypted_content")),
            "reasoning" => v.as_object().is_some_and(|o| {
                o.iter().all(|(k, v)| {
                    matches!(k.as_str(), "effort" | "summary" | "context")
                        && (v.is_string() || v.is_null())
                })
            }),
            "text" => v.as_object().is_some_and(|o| {
                o.iter().all(|(k, v)| match k.as_str() {
                    "verbosity" => v.is_string() || v.is_null(),
                    "format" => v == &json!({"type":"text"}),
                    _ => false,
                })
            }),
            _ => false,
        };
        if !ok {
            return Err(unsupported(&format!("this `{key}` value")));
        }
    }
    let model = m
        .get("model")
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty() && x.len() <= 200)
        .map(str::to_owned)
        .ok_or_else(|| invalid("a model ID is required"))?;
    let mut removed = Vec::new();
    if let Some(v) = m.get_mut("tools") {
        tools(v, false, &mut removed)?;
        if v.as_array().is_some_and(Vec::is_empty) {
            m.remove("tools");
            if m.get("tool_choice")
                .is_some_and(|v| v != "auto" && v != "none")
            {
                return Err(unsupported("a required tool that is not available"));
            }
            m.remove("tool_choice");
            m.remove("parallel_tool_calls");
        }
    }
    match m.get_mut("input") {
        Some(Value::String(s)) if !s.trim().is_empty() => {}
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= MAX_ITEMS => {
            for mut v in std::mem::take(a) {
                if item(&mut v, &mut removed)? {
                    a.push(v)
                }
            }
            if a.is_empty() {
                return Err(unsupported("an empty conversation"));
            }
        }
        _ => return Err(invalid("input must be text or a list of messages")),
    }
    let stream = m.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let limit = m.get("max_output_tokens").and_then(Value::as_u64);
    m.insert("store".into(), json!(false));
    m.remove("service_tier");
    let effort = m
        .get("reasoning")
        .and_then(|r| r["effort"].as_str())
        .unwrap_or_default();
    let slow = !stream || !matches!(effort, "none" | "minimal" | "low" | "medium" | "");
    let estimate = weigh_all(&doc).div_ceil(4);
    let input_cap = (body.len() as u64 + INPUT_MARGIN).max(estimate);
    Ok(Request {
        api: super::Api::Responses,
        model,
        stream,
        session,
        removed,
        slow,
        bounds: super::billing::Bounds {
            input_estimate: estimate,
            input_cap,
            // Clients raise tiny limits to the upstream minimum of 16.
            output_cap: limit.map_or(MAX_OUTPUT, |n| n.max(16) + n / 10 + 64),
        },
        doc,
    })
}

impl Request {
    pub fn input(&self) -> &[Value] {
        self.doc["input"].as_array().map_or(&[], Vec::as_slice)
    }
    #[cfg(test)]
    pub fn items(&self) -> usize {
        self.doc["input"].as_array().map_or(0, Vec::len)
    }
    /// Encrypted reasoning only opens for the account that wrote it. Leave
    /// out what earlier accounts wrote, or the new one rejects the request.
    pub fn for_account(&self, foreign_items: usize) -> Value {
        let mut doc = self.doc.clone();
        if let Some(input) = doc.get_mut("input").and_then(Value::as_array_mut) {
            let mut i = 0;
            input.retain(|v| {
                i += 1;
                i > foreign_items || v["type"] != "reasoning"
            });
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
    fn stored_resources_and_media_are_refused() {
        for (field, value) in [
            ("previous_response_id", json!("resp_1")),
            ("conversation", json!("c")),
            ("include", json!(["web_search_call.results"])),
            ("background", json!(true)),
            ("user", json!("u")),
            ("metadata", json!({})),
            ("store", json!(true)),
            ("service_tier", json!("priority")),
            ("max_output_tokens", json!(MAX_OUTPUT + 1)),
            ("tools", json!("x")),
            ("tools", json!([{"type":"unknown","name":"x"}])),
            ("tool_choice", json!({"type":"web_search"})),
        ] {
            let mut v = json!({"model":"m","input":"test"});
            v[field] = value;
            assert!(read(v).is_err(), "{field}");
        }
        for input in [
            json!([]),
            json!([{"role":"user","content":[{"type":"input_image","image_url":"url"}]}]),
            json!([{"type":"item_reference","id":"msg_1"}]),
            json!([{"type":"function_call_output","call_id":"1","output":[{"type":"input_image"}]}]),
        ] {
            assert!(read(json!({"model":"m","input":input})).is_err(), "{input}");
        }
        let r = read(json!({"model":"m","input":[{"role":"user","content":"hey"}]})).unwrap();
        assert_eq!(r.doc["store"], false);
        assert!(!r.stream && r.slow);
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
