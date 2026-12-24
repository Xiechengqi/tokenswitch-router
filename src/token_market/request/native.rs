//! Buyer protocols are validated in place. The only adapter, if needed,
//! is the seller's existing Client driver.
use super::*;
use crate::token_market::Api;

#[derive(Debug, Default)]
pub(in crate::token_market) struct Endpoint {
    pub api: Api,
    pub gemini: Option<(String, bool)>,
}

impl Endpoint {
    pub fn from_uri(path: &str, query: Option<&str>) -> Result<Self> {
        let (api, gemini) = match (path, query) {
            ("/responses", None) => (Api::Responses, None),
            ("/messages", None) => (Api::Messages, None),
            ("/chat/completions", None) => (Api::Chat, None),
            (s, query) if s.starts_with("/v1beta/models/") => {
                let (name, action) = s["/v1beta/models/".len()..]
                    .split_once(':')
                    .ok_or_else(|| invalid("missing Gemini operation"))?;
                let stream = match (action, query) {
                    ("generateContent", None) => false,
                    ("streamGenerateContent", Some("alt=sse")) => true,
                    _ => {
                        return Err(invalid(
                            "use generateContent or streamGenerateContent?alt=sse",
                        ));
                    }
                };
                if !gemini_model(name) {
                    return Err(invalid("invalid Gemini model ID"));
                }
                (Api::Gemini, Some((name.into(), stream)))
            }
            _ => {
                return Err(AppError::NotFound(
                    "unsupported Token Market endpoint".into(),
                ));
            }
        };
        Ok(Self { api, gemini })
    }
    pub fn parse(self, body: &[u8]) -> Result<Request> {
        if self.api == Api::Responses {
            return super::parse(body);
        }
        let mut doc: Value = serde_json::from_slice(body).map_err(|_| invalid("invalid JSON"))?;
        let err =
            || invalid("unsupported request: use one text generation or local function tools");
        let (model, stream) = if let Some(g) = self.gemini {
            g
        } else {
            (
                doc["model"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 200)
                    .ok_or_else(err)?
                    .into(),
                doc["stream"].as_bool().unwrap_or(false),
            )
        };
        let mut limit = None;
        for (k, v) in doc.as_object().ok_or_else(err)? {
            let ok = match (self.api, k.as_str()) {
                (Api::Messages | Api::Chat, "model") => v.is_string(),
                (Api::Messages | Api::Chat, "stream") => v.is_boolean(),
                (Api::Messages | Api::Chat, "max_tokens")
                | (Api::Chat, "max_completion_tokens") => {
                    if limit.is_some() {
                        return Err(err());
                    }
                    limit = v.as_u64();
                    valid_limit(limit)
                }
                (Api::Chat | Api::Messages, "temperature" | "top_p")
                | (Api::Chat, "frequency_penalty" | "presence_penalty" | "seed")
                | (Api::Messages, "top_k") => v.is_number(),
                (Api::Chat | Api::Messages, "messages") => conversation(v, self.api),
                (Api::Chat, "stop") if v.is_string() => true,
                (Api::Chat, "stop") | (Api::Messages, "stop_sequences") => {
                    v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
                }
                (Api::Chat, "store") => v == false,
                (Api::Chat, "n") => v == 1,
                (Api::Chat, "reasoning_effort") => v.is_string(),
                (Api::Chat, "parallel_tool_calls") => v.is_boolean(),
                (Api::Chat, "stream_options") => {
                    stream
                        && v.as_object().is_some_and(|o| {
                            o.keys().all(|k| k == "include_usage" && v[k].is_boolean())
                        })
                }
                (Api::Messages, "system") => text(v),
                (Api::Messages, "thinking") => {
                    (v["type"] == "disabled" && fields(v, &["type"]))
                        || (v["type"] == "enabled"
                            && fields(v, &["type", "budget_tokens"])
                            && valid_limit(v["budget_tokens"].as_u64()))
                }
                (Api::Gemini, "contents") => conversation(v, self.api),
                (Api::Gemini, "systemInstruction" | "system_instruction") => {
                    fields(v, &["role", "parts"]) && parts(&v["parts"], false)
                }
                (Api::Gemini, "generationConfig" | "generation_config") => {
                    v.as_object().is_some_and(|o| {
                        o.iter().all(|(k, v)| match k.as_str() {
                            "temperature" | "topP" | "topK" | "seed" | "top_p" | "top_k" => {
                                v.is_number()
                            }
                            "maxOutputTokens" | "max_output_tokens" => {
                                if limit.is_some() {
                                    return false;
                                }
                                limit = v.as_u64();
                                valid_limit(limit)
                            }
                            "candidateCount" | "candidate_count" => v == 1,
                            "stopSequences" | "stop_sequences" => {
                                v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
                            }
                            "responseMimeType" | "response_mime_type" => {
                                v == "text/plain" || v == "application/json"
                            }
                            _ => false,
                        })
                    })
                }
                (Api::Chat, "tool_choice") => {
                    matches!(v.as_str(), Some("auto" | "none" | "required"))
                        || (v["type"] == "function"
                            && fields(v, &["type", "function"])
                            && fields(&v["function"], &["name"])
                            && named(&v["function"]))
                }
                (Api::Messages, "tool_choice") => {
                    fields(v, &["type", "name", "disable_parallel_tool_use"])
                        && v.get("disable_parallel_tool_use")
                            .is_none_or(Value::is_boolean)
                        && match v["type"].as_str() {
                            Some("auto" | "any" | "none") => v.get("name").is_none(),
                            Some("tool") => named(v),
                            _ => false,
                        }
                }
                (_, "tools") => v.as_array().is_some_and(|a| {
                    a.len() <= MAX_TOOLS
                        && a.iter().all(|x| match self.api {
                            Api::Chat => {
                                x["type"] == "function"
                                    && fields(x, &["type", "function"])
                                    && fields(
                                        &x["function"],
                                        &["name", "description", "parameters", "strict"],
                                    )
                                    && named(&x["function"])
                            }
                            Api::Messages => {
                                x.get("type").is_none_or(|t| t == "custom")
                                    && fields(
                                        x,
                                        &[
                                            "type",
                                            "name",
                                            "description",
                                            "input_schema",
                                            "cache_control",
                                            "strict",
                                        ],
                                    )
                                    && cache_allowed(x)
                                    && named(x)
                                    && x["input_schema"].is_object()
                            }
                            Api::Gemini => x.as_object().is_some_and(|o| {
                                o.len() == 1
                                    && o.iter().all(|(k, d)| {
                                        matches!(
                                            k.as_str(),
                                            "functionDeclarations" | "function_declarations"
                                        ) && d.as_array().is_some_and(|a| {
                                            a.len() <= MAX_TOOLS
                                                && a.iter().all(|f| {
                                                    named(f)
                                                        && fields(
                                                            f,
                                                            &[
                                                                "name",
                                                                "description",
                                                                "parameters",
                                                                "parametersJsonSchema",
                                                                "parameters_json_schema",
                                                                "response",
                                                                "responseJsonSchema",
                                                                "response_json_schema",
                                                            ],
                                                        )
                                                })
                                        })
                                    })
                            }),
                            _ => false,
                        })
                }),
                _ => false,
            };
            if !ok {
                return Err(err());
            }
        }
        if (self.api == Api::Gemini && !doc["contents"].is_array())
            || (self.api != Api::Gemini && !doc["messages"].is_array())
            || (self.api == Api::Messages && limit.is_none())
        {
            return Err(err());
        }
        if stream && self.api == Api::Chat {
            doc["stream_options"] = json!({"include_usage":true});
        }
        let estimate = weigh_all(&doc).div_ceil(4);
        Ok(Request {
            api: self.api,
            model,
            stream,
            doc,
            session: None,
            removed: Vec::new(),
            slow: !stream || self.api == Api::Messages,
            bounds: crate::token_market::billing::Bounds {
                input_estimate: estimate,
                input_cap: (body.len() as u64 + INPUT_MARGIN).max(estimate),
                output_cap: limit.map_or(MAX_OUTPUT, |n| n.max(16) + n / 10 + 64),
            },
        })
    }
}
pub(in crate::token_market) fn gemini_model(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !matches!(s, "." | "..")
}
fn valid_limit(n: Option<u64>) -> bool {
    n.is_some_and(|n| (1..=MAX_OUTPUT).contains(&n))
}
fn fields(v: &Value, allowed: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str())))
}
fn named(v: &Value) -> bool {
    v["name"].as_str().is_some_and(|name| !name.is_empty())
}
fn cache_allowed(v: &Value) -> bool {
    v.get("cache_control").is_none_or(|c| {
        c["type"] == "ephemeral"
            && fields(c, &["type", "ttl"])
            && c.get("ttl")
                .is_none_or(|ttl| matches!(ttl.as_str(), Some("5m" | "1h")))
    })
}
fn text_block(v: &Value) -> bool {
    v["type"] == "text"
        && v["text"].is_string()
        && fields(v, &["type", "text", "cache_control"])
        && cache_allowed(v)
}
fn text(v: &Value) -> bool {
    v.is_string()
        || v.as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(text_block))
}
fn parts(v: &Value, tools: bool) -> bool {
    v.as_array().is_some_and(|a| {
        !a.is_empty()
            && a.iter().all(|p| {
                let Some(o) = p.as_object().filter(|o| o.len() == 1) else {
                    return false;
                };
                let Some((kind, value)) = o.iter().next() else {
                    return false;
                };
                match kind.as_str() {
                    "text" => value.is_string(),
                    "functionCall" | "function_call" if tools => {
                        named(value) && fields(value, &["id", "name", "args"])
                    }
                    "functionResponse" | "function_response" if tools => {
                        named(value) && fields(value, &["id", "name", "response"])
                    }
                    _ => false,
                }
            })
    })
}
fn conversation(v: &Value, api: Api) -> bool {
    v.as_array().is_some_and(|a| {
        !a.is_empty()
            && a.len() <= MAX_ITEMS
            && a.iter().all(|m| {
                let role = m["role"].as_str();
                let c = &m["content"];
                match api {
                    Api::Chat => {
                        matches!(
                            role,
                            Some("assistant" | "tool" | "system" | "user" | "developer")
                        ) && (text(c) || c.is_null() && m["tool_calls"].is_array())
                            && m.get("tool_calls").is_none_or(|t| {
                                t.as_array().is_some_and(|a| {
                                    a.iter().all(|x| {
                                        x["type"] == "function"
                                            && fields(x, &["id", "type", "function"])
                                            && named(&x["function"])
                                            && fields(&x["function"], &["name", "arguments"])
                                            && x["function"]["arguments"].is_string()
                                    })
                                })
                            })
                            && m.as_object().is_some_and(|o| {
                                o.keys().all(|k| {
                                    matches!(
                                        k.as_str(),
                                        "role" | "content" | "tool_calls" | "tool_call_id" | "name"
                                    )
                                })
                            })
                    }
                    Api::Messages => {
                        matches!(role, Some("user" | "assistant"))
                            && fields(m, &["role", "content"])
                            && (c.is_string()
                                || c.as_array().is_some_and(|a| {
                                    !a.is_empty()
                                        && a.iter().all(|x| match x["type"].as_str() {
                                            Some("text") => text_block(x),
                                            Some("tool_use") => {
                                                fields(
                                                    x,
                                                    &[
                                                        "type",
                                                        "id",
                                                        "name",
                                                        "input",
                                                        "cache_control",
                                                    ],
                                                ) && cache_allowed(x)
                                                    && named(x)
                                                    && x["input"].is_object()
                                            }
                                            Some("tool_result") => {
                                                fields(
                                                    x,
                                                    &[
                                                        "type",
                                                        "tool_use_id",
                                                        "content",
                                                        "is_error",
                                                        "cache_control",
                                                    ],
                                                ) && cache_allowed(x)
                                                    && text(&x["content"])
                                            }
                                            _ => false,
                                        })
                                }))
                    }
                    Api::Gemini => {
                        fields(m, &["role", "parts"])
                            && matches!(role, Some("user" | "model") | None)
                            && parts(&m["parts"], true)
                    }
                    _ => false,
                }
            })
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_tools_cannot_smuggle_resources_or_server_execution() {
        let read = |p, v: Value| Endpoint::from_uri(p, None)?.parse(v.to_string().as_bytes());
        let mut messages = json!({"model":"m","max_tokens":128,"messages":[{"role":"user","content":[{"type":"text","text":"hi","cache_control":{"type":"ephemeral"}}]}],
            "tools":[{"name":"lookup","input_schema":{"type":"object"}}]});
        assert!(read("/messages", messages.clone()).is_ok());
        messages["tools"][0]["allowed_callers"] = json!(["code_execution"]);
        assert!(read("/messages", messages).is_err());
        let mut chat = json!({"model":"m","messages":[{"role":"user","content":"hi"}],
            "tool_choice":{"type":"function","function":{"name":"lookup"}}});
        assert!(read("/chat/completions", chat.clone()).is_ok());
        chat["tool_choice"]["function"]["file_id"] = json!("resource");
        assert!(read("/chat/completions", chat).is_err());
        let mut g = json!({"contents":[{"parts":[{"functionResponse":{"name":"lookup","response":{"result":1}}}]}]});
        let path = "/v1beta/models/m:generateContent";
        assert!(read(path, g.clone()).is_ok());
        g["contents"][0]["parts"][0]["functionResponse"]["parts"] = json!([{"fileData":{}}]);
        assert!(read(path, g).is_err());
    }
    #[test]
    fn native_apis_are_exact_and_stateless() {
        let read = |p, v: Value| Endpoint::from_uri(p, None)?.parse(v.to_string().as_bytes());
        let chat = json!({"model":"m","messages":[{"role":"user","content":"Hi"}],"stream":true});
        let r = read("/chat/completions", chat.clone()).unwrap();
        assert_eq!(r.doc["stream_options"]["include_usage"], true);
        assert_eq!(r.for_account(1), r.doc);
        let mut messages = chat;
        messages["max_tokens"] = json!(40);
        assert!(read("/messages", messages.clone()).is_ok());
        messages["tools"] = json!([{"type":"web_search_20250305","name":"web_search"}]);
        assert!(read("/messages", messages).is_err());
        let mut g = json!({"contents":[{"parts":[{"text":"hi"}]}]});
        let path = "/v1beta/models/gemini-a:generateContent";
        assert_eq!(read(path, g.clone()).unwrap().model, "gemini-a");
        g["contents"][0]["parts"][0]["inlineData"] = json!({});
        assert!(read(path, g).is_err());
        assert!(Endpoint::from_uri(path, Some("key=test")).is_err());
        assert!(Endpoint::from_uri("/v1beta/models/m:countTokens", None).is_err());
        assert!(Endpoint::from_uri("/messages/count_tokens", None).is_err());
    }
}
