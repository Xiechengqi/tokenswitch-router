//! Gemini generateContent, as Gemini CLI and the SDKs send it.
use super::*;

const FIELDS: &[&str] = &[
    "contents",
    "systemInstruction",
    "generationConfig",
    "safetySettings",
    "tools",
    "toolConfig",
];
const REFUSED: &[(&str, &str)] = &[("cachedContent", "cached content")];
/// Documented value for a call whose signature is not available.
const UNSIGNED: &str = "skip_thought_signature_validator";
const OMITTED: &str = "[omitted]";

/// The API reads both spellings. Everything after this reads one.
fn camel(v: &mut Value) {
    let Some(o) = v.as_object_mut() else { return };
    if !o.keys().any(|k| k.contains('_')) {
        return;
    }
    for (key, v) in std::mem::take(o) {
        let mut name = String::with_capacity(key.len());
        let mut up = false;
        for c in key.chars() {
            if c == '_' && !name.is_empty() {
                up = true
            } else if std::mem::take(&mut up) {
                name.extend(c.to_uppercase())
            } else {
                name.push(c)
            }
        }
        o.insert(name, v);
    }
}

pub(super) fn read(
    doc: &mut Value,
    r: &mut Reader,
    (model, stream): (String, bool),
) -> Result<Head> {
    camel(doc);
    let m = doc
        .as_object_mut()
        .ok_or_else(|| invalid("invalid Gemini JSON"))?;
    r.fields(m, FIELDS, REFUSED, &["model", "store", "labels"])?;
    let mut limit = None;
    let mut slow = !stream;
    if let Some(v) = m.get_mut("generationConfig") {
        camel(v);
        let config = v
            .as_object_mut()
            .ok_or_else(|| invalid("invalid `generationConfig`"))?;
        if config
            .get("candidateCount")
            .is_some_and(|n| !n.is_null() && n != 1)
        {
            return Err(unsupported("more than one answer (`candidateCount`)"));
        }
        let text = |v: &Value| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("text"));
        if let Some(Value::Array(kinds)) = config.get("responseModalities")
            && !kinds.iter().all(text)
        {
            return Err(unsupported("image or audio output"));
        }
        config.retain(|k, v| {
            if v.is_null() {
                return false;
            }
            let keep = matches!(
                k.as_str(),
                "temperature"
                    | "topP"
                    | "topK"
                    | "seed"
                    | "maxOutputTokens"
                    | "stopSequences"
                    | "presencePenalty"
                    | "frequencyPenalty"
                    | "responseMimeType"
                    | "responseSchema"
                    | "responseJsonSchema"
                    | "_responseJsonSchema"
                    | "thinkingConfig"
                    | "mediaResolution"
            );
            if !keep && !matches!(k.as_str(), "candidateCount" | "responseModalities") {
                r.dropped(k)
            }
            keep
        });
        for key in ["temperature", "topP", "topK", "seed"] {
            check(config, key, Value::is_number)?;
        }
        limit = super::limit(config, &["maxOutputTokens"])?;
        if let Some(v) = config.get_mut("thinkingConfig") {
            camel(v);
            if let Some(o) = v.as_object_mut() {
                o.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "includeThoughts" | "thinkingBudget" | "thinkingLevel"
                    )
                });
            }
            slow |= v["thinkingLevel"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("high"))
                || v["thinkingBudget"].as_i64().is_some_and(|n| n > 8_192);
        }
    }
    if let Some(v) = m.get_mut("systemInstruction") {
        if v.is_string() {
            *v = json!({"parts":[{"text":v}]})
        }
        turn(v, r)?;
        if v["parts"]
            .as_array()
            .is_some_and(|a| a.iter().any(|p| !p["text"].is_string()))
        {
            return Err(unsupported("a system prompt that is not text"));
        }
    }
    let turns = list(
        m.entry("contents").or_insert(Value::Null),
        "contents",
        MAX_ITEMS,
    )?;
    if turns.is_empty() {
        return Err(invalid("`contents` must not be empty"));
    }
    for v in turns {
        turn(v, r)?
    }
    if let Some(v) = m.get_mut("tools") {
        tools(v, r)?
    }
    if let Some(v) = m.get_mut("toolConfig") {
        camel(v);
        if let Some(o) = v.as_object_mut() {
            o.retain(|k, _| k == "functionCallingConfig");
        }
    }
    if m.get("tools")
        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
    {
        if r.web_search
            && m.get("toolConfig")
                .is_none_or(|v| v["functionCallingConfig"]["mode"] != "NONE")
        {
            return Err(search_unavailable());
        }
        m.remove("tools");
        m.remove("toolConfig");
    }
    Ok(Head {
        model,
        stream,
        session: None,
        limit,
        slow,
    })
}

