//! Inline PDFs are inspected once, before admission. Only the copy for the
//! current attempt loses files, so a retry can use a different supplier.
use super::*;
use crate::token_market::Api;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::ZlibDecoder;
use regex::bytes::Regex;
use std::{io::Read, sync::LazyLock};

const MAX_PAGES: u64 = 100;
const INFLATE_LIMIT: usize = 32 * 1024 * 1024;
const PDF: &str = "application/pdf";
const UNREADABLE: &str = "this seller cannot read PDFs";
const ENCRYPTED: &str = "it is encrypted";
const INVALID: &str = "it is not a valid PDF";
const TOO_LONG: &str = "it has more than 100 pages";

impl Api {
    pub(in crate::token_market) fn reads_pdf(self, supplier: &str) -> bool {
        matches!(
            (self, supplier),
            (Self::Messages, "claude_oauth" | "claude")
                | (Self::Responses | Self::Chat, "codex")
                | (Self::Gemini, "gemini")
        )
    }
}

// A name may abut the next slash. Carry a partial match across reads without
// buffering an entire inflated stream, and require a delimiter after /Page.
#[derive(Default)]
struct Pages {
    count: u64,
    matched: usize,
}

impl Pages {
    fn feed(&mut self, data: &[u8]) {
        const NAME: &[u8] = b"/Type/Page";
        for &b in data {
            let space = b == 0 || b.is_ascii_whitespace();
            if self.matched == NAME.len() {
                if space || b"()<>[]{}/%".contains(&b) {
                    self.count += 1;
                }
                self.matched = 0;
            }
            if self.matched == 5 && space {
                continue;
            }
            self.matched = if NAME[self.matched] == b {
                self.matched + 1
            } else {
                usize::from(b == b'/')
            };
        }
    }

    fn finish(&mut self) {
        self.feed(b" ");
        self.matched = 0;
    }
}

fn inspect(pdf: &[u8], inflated: &mut usize) -> std::result::Result<Option<u64>, &'static str> {
    static ENCRYPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u)/Encrypt\b").unwrap());
    static OBJECTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?-u)/Type[\s\x00]*/ObjStm\b[^>]*>>[\s\x00]*stream(?:\r\n?|\n)").unwrap()
    });
    if !pdf.starts_with(b"%PDF-") {
        return Err(INVALID);
    }
    if ENCRYPT.is_match(pdf) {
        return Err(ENCRYPTED);
    }
    let mut pages = Pages::default();
    pages.feed(pdf);
    pages.finish();
    for m in OBJECTS.find_iter(pdf) {
        // The plain scan already includes uncompressed object streams.
        let mut decoder = ZlibDecoder::new(&pdf[m.end()..]);
        let mut buf = [0; 8192];
        while pages.count <= MAX_PAGES {
            let size = buf.len().min(INFLATE_LIMIT - *inflated);
            if size == 0 {
                // A partial count must not lower the admission ceiling.
                return Ok(None);
            }
            let Ok(n) = decoder.read(&mut buf[..size]) else {
                break;
            };
            if n == 0 {
                break;
            }
            *inflated += n;
            pages.feed(&buf[..n]);
        }
        pages.finish();
        if pages.count > MAX_PAGES {
            break;
        }
    }
    if pages.count > MAX_PAGES {
        Err(TOO_LONG)
    } else {
        Ok((pages.count > 0).then_some(pages.count))
    }
}

#[derive(Default, Debug)]
pub(super) struct Documents {
    pub(super) bytes: u64,
    pub(super) estimate: u64,
    pub(super) cap: u64,
    sendable: bool,
    inflated: usize,
    // In content order. No file names or copies of the data.
    reasons: Vec<Option<&'static str>>,
}

