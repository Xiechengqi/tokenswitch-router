//! Which API a request uses, from its address alone.
use super::*;
use crate::token_market::Api;

#[derive(Debug, Default)]
pub(in crate::token_market) struct Endpoint {
    pub api: Api,
    pub gemini: Option<(String, bool)>,
}

impl Endpoint {
    /// Versions and betas in a query never change what is sold, so other
    /// names are ignored. A credential there would end up in access logs.
    pub fn from_uri(path: &str, query: Option<&str>) -> Result<Self> {
        let names: Vec<_> = query
            .unwrap_or_default()
            .split('&')
            .filter(|s| !s.is_empty())
            .collect();
        if names
            .iter()
            .any(|s| s.starts_with("key=") || s.starts_with("access_token="))
        {
            return Err(invalid("send the API key in a header, not in the URL"));
        }
        let api = match path {
            "/responses" => Api::Responses,
            "/messages" => Api::Messages,
            "/chat/completions" => Api::Chat,
            s if s.starts_with("/v1beta/models/") => {
                let (name, action) = s["/v1beta/models/".len()..]
                    .split_once(':')
                    .ok_or_else(|| invalid("missing Gemini operation"))?;
                let stream = match action {
                    "generateContent" => false,
                    "streamGenerateContent" if names.contains(&"alt=sse") => true,
                    _ => {
                        return Err(invalid(
                            "use generateContent or streamGenerateContent?alt=sse",
                        ));
                    }
                };
                if !gemini_model(name) {
                    return Err(invalid("invalid Gemini model ID"));
                }
                return Ok(Self {
                    api: Api::Gemini,
                    gemini: Some((name.into(), stream)),
                });
            }
            _ => {
                return Err(AppError::NotFound(
                    "unsupported Token Market endpoint".into(),
                ));
            }
        };
        Ok(Self { api, gemini: None })
    }
    pub fn parse(self, body: &[u8]) -> Result<Request> {
        if self.api == Api::Responses {
            return super::parse(body);
        }
        let mut doc: Value = serde_json::from_slice(body).map_err(|_| invalid("invalid JSON"))?;
        let mut r = Reader::default();
        let head = if let Some(target) = self.gemini {
            gemini::read(&mut doc, &mut r, target)?
        } else {
            let m = doc.as_object_mut().ok_or_else(|| invalid("invalid JSON"))?;
            if self.api == Api::Messages {
                messages::read(m, &mut r)?
            } else {
                chat::read(m, &mut r)?
            }
        };
        Ok(r.finish(self.api, doc, head, body.len()))
    }
}
pub(in crate::token_market) fn gemini_model(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !matches!(s, "." | "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str, body: &Value) -> Result<Request> {
        Endpoint::from_uri(path, None)?.parse(body.to_string().as_bytes())
    }

    #[test]
    fn disabled_search_and_mixed_tools_keep_the_usual_removal_notices() {
        for (path, mut body, none, local) in [
            (
                "/messages",
                json!({"model":"m","max_tokens":20,"messages":[{"role":"user","content":"hi"}],
                    "tools":[{"type":"web_search_20250305","name":"web_search"}]}),
                json!({"type":"none"}),
                json!({"name":"look","input_schema":{"type":"object"}}),
            ),
            (
                "/responses",
                json!({"model":"m","input":"hi","tools":[{"type":"web_search"}]}),
                json!("none"),
                json!({"type":"function","name":"look","parameters":{}}),
            ),
            (
                "/chat/completions",
                json!({"model":"m","messages":[{"role":"user","content":"hi"}],
                    "web_search_options":{},"tools":[{"type":"web_search_preview"}]}),
                json!("none"),
                json!({"type":"function","function":{"name":"look"}}),
            ),
        ] {
            let search = body["tools"][0]["type"].as_str().unwrap().to_owned();
            body["tool_choice"] = none;
            let disabled = read(path, &body).unwrap();
            assert!(disabled.doc.get("tools").is_none());
            assert!(disabled.doc.get("tool_choice").is_none());
            assert_eq!(disabled.removed, [search.as_str()]);
            body.as_object_mut().unwrap().remove("tool_choice");
            body["tools"].as_array_mut().unwrap().push(local.clone());
            let mixed = read(path, &body).unwrap();
            assert_eq!(mixed.doc["tools"], json!([local]));
            assert_eq!(mixed.removed, [search]);
            if path == "/chat/completions" {
                assert_eq!(mixed.dropped, ["web_search_options"]);
            }
        }
    }

    #[test]
    fn selecting_search_is_distinct_from_selecting_a_local_function() {
        let mut body = json!({"model":"m","input":"hi","tool_choice":{"type":"web_search"}});
        for tools in [json!([]), json!([{"type":"function","name":"look"}])] {
            body["tools"] = tools;
            assert_eq!(
                read("/responses", &body).unwrap_err().code(),
                Some("token_market_search_unavailable")
            );
        }
        body["tools"] = json!([{"type":"function","name":"web_search"}]);
        body["tool_choice"] = json!({"type":"function","name":"web_search"});
        let local = read("/responses", &body).unwrap();
        assert_eq!(local.doc["tool_choice"], body["tool_choice"]);
        assert!(local.removed.is_empty());
    }

    #[test]
    fn gemini_search_respects_disabled_tools_in_either_spelling() {
        let path = "/v1beta/models/m:generateContent";
        for (search, config) in [
            (
                "googleSearch",
                json!({"functionCallingConfig":{"mode":"NONE"}}),
            ),
            (
                "google_search_retrieval",
                json!({"function_calling_config":{"mode":"NONE"}}),
            ),
        ] {
            let mut body = json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],
                "tools":[{(search):{}}]});
            assert_eq!(
                read(path, &body).unwrap_err().code(),
                Some("token_market_search_unavailable")
            );
            body["toolConfig"] = config;
            let disabled = read(path, &body).unwrap();
            assert!(disabled.doc.get("tools").is_none());
            assert!(disabled.doc.get("toolConfig").is_none());
        }
    }

    #[test]
    fn search_history_does_not_request_another_search() {
        let messages = read(
            "/messages",
            &json!({"model":"m","max_tokens":20,"messages":[
            {"role":"assistant","content":[{"type":"server_tool_use","name":"web_search"},
                {"type":"web_search_tool_result","content":[]}]},
            {"role":"user","content":"go on"}]}),
        )
        .unwrap();
        assert_eq!(
            messages.doc["messages"][0]["content"][0]["text"],
            "[omitted]"
        );
        let responses = read(
            "/responses",
            &json!({"model":"m","input":[
            {"type":"web_search_call","status":"completed"},{"role":"user","content":"go on"}]}),
        )
        .unwrap();
        assert_eq!(responses.doc["input"].as_array().unwrap().len(), 1);
        assert!(messages.removed.is_empty() && responses.removed.is_empty());
    }

    #[test]
    fn addresses_are_exact_and_their_options_harmless() {
        let ok = |p, q| Endpoint::from_uri(p, q).map(|e| (e.api, e.gemini));
        assert_eq!(ok("/messages", Some("beta=true")).unwrap().0, Api::Messages);
        assert_eq!(ok("/responses", None).unwrap().0, Api::Responses);
        let path = "/v1beta/models/m:streamGenerateContent";
        assert_eq!(
            ok(path, Some("alt=sse")).unwrap().1,
            Some(("m".into(), true))
        );
        for (path, query) in [
            (path, None),
            (path, Some("alt=sse&key=test")),
            ("/messages", Some("key=test")),
            ("/v1beta/models/m:countTokens", None),
            ("/v1beta/models/a/b:generateContent", None),
            ("/messages/count_tokens", None),
            ("/images/generations", None),
        ] {
            assert!(ok(path, query).is_err(), "{path} {query:?}");
        }
    }
}