fn tools(v: &mut Value, r: &mut Reader) -> Result<()> {
    let list = list(v, "tools", MAX_TOOLS)?;
    for mut group in std::mem::take(list) {
        camel(&mut group);
        let Some(o) = group.as_object_mut() else {
            return Err(invalid("a tool must be an object"));
        };
        // Everything else runs in the provider's account.
        for kind in o.keys().filter(|k| *k != "functionDeclarations") {
            if o[kind].is_object() {
                r.hosted(kind)
            }
        }
        let Some(mut functions) = o.remove("functionDeclarations") else {
            continue;
        };
        for f in super::list(&mut functions, "functionDeclarations", MAX_TOOLS)? {
            camel(f);
            if !named(f) {
                return Err(invalid("a function needs a name"));
            }
            if let Some(o) = f.as_object_mut() {
                o.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "name"
                            | "description"
                            | "parameters"
                            | "parametersJsonSchema"
                            | "response"
                            | "responseJsonSchema"
                    )
                })
            }
        }
        if functions.as_array().is_some_and(|a| !a.is_empty()) {
            list.push(json!({"functionDeclarations":functions}))
        }
    }
    Ok(())
}

fn turn(v: &mut Value, r: &mut Reader) -> Result<()> {
    if !matches!(
        v["role"].as_str(),
        Some("user" | "model" | "system" | "function") | None
    ) {
        return Err(invalid("a turn needs a known role"));
    }
    let files = !matches!(v["role"].as_str(), Some("model" | "system"));
    let o = v
        .as_object_mut()
        .ok_or_else(|| invalid("a turn must be an object"))?;
    o.retain(|k, v| !v.is_null() && matches!(k.as_str(), "role" | "parts"));
    parts(o.get_mut("parts").unwrap_or(&mut Value::Null), r, files)
}

fn parts(v: &mut Value, r: &mut Reader, files: bool) -> Result<()> {
    let list = list(v, "parts", MAX_ITEMS)?;
    let empty = list.is_empty();
    for mut part in std::mem::take(list) {
        camel(&mut part);
        let Some(o) = part.as_object_mut() else {
            return Err(invalid("a part must be an object"));
        };
        o.retain(|_, v| !v.is_null());
        // What the provider ran itself, and what only it can read.
        if o.contains_key("executableCode") || o.contains_key("codeExecutionResult") {
            continue;
        }
        if o.contains_key("fileData") {
            return Err(unsupported("file links or file IDs"));
        }
        if let Some(v) = o.get_mut("inlineData") {
            if inline(v, r, files)? {
                o.retain(|k, _| k == "inlineData");
            }
        }
        if let Some(call) = o.get_mut("functionCall") {
            only(call, &["id", "name", "args"])?
        }
        if let Some(reply) = o.get_mut("functionResponse") {
            only(reply, &["id", "name", "response", "parts"])?;
            if let Some(v) = reply.get_mut("parts") {
                for part in super::list(v, "parts", MAX_ITEMS)? {
                    camel(part);
                    if part.get("fileData").is_some() {
                        return Err(unsupported("file links or file IDs in a tool result"));
                    }
                    let data = part
                        .get_mut("inlineData")
                        .ok_or_else(|| unsupported("this content in a tool result"))?;
                    if inline(data, r, true)? {
                        part.as_object_mut()
                            .unwrap()
                            .retain(|k, _| k == "inlineData");
                    }
                }
            }
        }
        o.retain(|k, _| {
            matches!(
                k.as_str(),
                "text"
                    | "inlineData"
                    | "functionCall"
                    | "functionResponse"
                    | "thought"
                    | "thoughtSignature"
            )
        });
        if o.is_empty() {
            return Err(invalid("a part has no content"));
        }
        list.push(part)
    }
    if list.is_empty() {
        if empty {
            return Err(invalid("a turn needs `parts`"));
        }
        list.push(json!({"text":OMITTED}))
    }
    Ok(())
}

fn only(v: &mut Value, keys: &[&str]) -> Result<()> {
    if !named(v) {
        return Err(invalid("a function call needs a name"));
    }
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| keys.contains(&k.as_str()))
    }
    Ok(())
}