impl Documents {
    fn read(&mut self, data: &str) -> Result<()> {
        let pdf = STANDARD
            .decode(data)
            .map_err(|_| unsupported("invalid base64 for this media type"))?;
        self.bytes += data.len() as u64;
        let pages = inspect(&pdf, &mut self.inflated);
        self.reasons.push(pages.err());
        match pages {
            Ok(count) => {
                self.sendable = true;
                let guess = (pdf.len() as u64).div_ceil(50 * 1024).clamp(1, MAX_PAGES);
                self.estimate += count.unwrap_or(guess) * 4_000;
                self.cap += count.unwrap_or(MAX_PAGES) * 6_000;
            }
            Err(reason) => {
                // The file name is already weighed with the rest of the text.
                let text = notice(&Value::Null, reason);
                self.estimate += weigh(&text).div_ceil(4);
                self.cap += text.len() as u64;
            }
        }
        Ok(())
    }
}

fn reject_reference(v: &Value) -> Result<()> {
    if ["url", "file_url", "file_id", "fileUri", "fileId"]
        .iter()
        .any(|k| !v[*k].is_null())
    {
        return Err(unsupported("file links or file IDs"));
    }
    Ok(())
}

impl Reader {
    pub(super) fn openai_file(&mut self, part: &mut Value, chat: bool) -> Result<()> {
        reject_reference(part)?;
        let file = if chat { &mut part["file"] } else { &mut *part };
        reject_reference(file)?;
        let data = file["file_data"]
            .as_str()
            .and_then(|s| s.strip_prefix("data:application/pdf;base64,"))
            .ok_or_else(|| unsupported("files other than inline PDFs"))?;
        self.documents.read(data)?;
        if let Some(o) = file.as_object_mut() {
            o.retain(|k, v| {
                k == "file_data" || k == "filename" && v.is_string() || !chat && k == "type"
            });
        }
        if chat {
            keep(part.as_object_mut().unwrap(), &["file"]);
        }
        Ok(())
    }

    pub(super) fn gemini_file(&mut self, inline: &mut Value) -> Result<()> {
        reject_reference(inline)?;
        self.documents.read(
            inline["data"]
                .as_str()
                .ok_or_else(|| invalid("missing PDF data"))?,
        )?;
        if let Some(o) = inline.as_object_mut() {
            o.retain(|k, v| {
                matches!(k.as_str(), "mimeType" | "data") || k == "displayName" && v.is_string()
            })
        }
        Ok(())
    }

    /// Expand text and image sources through the ordinary Messages checks.
    pub(super) fn document(&mut self, mut block: Value, out: &mut Vec<Value>) -> Result<()> {
        reject_reference(&block)?;
        let source = &mut block["source"];
        reject_reference(source)?;
        let mut content = match source["type"].as_str() {
            Some("base64") if source["media_type"] == PDF => {
                self.documents.read(
                    source["data"]
                        .as_str()
                        .ok_or_else(|| invalid("missing PDF data"))?,
                )?;
                messages::trim(source, &["media_type", "data"]);
                if !block["title"].is_string() {
                    block.as_object_mut().unwrap().remove("title");
                }
                messages::trim(&mut block, &["source", "title", "cache_control"]);
                out.push(block);
                return Ok(());
            }
            Some("text")
                if source["data"].is_string()
                    && (source["media_type"].is_null() || source["media_type"] == "text/plain") =>
            {
                source["data"].take()
            }
            Some("content") => source["content"].take(),
            _ => return Err(unsupported("this document source or media type")),
        };
        if content.is_string() {
            content = json!([{"type":"text","text":content}]);
        }
        let parts = list(&mut content, "document content", MAX_ITEMS)?;
        if parts.is_empty()
            || parts
                .iter()
                .any(|v| !matches!(v["type"].as_str(), Some("text" | "image")))
        {
            return Err(unsupported("this document content"));
        }
        if let Some(cache) = block.get_mut("cache_control") {
            parts.last_mut().unwrap()["cache_control"] = cache.take();
        }
        messages::document_parts(&mut content, self)?;
        out.append(content.as_array_mut().unwrap());
        Ok(())
    }
}

