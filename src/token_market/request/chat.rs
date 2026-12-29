//! OpenAI Chat Completions.
use super::*;

const FIELDS: &[&str] = &[
    "model",
    "messages",
    "stream",
    "max_completion_tokens",
    "max_tokens",
    "temperature",
    "top_p",
    "frequency_penalty",
    "presence_penalty",
    "seed",
    "stop",
    "response_format",
    "reasoning_effort",
    "verbosity",
    // How several vendors switch reasoning on or off.
    "thinking",
    "enable_thinking",
    "parallel_tool_calls",
    "tools",
    "tool_choice",
];
const REFUSED: &[(&str, &str)] = &[
    ("audio", "audio"),
    ("functions", "`functions`: use `tools`"),
    ("function_call", "`function_call`: use `tool_choice`"),
];

pub(super) fn read(m: &mut Map<String, Value>, r: &mut Reader) -> Result<Head> {
    let session = session(m.remove("prompt_cache_key"));
    if m.get("n").is_some_and(|n| !n.is_null() && n != 1) {
        return Err(unsupported("more than one answer (`n`)"));
    }
    if let Some(Value::Array(kinds)) = m.get("modalities")
        && kinds.iter().any(|k| k != "text")
    {
        return Err(unsupported("image or audio output"));
    }
    // Detect the option independently of the capped list of removed fields.
    r.web_search = m.get("web_search_options").is_some_and(Value::is_object);
    r.fields(
        m,
        FIELDS,
        REFUSED,
        &["n", "store", "metadata", "user", "stream_options"],
    )?;
    for key in [
        "temperature",
        "top_p",
        "frequency_penalty",
        "presence_penalty",
        "seed",
    ] {
        check(m, key, Value::is_number)?;
    }
    check(m, "stop", |v| v.is_string() || v.is_array())?;
    check(m, "response_format", Value::is_object)?;
    check(m, "reasoning_effort", Value::is_string)?;
    check(m, "parallel_tool_calls", Value::is_boolean)?;
    let turns = list(
        m.entry("messages").or_insert(Value::Null),
        "messages",
        MAX_ITEMS,
    )?;
    if turns.is_empty() {
        return Err(invalid("`messages` must not be empty"));
    }
    for v in turns {
        message(v, r)?
    }
    if let Some(v) = m.get_mut("tools") {
        tools(v, r)?
    }
    r.check_search(m)?;
    if let Some(v) = m.get_mut("tool_choice") {
        let known = match v {
            Value::String(s) => matches!(s.as_str(), "auto" | "none" | "required"),
            _ => v["type"] == "function" && named(&v["function"]),
        };
        if !known {
            return Err(unsupported("this `tool_choice`"));
        }
        if v.is_object() {
            *v = json!({"type":"function","function":{"name":v["function"]["name"]}})
        }
    }
    without_tools(m, r, |v| v != "auto" && v != "none")?;
    let limit = limit(m, &["max_completion_tokens", "max_tokens"])?;
    let stream = streams(m)?;
    if stream {
        m.insert("stream_options".into(), json!({"include_usage":true}));
    }
    Ok(Head {
        model: model(m)?,
        stream,
        session,
        limit,
        slow: !stream || slow_effort(m.get("reasoning_effort").and_then(Value::as_str)),
    })
}

fn tools(v: &mut Value, r: &mut Reader) -> Result<()> {
    let list = list(v, "tools", MAX_TOOLS)?;
    for mut tool in std::mem::take(list) {
        let kind = tool["type"].as_str().unwrap_or("function").to_owned();
        if hosted(&kind) {
            r.hosted(&kind);
            continue;
        }
        if kind != "function" {
            return Err(unsupported(&format!("the tool type `{kind}`")));
        }
        let mut function = tool["function"].take();
        if !named(&function) {
            return Err(invalid("a tool needs a `function` with a name"));
        }
        if let Some(o) = function.as_object_mut() {
            o.retain(|k, _| matches!(k.as_str(), "name" | "description" | "parameters" | "strict"))
        }
        list.push(json!({"type":"function","function":function}))
    }
    Ok(())
}

