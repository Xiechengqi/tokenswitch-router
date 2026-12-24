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