fn notice(name: &Value, reason: &str) -> String {
    // JSON quoting keeps even a name containing quotes or newlines on one line.
    let name = if name.as_str().is_some_and(|s| !s.is_empty()) {
        format!(" {name}")
    } else {
        String::new()
    };
    format!(
        "[The PDF{name} is not included: {reason}. If you can run commands, extract its text first, for example with pdftotext. Otherwise tell the user you have not seen it.]"
    )
}

impl Request {
    pub fn needs_pdf(&self) -> bool {
        self.documents.sendable
    }

    /// Visit only content slots, never the buyer's arbitrary tool arguments,
    /// schemas or result JSON. Unsealing only removes reasoning, not files.
    pub fn prepare_files(&self, doc: &mut Value, supplier: &str) -> (usize, bool) {
        let files = &self.documents.reasons;
        if files.is_empty() {
            return (0, false);
        }
        let api = self.api;
        let fallback = (!api.reads_pdf(supplier)).then_some(UNREADABLE);
        let mut reasons = files.iter();
        let mut removed = 0;
        let mut replace = |part: &mut Value| {
            let name = match api {
                Api::Messages if part["type"] == "document" => &part["title"],
                Api::Responses if part["type"] == "input_file" => &part["filename"],
                Api::Chat if part["type"] == "file" => &part["file"]["filename"],
                Api::Gemini if part["inlineData"]["mimeType"] == PDF => {
                    &part["inlineData"]["displayName"]
                }
                _ => return,
            };
            let Some(reason) = reasons
                .next()
                .copied()
                .unwrap_or(Some(INVALID))
                .or(fallback)
            else {
                return;
            };
            let text = notice(name, reason);
            let mut replacement = match api {
                Api::Responses => json!({"type":"input_text","text":text}),
                Api::Gemini => json!({"text":text}),
                _ => json!({"type":"text","text":text}),
            };
            if let Some(cache) = part.get_mut("cache_control") {
                replacement["cache_control"] = cache.take();
            }
            *part = replacement;
            removed += 1;
        };
        for turn in doc[Self::turns(api)].as_array_mut().into_iter().flatten() {
            let key = match api {
                Api::Gemini => "parts",
                Api::Responses if turn["type"] == "reasoning" => continue,
                Api::Responses if turn.get("output").is_some() => "output",
                _ => "content",
            };
            for part in turn
                .get_mut(key)
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                let nested = match api {
                    Api::Messages if part["type"] == "tool_result" => part.get_mut("content"),
                    Api::Gemini => part.pointer_mut("/functionResponse/parts"),
                    _ => None,
                };
                if let Some(Value::Array(parts)) = nested {
                    parts.iter_mut().for_each(&mut replace);
                } else {
                    replace(part);
                }
            }
        }
        (removed, removed < files.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    fn pdf(n: usize) -> String {
        let mut doc = format!("%PDF-1.7\n1 0 obj <</Type/Pages/Count {n}>> endobj\n");
        for id in 2..n + 2 {
            doc.push_str(&format!(
                "{id} 0 obj << /Type /Page /Parent 1 0 R >> endobj\n"
            ));
        }
        doc + "%%EOF"
    }

    fn read(path: &str, body: Value) -> Result<Request> {
        Endpoint::from_uri(path, None)?.parse(body.to_string().as_bytes())
    }

    // Exercise each content slot, including the nested tool result shapes.
    fn pair(api: Api, part: &Value) -> Result<Request> {
        match api {
            Api::Messages => read(
                "/messages",
                json!({"model":"m","max_tokens":20,"messages":[
                    {"role":"user","content":[part]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"r","content":[part]}]}
                ]}),
            ),
            Api::Responses => read(
                "/responses",
                json!({"model":"m","input":[
                    {"role":"user","content":[part]},
                    {"type":"function_call_output","call_id":"r","output":[part]}
                ]}),
            ),
            Api::Chat => read(
                "/chat/completions",
                json!({"model":"m","messages":[
                    {"role":"user","content":[part]},
                    {"role":"tool","tool_call_id":"r","content":[part]}
                ]}),
            ),
            Api::Gemini => read(
                "/v1beta/models/m:generateContent",
                json!({"contents":[
                    {"role":"user","parts":[part]},
                    {"role":"function","parts":[{"functionResponse":{"name":"read","response":{},"parts":[part]}}]}
                ]}),
            ),
        }
    }

    fn document(data: &str) -> Value {
        json!({"type":"document","title":"a.pdf","source":{
            "type":"base64","media_type":PDF,"data":data}})
    }

    #[test]
    fn messages_and_results_keep_only_inline_files_and_retry_from_the_original() {
        let data = STANDARD.encode(pdf(1));
        let url = format!("data:application/pdf;base64,{data}");
        let cases = [
            (
                Api::Messages,
                "claude_oauth",
                json!({"type":"document","title":"a.pdf","extra":0,
                "source":{"type":"base64","media_type":PDF,"data":data,"extra":1},
                "cache_control":{"type":"ephemeral","extra":2}}),
                "/messages/1/content/0/content/0",
            ),
            (
                Api::Responses,
                "codex",
                json!({"type":"input_file","filename":"a.pdf","file_data":url,"extra":1}),
                "/input/1/output/0",
            ),
            (
                Api::Chat,
                "codex",
                json!({"type":"file","file":{"filename":"a.pdf","file_data":url,"extra":1},"extra":1}),
                "/messages/1/content/0",
            ),
            (
                Api::Gemini,
                "gemini",
                json!({"inline_data":{"mime_type":PDF,"data":data,"display_name":"a.pdf","extra":1},"extra":1}),
                "/contents/1/parts/0/functionResponse/parts/0",
            ),
        ];
        for (api, supplier, part, path) in cases {
            let r = pair(api, &part).unwrap();
            assert!(r.needs_pdf());
            let marks = r.marks();
            let mut first = r.for_account(0);
            assert_eq!(r.prepare_files(&mut first, supplier), (0, true));
            let wire = first.to_string();
            assert_eq!(wire.matches(&data).count(), 2);
            assert_eq!(wire.matches("a.pdf").count(), 2);
            assert!(!wire.contains("extra"));
            assert!((8000..8200).contains(&r.bounds.input_estimate));
            for other in ["codex_oauth", "custom_http"] {
                let mut second = r.for_account(usize::MAX);
                assert_eq!(r.prepare_files(&mut second, other), (2, false));
                assert!(!second.to_string().contains(&data));
                let text = second.pointer(path).unwrap();
                assert_eq!(
                    text["text"],
                    r#"[The PDF "a.pdf" is not included: this seller cannot read PDFs. If you can run commands, extract its text first, for example with pdftotext. Otherwise tell the user you have not seen it.]"#
                );
                match api {
                    Api::Responses => assert_eq!(text["type"], "input_text"),
                    Api::Chat => assert_eq!(text["type"], "text"),
                    Api::Messages => assert_eq!(text["cache_control"], json!({"type":"ephemeral"})),
                    Api::Gemini => assert!(text.get("type").is_none()),
                }
            }
            assert_eq!(r.marks(), marks);
            assert_eq!(first, r.doc);
        }
        assert!(Api::Messages.reads_pdf("claude"));
        assert!(!Api::Responses.reads_pdf("claude"));
        assert!(!Api::Messages.reads_pdf("codex"));
        assert!(!Api::Chat.reads_pdf("gemini"));
    }

    #[test]
    fn references_and_non_pdf_media_still_return_400() {
        for (api, part) in [
            (
                Api::Messages,
                json!({"type":"document","source":{"type":"url","url":"https://x"}}),
            ),
            (
                Api::Messages,
                json!({"type":"document","source":{"type":"file","file_id":"x"}}),
            ),
            (
                Api::Responses,
                json!({"type":"input_file","file_url":"https://x"}),
            ),
            (Api::Responses, json!({"type":"input_file","file_id":"x"})),
            (
                Api::Chat,
                json!({"type":"file","file":{"file_data":"https://x"}}),
            ),
            (Api::Chat, json!({"type":"file","file":{"file_id":"x"}})),
            (Api::Gemini, json!({"fileData":{"fileUri":"https://x"}})),
            (Api::Gemini, json!({"fileData":{"fileId":"x"}})),
            (
                Api::Gemini,
                json!({"inlineData":{"mimeType":"video/mp4","data":"AAAA"}}),
            ),
            (
                Api::Messages,
                json!({"type":"document","source":{"type":"base64","media_type":"audio/mpeg","data":"AAAA"}}),
            ),
            (
                Api::Responses,
                json!({"type":"input_file","file_data":"data:text/plain;base64,AAAA"}),
            ),
        ] {
            assert!(matches!(
                pair(api, &part),
                Err(AppError::Coded {
                    status: axum::http::StatusCode::BAD_REQUEST,
                    code: "token_market_unsupported",
                    ..
                })
            ));
        }
    }

    #[test]
    fn messages_expand_document_sources_and_still_check_images() {
        let text = json!({"type":"document","source":{"type":"text","media_type":"text/plain","data":"hello"}});
        let r = pair(Api::Messages, &text).unwrap();
        assert_eq!(
            r.input()[1]["content"][0]["content"][0],
            json!({"type":"text","text":"hello"})
        );
        let mut block = json!({"type":"document","cache_control":{"type":"ephemeral"},"source":{
            "type":"content","content":[{"type":"text","text":"hi","extra":1},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}}]}});
        let r = pair(Api::Messages, &block).unwrap();
        assert!(!r.needs_pdf());
        assert_eq!(
            r.input()[0]["content"][0],
            json!({"type":"text","text":"hi"})
        );
        assert_eq!(
            r.input()[0]["content"][1]["cache_control"]["type"],
            "ephemeral"
        );
        assert!((3200..3400).contains(&r.bounds.input_estimate));
        block["source"]["content"][1]["source"] = json!({"type":"url","url":"https://x"});
        assert!(pair(Api::Messages, &block).is_err());
    }

    #[test]
    fn claude_code_read_sibling_and_next_message_share_the_same_history() {
        let mut doc = json!({"model":"m","max_tokens":100,"messages":[
            {"role":"user","content":"read a.pdf"},
            {"role":"assistant","content":[{"type":"tool_use","name":"Read","id":"read","input":{"file_path":"a.pdf"}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"read","content":"PDF file read"},
                document(&STANDARD.encode(pdf(1)))]}
        ]});
        let r = read("/messages", doc.clone()).unwrap();
        let mut first = r.for_account(0);
        assert_eq!(r.prepare_files(&mut first, "custom"), (1, false));
        assert_eq!(first["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(first["messages"][2]["content"][1]["type"], "text");
        doc["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":"ok"}),
            json!({"role":"user","content":"just say hi"}),
        ]);
        let next = read("/messages", doc).unwrap();
        assert_eq!(&next.marks()[..3], r.marks());
        assert_eq!(
            next.prepare_files(&mut next.for_account(3), "claude"),
            (0, true)
        );
    }

    #[test]
    fn forced_hosted_search_is_refused_by_name() {
        let error = read(
            "/messages",
            json!({"model":"m","max_tokens":100,
                "messages":[{"role":"user","content":"find it"}],
                "tools":[{"type":"web_search_20250305","name":"web_search"}],
                "tool_choice":{"type":"tool","name":"web_search"}
            }),
        )
        .unwrap_err();
        assert_eq!(error.code(), Some("token_market_search_unavailable"));
    }

    #[test]
    fn other_forced_hosted_tools_still_name_the_unsupported_tool() {
        let error = read(
            "/messages",
            json!({"model":"m","max_tokens":100,
                "messages":[{"role":"user","content":"fetch it"}],
                "tools":[{"type":"web_fetch_20250910","name":"web_fetch"}],
                "tool_choice":{"type":"tool","name":"web_fetch"}
            }),
        )
        .unwrap_err();
        assert_eq!(error.code(), Some("token_market_unsupported"));
        assert!(error.to_string().contains("the hosted tool `web_fetch`"));
    }

    fn compressed(objects: &[u8]) -> Vec<u8> {
        let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
        z.write_all(objects).unwrap();
        let bytes = z.finish().unwrap();
        let mut pdf = format!(
            "%PDF-1.7\n1 0 obj\n<</Type/ObjStm/Filter/FlateDecode/Length {}>>\nstream\n",
            bytes.len()
        )
        .into_bytes();
        pdf.extend(bytes);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF");
        pdf
    }

    #[test]
    fn pages_include_object_streams_and_share_one_small_read_buffer_budget() {
        assert_eq!(inspect(pdf(100).as_bytes(), &mut 0), Ok(Some(100)));
        assert_eq!(inspect(pdf(0).as_bytes(), &mut 0), Ok(None));
        let mut objects = vec![b' '; 8190];
        objects.extend_from_slice(b"/Type/Page>> <</Type\n /Page /Parent 2 0 R>> /Type /Pages");
        let mut mixed = compressed(&objects);
        mixed.extend_from_slice(b"\n<</Type /Page>>");
        assert_eq!(inspect(&mixed, &mut 0), Ok(Some(3)));
        // Leave room for one stream and part of a second without having to
        // allocate or inflate 32 MiB in the test.
        let mut files = Documents {
            inflated: INFLATE_LIMIT - objects.len() - 100,
            ..Default::default()
        };
        let data = STANDARD.encode(&mixed);
        files.read(&data).unwrap();
        files.read(&data).unwrap();
        assert_eq!(files.inflated, INFLATE_LIMIT);
        assert_eq!(files.cap, (3 + MAX_PAGES) * 6000);
        assert_eq!(files.estimate, 4 * 4000);
    }

    #[test]
    fn only_the_file_size_estimates_unknown_pages_and_base64_never_counts_as_text() {
        let small = pdf(1);
        let large = format!("{small}{}", " ".repeat(200_000));
        let request = |s: &str| pair(Api::Messages, &document(&STANDARD.encode(s))).unwrap();
        let a = request(&small);
        let b = request(&large);
        assert_eq!(a.bounds.input_estimate, b.bounds.input_estimate);
        assert_eq!(a.bounds.input_cap, b.bounds.input_cap);
        let unknown = request(&format!("%PDF-1.7{}", " ".repeat(50 * 1024)));
        assert_eq!(unknown.documents.estimate, 2 * 2 * 4_000);
        assert_eq!(unknown.documents.cap, 2 * 100 * 6_000);
    }

    #[test]
    fn unusable_files_have_specific_reasons_even_for_readers() {
        for (body, reason) in [
            (format!("{}\ntrailer <</Encrypt 9 0 R>>", pdf(1)), ENCRYPTED),
            ("some text".to_owned(), INVALID),
            (pdf(101), TOO_LONG),
        ] {
            let data = STANDARD.encode(body);
            let r = read("/responses", json!({"model":"m","input":[{"role":"user","content":[
                {"type":"input_file","file_data":format!("data:application/pdf;base64,{data}")},
                {"type":"input_file","file_data":format!("data:application/pdf;base64,{}", STANDARD.encode(pdf(1)))}
            ]}]})).unwrap();
            let mut doc = r.for_account(0);
            assert_eq!(r.prepare_files(&mut doc, "codex"), (1, true));
            assert!(
                doc["input"][0]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("[The PDF is not included: {reason}."))
            );
            assert!(!doc.to_string().contains(&data));
            assert_eq!(doc["input"][0]["content"][1]["type"], "input_file");
        }
    }
}