fn inline(v: &mut Value, r: &mut Reader, files: bool) -> Result<bool> {
    camel(v);
    if files && v["mimeType"] == "application/pdf" {
        r.gemini_file(v)?;
        return Ok(true);
    }
    r.image(
        v["mimeType"].as_str().unwrap_or_default(),
        v["data"].as_str().unwrap_or_default(),
    )?;
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| matches!(k.as_str(), "mimeType" | "data"))
    }
    Ok(false)
}

/// Signatures belong to the account that made them. A call still needs one.
pub(super) fn unseal(doc: &mut Value, foreign: usize) {
    let turns = doc["contents"].as_array_mut();
    for turn in turns.into_iter().flatten().take(foreign) {
        for part in turn["parts"].as_array_mut().into_iter().flatten() {
            let call = part.get("functionCall").is_some();
            let Some(o) = part.as_object_mut() else {
                continue;
            };
            if o.remove("thoughtSignature").is_some() && call {
                o.insert("thoughtSignature".into(), json!(UNSIGNED));
            }
            if o.is_empty() {
                o.insert("text".into(), json!(""));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(v: Value) -> Result<Request> {
        Endpoint::from_uri("/v1beta/models/m:streamGenerateContent", Some("alt=sse"))?
            .parse(v.to_string().as_bytes())
    }

    #[test]
    fn a_gemini_cli_turn_is_read_in_either_spelling() {
        let r = read(json!({
            "system_instruction":{"role":"user","parts":[{"text":"be brief"}]},
            "generationConfig":{"temperature":1,"top_p":0.95,"maxOutputTokens":100,
                "thinkingConfig":{"includeThoughts":true,"thinkingLevel":"HIGH"},"responseLogprobs":true},
            "safetySettings":[{"category":"c","threshold":"OFF"}],
            "toolConfig":{"functionCallingConfig":{"mode":"AUTO"},"retrievalConfig":{}},
            "tools":[{"function_declarations":[{"name":"look","parametersJsonSchema":{"a_b":1}}]},{"googleSearch":{}}],
            "contents":[
                {"role":"user","parts":[{"text":"hi"},{"inline_data":{"mime_type":"image/png","data":"AAAA"}}]},
                {"role":"model","parts":[{"thought":true,"text":"hm"},
                    {"functionCall":{"id":"1","name":"look","args":{"x_y":1}},"thoughtSignature":"sealed"}]},
                {"role":"user","parts":[{"functionResponse":{"id":"1","name":"look","response":{"output":"ok"}}}]}]
        }))
        .unwrap();
        assert!(r.stream && r.slow);
        assert_eq!(r.removed, ["googleSearch"]);
        assert_eq!(r.dropped, ["responseLogprobs"]);
        assert_eq!(r.bounds.output_cap, 174);
        let text = r.doc.to_string();
        // The buyer's own schema and arguments keep their spelling.
        for kept in [
            "a_b",
            "x_y",
            "systemInstruction",
            "topP",
            "inlineData",
            "sealed",
            "OFF",
        ] {
            assert!(text.contains(kept), "{kept}");
        }
        assert!(!text.contains("retrievalConfig"));
        let moved = r.for_account(usize::MAX);
        assert_eq!(
            moved["contents"][1]["parts"][1]["thoughtSignature"],
            UNSIGNED
        );
        assert_eq!(r.for_account(1), r.doc);
    }

    #[test]
    fn what_cannot_be_served_is_refused_by_name() {
        for (field, value, name) in [
            ("cachedContent", json!("cachedContents/x"), "cached content"),
            (
                "generationConfig",
                json!({"responseModalities":["IMAGE"]}),
                "output",
            ),
            (
                "generationConfig",
                json!({"candidateCount":2}),
                "candidateCount",
            ),
            (
                "contents",
                json!([{"parts":[{"fileData":{"fileUri":"x"}}]}]),
                "file links",
            ),
            (
                "contents",
                json!([{"parts":[{"inlineData":{"mimeType":"application/pdf","data":"AA"}}]}]),
                "media type",
            ),
            (
                "contents",
                json!([{"parts":[{"functionResponse":{"name":"f","response":{},"parts":[{"fileData":{}}]}}]}]),
                "tool result",
            ),
        ] {
            let mut v = json!({"contents":[{"parts":[{"text":"x"}]}]});
            v[field] = value;
            let e = read(v).unwrap_err().to_string();
            assert!(e.contains(name), "{field}: {e}");
        }
    }
}
