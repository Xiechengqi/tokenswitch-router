//! Anthropic Messages, as Claude Code and the SDKs send it.
use super::*;

const FIELDS: &[&str] = &[
    "model",
    "messages",
    "system",
    "stream",
    "max_tokens",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "thinking",
    "output_config",
    "tools",
    "tool_choice",
];
const REFUSED: &[(&str, &str)] = &[
    ("mcp_servers", "MCP servers run by the provider"),
    ("container", "containers run by the provider"),
];
/// Stands in for content that only the provider could have used.
const OMITTED: &str = "[omitted]";

pub(super) fn read(m: &mut Map<String, Value>, r: &mut Reader) -> Result<Head> {
    if search::paused(m) {
        return Err(AppError::coded_bad_request(
            "token_market_search_paused",
            "The last search is unfinished. Resend the full question.",
            json!({}),
        ));
    }
    r.search = search::Tool::read(m, Api::Messages)?;
    let session = m
        .get("metadata")
        .and_then(|v| v["user_id"].as_str())
        .and_then(session_of);
    // The older name of the same option.
    if let Some(format) = m.remove("output_format").filter(|v| !v.is_null())
        && m.get("output_config").is_none_or(Value::is_null)
    {
        m.insert("output_config".into(), json!({"format":format}));
    }
    // Clearing old thinking or tool results only saves input.
    r.fields(m, FIELDS, REFUSED, &["metadata"])?;
    for key in ["temperature", "top_p", "top_k"] {
        check(m, key, Value::is_number)?;
    }
    check(m, "stop_sequences", Value::is_array)?;
    if let Some(v) = m.get_mut("thinking") {
        let kind = v["type"].as_str().unwrap_or_default();
        if !matches!(kind, "enabled" | "adaptive" | "disabled") {
            return Err(invalid("invalid `thinking`"));
        }
        trim(v, &["budget_tokens", "display"]);
    }
    if let Some(v) = m.get_mut("output_config") {
        trim(v, &["effort", "format"]);
    }
    if let Some(v) = m.get_mut("system") {
        blocks(v, r, Place::System, &mut Vec::new())?
    }
    let mut added = Vec::new();
    for v in list(
        m.entry("messages").or_insert(Value::Null),
        "messages",
        MAX_ITEMS,
    )? {
        message(v, r, &mut added)?
    }
    if m["messages"].as_array().is_some_and(Vec::is_empty) {
        return Err(invalid("`messages` must not be empty"));
    }
    // A tool introduced mid-conversation is an ordinary tool from the start.
    if !added.is_empty() {
        let tools = m.entry("tools").or_insert_with(|| json!([]));
        let tools = list(tools, "tools", MAX_TOOLS)?;
        for tool in added {
            if !tools.iter().any(|t| t["name"] == tool["name"]) {
                tools.push(tool)
            }
        }
    }
    if let Some(v) = m.get_mut("tools") {
        tools(v, r)?
    }
    r.check_search(m)?;
    if let Some(v) = m.get_mut("tool_choice") {
        if !matches!(v["type"].as_str(), Some("auto" | "any" | "none" | "tool")) {
            return Err(unsupported("this `tool_choice`"));
        }
        trim(v, &["name", "disable_parallel_tool_use"])
    }
    without_tools(m, r, |v| matches!(v["type"].as_str(), Some("any" | "tool")))?;
    let limit = limit(m, &["max_tokens"])?;
    if limit.is_none() {
        return Err(invalid("`max_tokens` is required"));
    }
    Ok(Head {
        model: model(m)?,
        stream: streams(m)?,
        session,
        limit,
        slow: true,
    })
}

/// Claude Code names its conversation inside the user ID, as JSON or as
/// `user_…_session_…`. The ID itself identifies a person and is not used.
fn session_of(user: &str) -> Option<String> {
    let id = serde_json::from_str::<Value>(user)
        .ok()
        .and_then(|v| v["session_id"].as_str().map(str::to_owned))
        .or_else(|| Some(user.rsplit_once("_session_")?.1.to_owned()))?;
    (!id.is_empty() && id.len() <= 200).then_some(id)
}

