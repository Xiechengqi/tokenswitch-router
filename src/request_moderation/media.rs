//! Inline only. Never dereference user URLs, upload a document or decompress
//! a file. The caps cover the whole turn, including multipart and mixed inputs.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, value::RawValue};

const MAX_IMAGE: usize = 512 * 1024;
const MAX_TEXT: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct Media {
    vision: bool,
    files: bool,
    inspected: usize,
    pub images: Vec<String>,
    pub texts: Vec<String>,
}

impl Media {
    pub fn new(vision: bool, files: bool) -> Self {
        Self {
            vision,
            files,
            ..Default::default()
        }
    }
    pub fn part(&mut self, raw: &RawValue, image: bool) {
        let max = if image { MAX_IMAGE } else { MAX_TEXT };
        if !self.admit(image) || raw.get().len() > max * 4 / 3 + 4096 {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(raw.get()) else {
            return;
        };
        let source = value
            .get("source")
            .or_else(|| value.get("file"))
            .or_else(|| value.get("image_url"))
            .unwrap_or(&value);
        if let Some(text) = source.get("data").and_then(Value::as_str)
            && source["type"] == "text"
            && !image
            && source["media_type"] == "text/plain"
        {
            self.bytes("text/plain", text.as_bytes(), false);
            return;
        }
        let Some(data) = source
            .as_str()
            .or_else(|| source["data"].as_str())
            .or_else(|| source["url"].as_str())
            .or_else(|| source["file_data"].as_str())
        else {
            return;
        };
        let (mime, data) = if let Some((mime, data)) = data
            .strip_prefix("data:")
            .and_then(|s| s.split_once(";base64,"))
        {
            (mime, data)
        } else if let Some(mime) = source["mimeType"]
            .as_str()
            .or_else(|| source["mime_type"].as_str())
            .or_else(|| source["media_type"].as_str())
        {
            (mime, data)
        } else {
            return;
        };
        if data.len() > max.div_ceil(3) * 4 {
            return;
        }
        if let Ok(bytes) = STANDARD.decode(data) {
            self.bytes(mime, &bytes, image);
        }
    }
    fn admit(&mut self, image: bool) -> bool {
        if self.inspected >= 8
            || (image && (!self.vision || self.images.len() >= 2))
            || (!image && (!self.files || self.texts.len() >= 2))
        {
            return false;
        }
        self.inspected += 1;
        true
    }
    pub fn multipart(&mut self, mime: &str, bytes: &[u8]) -> bool {
        let image = mime.starts_with("image/") || mime.is_empty();
        if self.admit(image) {
            self.bytes(mime, bytes, image);
        }
        image
    }
    fn bytes(&mut self, mime: &str, bytes: &[u8], image: bool) {
        if !image
            && matches!(
                mime,
                "text/plain" | "text/markdown" | "text/csv" | "application/json"
            )
            && bytes.len() <= MAX_TEXT
            && !bytes.contains(&0)
            && let Ok(text) = std::str::from_utf8(bytes)
            && !text.trim().is_empty()
        {
            self.texts.push(text.to_owned());
        } else if image
            && bytes.len() <= MAX_IMAGE
            && match mime {
                "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
                "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
                _ => false,
            }
        {
            self.images
                .push(format!("data:{mime};base64,{}", STANDARD.encode(bytes)));
        }
    }
}