fn message(v: &mut Value, r: &mut Reader) -> Result<()> {
    if !matches!(
        v["role"].as_str(),
        Some("system" | "developer" | "user" | "assistant" | "tool")
    ) {
        return Err(invalid("a message needs a known role"));
    }
    let o = v
        .as_object_mut()
        .ok_or_else(|| invalid("a message must be an object"))?;
    o.retain(|k, v| {
        !v.is_null()
            && matches!(
                k.as_str(),
                "role" | "content" | "name" | "tool_calls" | "tool_call_id" | "reasoning_content"
            )
    });
    if let Some(calls) = o.get_mut("tool_calls") {
        for call in list(calls, "tool_calls", MAX_TOOLS)? {
            let f = &call["function"];
            if call.get("type").is_some_and(|t| t != "function")
                || !named(f)
                || !f["arguments"].is_string()
            {
                return Err(invalid("a tool call needs a function name and arguments"));
            }
            *call = json!({"id":call["id"],"type":"function",
                "function":{"name":f["name"],"arguments":f["arguments"]}})
        }
    }
    if !o.contains_key("content") {
        let empty = if o.contains_key("tool_calls") {
            Value::Null
        } else if o["role"] == "assistant" {
            json!("")
        } else {
            return Err(invalid("a message needs content"));
        };
        o.insert("content".into(), empty);
    }
    let files = matches!(o["role"].as_str(), Some("user" | "tool"));
    match &mut o["content"] {
        Value::Null | Value::String(_) => {}
        v => {
            for part in list(v, "content", MAX_ITEMS)? {
                *part = match part["type"].as_str().unwrap_or_default() {
                    "text" if part["text"].is_string() => {
                        json!({"type":"text","text":part["text"]})
                    }
                    "refusal" if part["refusal"].is_string() => {
                        json!({"type":"text","text":part["refusal"]})
                    }
                    "text" | "refusal" => return Err(invalid("a text part has no text")),
                    "file" if files => {
                        r.openai_file(part, true)?;
                        continue;
                    }
                    "image_url" => {
                        let mut image = part["image_url"].take();
                        if image.is_string() {
                            image = json!({"url":image})
                        }
                        r.data_url(&image["url"])?;
                        let mut kept = json!({"url":image["url"]});
                        if image["detail"].is_string() {
                            kept["detail"] = image["detail"].take()
                        }
                        json!({"type":"image_url","image_url":kept})
                    }
                    kind => return Err(unsupported(&format!("the content type `{kind}`"))),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(v: Value) -> Result<Request> {
        Endpoint::from_uri("/chat/completions", None)?.parse(v.to_string().as_bytes())
    }

    #[test]
    fn an_agent_turn_with_echoed_fields_and_an_image_is_read() {
        let r = read(json!({
            "model":"m","stream":true,"stream_options":{"include_usage":false},"n":1,"user":"u-1",
            "metadata":{"a":"b"},"logit_bias":{"1":2},"response_format":{"type":"json_object"},
            "max_tokens":10,"max_completion_tokens":20,"stop":null,"prompt_cache_key":"thread",
            "tools":[{"type":"function","function":{"name":"look","parameters":{},"extra":1}},{"type":"web_search"}],
            "tool_choice":{"type":"function","function":{"name":"look"}},
            "messages":[
                {"role":"user","content":[{"type":"text","text":"hi"},
                    {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA","detail":"low"}}]},
                {"role":"assistant","content":null,"refusal":null,"annotations":[],"reasoning_content":"why",
                    "tool_calls":[{"index":0,"id":"1","type":"function","function":{"name":"look","arguments":"{}"}}]},
                {"role":"tool","tool_call_id":"1","content":"ok"}]
        }))
        .unwrap();
        assert_eq!(r.session.as_deref(), Some("thread"));
        assert_eq!(r.removed, ["web_search"]);
        assert_eq!(r.dropped, ["logit_bias"]);
        assert_eq!(r.bounds.output_cap, 20 + 2 + 64);
        assert_eq!(r.doc["stream_options"]["include_usage"], true);
        assert_eq!(r.doc["messages"][1]["reasoning_content"], "why");
        assert_eq!(r.doc["messages"][1]["content"], Value::Null);
        let text = r.doc.to_string();
        for private in [
            "u-1",
            "annotations",
            "refusal",
            "index",
            "extra",
            "\"n\"",
            "\"max_tokens\"",
        ] {
            assert!(!text.contains(private), "{private}");
        }
        assert_eq!(r.for_account(usize::MAX), r.doc);
    }

    #[test]
    fn what_cannot_be_served_is_refused_by_name() {
        for (field, value, name) in [
            ("n", json!(2), "`n`"),
            ("modalities", json!(["text", "audio"]), "output"),
            ("functions", json!([{"name":"f"}]), "`functions`"),
            (
                "tools",
                json!([{"type":"custom","custom":{"name":"f"}}]),
                "custom",
            ),
            ("tool_choice", json!("required"), "required tool"),
            (
                "messages",
                json!([{"role":"user","content":[{"type":"file","file":{"file_id":"x"}}]}]),
                "file",
            ),
            (
                "messages",
                json!([{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://x"}}]}]),
                "image links",
            ),
        ] {
            let mut v = json!({"model":"m","messages":[{"role":"user","content":"x"}]});
            v[field] = value;
            let e = read(v).unwrap_err().to_string();
            assert!(e.contains(name), "{field}: {e}");
        }
    }
}