pub(super) fn trim(v: &mut Value, keys: &[&str]) {
    if let Some(o) = v.as_object_mut() {
        keep(o, keys);
        if let Some(c) = o.get_mut("cache_control") {
            if c["type"] == "ephemeral" {
                trim(c, &["ttl"])
            } else {
                o.remove("cache_control");
            }
        }
    }
}

fn tools(v: &mut Value, r: &mut Reader) -> Result<()> {
    let list = list(v, "tools", MAX_TOOLS)?;
    for mut tool in std::mem::take(list) {
        let kind = tool["type"].as_str().unwrap_or("custom").to_owned();
        if hosted(&kind) {
            r.hosted(&kind);
            continue;
        }
        if kind != "custom" {
            return Err(unsupported(&format!("the tool type `{kind}`")));
        }
        if !named(&tool) || !tool["input_schema"].is_object() {
            return Err(invalid("a tool needs a name and an `input_schema`"));
        }
        // Deferred loading needs a hosted search. Every tool is loaded.
        trim(
            &mut tool,
            &[
                "name",
                "description",
                "input_schema",
                "strict",
                "cache_control",
            ],
        );
        list.push(tool)
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    System,
    User,
    Turn,
    Result,
}

fn message(v: &mut Value, r: &mut Reader, added: &mut Vec<Value>) -> Result<()> {
    let role = v["role"].as_str().unwrap_or_default().to_owned();
    if !matches!(role.as_str(), "user" | "assistant" | "system") || v["content"].is_null() {
        return Err(invalid("a message needs a known role and content"));
    }
    let place = if role == "user" {
        Place::User
    } else {
        Place::Turn
    };
    blocks(&mut v["content"], r, place, added)?;
    trim(v, &["role", "content"]);
    if role == "system" {
        // Few suppliers take a system turn here. All of them take this.
        v["role"] = json!("user");
        let wrap = |s: &str| json!(format!("<system-reminder>\n{s}\n</system-reminder>"));
        match &mut v["content"] {
            Value::Array(a) => {
                for block in a {
                    if let Some(s) = block["text"].as_str() {
                        block["text"] = wrap(s)
                    }
                }
            }
            text => *text = wrap(text.as_str().unwrap_or_default()),
        }
    }
    Ok(())
}

pub(super) fn document_parts(v: &mut Value, r: &mut Reader) -> Result<()> {
    blocks(v, r, Place::Result, &mut Vec::new())
}

/// The content of a message, of a tool result, or of the system prompt.
fn blocks(v: &mut Value, r: &mut Reader, place: Place, added: &mut Vec<Value>) -> Result<()> {
    if v.is_string() || (place == Place::Result && v.is_null()) {
        return Ok(());
    }
    let list = list(v, "content", MAX_ITEMS)?;
    let empty = list.is_empty();
    for mut block in std::mem::take(list) {
        let kind = block["type"].as_str().unwrap_or_default().to_owned();
        match kind.as_str() {
            "text" if block["text"].is_string() => trim(&mut block, &["text", "cache_control"]),
            "text" => return Err(invalid("a text block has no text")),
            _ if place == Place::System => {
                return Err(unsupported("a system prompt that is not text"));
            }
            "document" if matches!(place, Place::User | Place::Result) => {
                r.document(block, list)?;
                continue;
            }
            "image" => {
                let source = &mut block["source"];
                if source["type"] != "base64" {
                    return Err(unsupported("image links or file IDs"));
                }
                r.image(
                    source["media_type"].as_str().unwrap_or_default(),
                    source["data"].as_str().unwrap_or_default(),
                )?;
                trim(source, &["media_type", "data"]);
                trim(&mut block, &["source", "cache_control"])
            }
            // The tool itself is always loaded, see `tools`.
            "tool_reference" => {
                let name = block["tool_name"].as_str().unwrap_or_default();
                block = json!({"type":"text","text":format!("Tool `{name}` is available.")})
            }
            _ if place == Place::Result => {
                return Err(unsupported(&format!("`{kind}` in a tool result")));
            }
            "tool_use" => {
                if !named(&block) || !block["input"].is_object() {
                    return Err(invalid("a tool call needs a name and an input"));
                }
                trim(&mut block, &["id", "name", "input", "cache_control"])
            }
            "tool_result" => {
                if let Some(v) = block.get_mut("content") {
                    blocks(v, r, Place::Result, added)?
                }
                trim(
                    &mut block,
                    &["tool_use_id", "content", "is_error", "cache_control"],
                )
            }
            "thinking" => trim(&mut block, &["thinking", "signature"]),
            "redacted_thinking" => trim(&mut block, &["data"]),
            "tool_addition" => {
                if block["tool"]["type"] == "tool_definition" {
                    added.push(block["tool"]["definition"].take())
                }
                continue;
            }
            "tool_removal" => continue,
            // Only the provider could run these, and only it reads them.
            "server_tool_use" | "mcp_tool_use" => continue,
            _ if kind.ends_with("_tool_result") => continue,
            _ => return Err(unsupported(&format!("the content type `{kind}`"))),
        }
        list.push(block)
    }
    if list.len() > MAX_ITEMS {
        return Err(invalid("too many content blocks"));
    }
    if list.is_empty() && !empty {
        list.push(json!({"type":"text","text":OMITTED}))
    }
    Ok(())
}

fn sealed(v: &Value) -> bool {
    matches!(v["type"].as_str(), Some("thinking" | "redacted_thinking"))
}

/// Drop thinking signed for another account from the first turns. With a
/// fixed thinking budget the tool loop in progress must keep its own.
pub(super) fn unseal(doc: &mut Value, foreign: usize) {
    let manual = doc["thinking"]["type"] == "enabled";
    let Some(turns) = doc["messages"].as_array_mut() else {
        return;
    };
    let result = |v: &Value| {
        v["role"] == "assistant"
            || v["content"]
                .as_array()
                .is_some_and(|a| a.iter().any(|b| b["type"] == "tool_result"))
    };
    let current = if manual {
        turns.iter().rposition(|v| !result(v)).unwrap_or(0)
    } else {
        turns.len()
    };
    let mut i = 0;
    turns.retain_mut(|v| {
        i += 1;
        if i > foreign || i > current + 1 && manual {
            return true;
        }
        let Some(blocks) = v["content"].as_array_mut() else {
            return true;
        };
        let before = blocks.len();
        blocks.retain(|b| !sealed(b));
        // A turn that was only thinking says nothing without it.
        blocks.len() == before || !blocks.is_empty()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(v: Value) -> Result<Request> {
        Endpoint::from_uri("/messages", Some("beta=true"))?.parse(v.to_string().as_bytes())
    }

    /// The shape Claude Code sends, tool loop and images included.
    fn claude_code() -> Value {
        json!({
            "model":"m","max_tokens":32000,"stream":true,
            "metadata":{"user_id":"{\"device_id\":\"dev\",\"account_uuid\":\"acc\",\"session_id\":\"s-1\"}"},
            "thinking":{"type":"adaptive","display":"omitted"},
            "context_management":{"edits":[{"type":"clear_thinking_20251015","keep":"all"}]},
            "output_config":{"effort":"high","task_budget":{"total":1}},
            "system":[{"type":"text","text":"You are Claude Code","cache_control":{"type":"ephemeral","ttl":"1h","scope":"global"}}],
            "tools":[
                {"name":"Bash","description":"run","input_schema":{"type":"object"},"eager_input_streaming":true},
                {"name":"Deferred","input_schema":{"type":"object"},"defer_loading":true},
                {"type":"web_search_20250305","name":"web_search","max_uses":8}],
            "messages":[
                {"role":"user","content":[{"type":"text","text":"look"},
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}]},
                {"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"sealed-one"},
                    {"type":"tool_use","id":"t1","name":"Bash","input":{},"caller":{"type":"direct"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[
                    {"type":"tool_reference","tool_name":"Deferred"},
                    {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"AAAA"}}],
                    "cache_control":{"type":"ephemeral"}}]},
                {"role":"system","content":[{"type":"text","text":"stay brief"},
                    {"type":"tool_addition","tool":{"type":"tool_definition","definition":{"name":"New","input_schema":{"type":"object"}}}}]},
                {"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"sealed-two"},
                    {"type":"server_tool_use","id":"x","name":"web_search","input":{}}]},
                {"role":"user","content":"go on"}]
        })
    }

    #[test]
    fn a_claude_code_turn_is_read_and_private_or_optional_parts_stay_here() {
        let r = read(claude_code()).unwrap();
        assert_eq!(r.session.as_deref(), Some("s-1"));
        assert_eq!(r.removed, ["web_search_20250305"]);
        assert_eq!(r.dropped, ["context_management"]);
        assert_eq!(r.doc["output_config"], json!({"effort":"high"}));
        assert_eq!(r.doc["thinking"]["display"], "omitted");
        assert_eq!(
            r.doc["system"][0]["cache_control"],
            json!({"type":"ephemeral","ttl":"1h"})
        );
        let names: Vec<_> = r.doc["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Bash", "Deferred", "New"]);
        assert_eq!(r.doc["messages"][3]["role"], "user");
        let text = r.doc.to_string();
        for private in [
            "dev",
            "acc\"",
            "caller",
            "defer_loading",
            "eager",
            "scope",
            "server_tool_use",
            "tool_reference",
        ] {
            assert!(!text.contains(private), "{private}");
        }
        // Two images, and a little text.
        assert!((3_200..3_500).contains(&r.bounds.input_estimate));
    }

    #[test]
    fn a_moved_cache_mark_is_the_same_conversation() {
        let one = read(claude_code()).unwrap();
        let mut v = claude_code();
        v["messages"][2]["content"][0]
            .as_object_mut()
            .unwrap()
            .remove("cache_control");
        v["messages"][0]["content"][1]["cache_control"] = json!({"type":"ephemeral"});
        assert_eq!(one.marks(), read(v).unwrap().marks());
        let mut v = claude_code();
        v["messages"][0]["content"][0]["text"] = json!("other");
        assert_ne!(one.marks()[0], read(v).unwrap().marks()[0]);
    }

    #[test]
    fn another_account_gets_no_signature_it_cannot_open() {
        let r = read(claude_code()).unwrap();
        let has = |v: &Value, s: &str| v.to_string().contains(s);
        let doc = r.for_account(0);
        assert!(has(&doc, "sealed-one") && has(&doc, "sealed-two"));
        let doc = r.for_account(2);
        assert!(!has(&doc, "sealed-one") && has(&doc, "sealed-two"));
        // The second reply was thinking and a hosted call. Nothing is left.
        let doc = r.for_account(usize::MAX);
        assert!(!has(&doc, "sealed"));
        assert_eq!(doc["messages"].as_array().unwrap().len(), 5);
        // A fixed budget needs the thinking of the loop in progress.
        let mut v = claude_code();
        v["thinking"] = json!({"type":"enabled","budget_tokens":2048});
        v["messages"].as_array_mut().unwrap().truncate(3);
        assert!(has(&read(v).unwrap().for_account(usize::MAX), "sealed-one"));
    }

    #[test]
    fn what_cannot_be_served_is_refused_by_name() {
        for (field, value, name) in [
            ("mcp_servers", json!([{"url":"x"}]), "MCP"),
            ("container", json!("c"), "container"),
            (
                "tools",
                json!([{"type":"bash_20250124","name":"bash"}]),
                "bash_20250124",
            ),
            (
                "messages",
                json!([{"role":"user","content":[{"type":"document","source":{}}]}]),
                "document",
            ),
            (
                "messages",
                json!([{"role":"user","content":[{"type":"image","source":{"type":"url","url":"http://x"}}]}]),
                "image links",
            ),
            ("max_tokens", Value::Null, "max_tokens"),
            ("messages", json!([]), "messages"),
        ] {
            let mut v =
                json!({"model":"m","max_tokens":9,"messages":[{"role":"user","content":"x"}]});
            v[field] = value;
            let e = read(v).unwrap_err().to_string();
            assert!(e.contains(name), "{field}: {e}");
        }
    }
}
