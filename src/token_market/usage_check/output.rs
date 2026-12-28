use super::*;

// The existing SSE parser supplies each decoded event. Count deltas, completed
// items and the final snapshot separately so echoes never inflate the total.
#[derive(Default, Debug)]
pub(crate) struct Output {
    deltas: u64,
    items: u64,
    snapshot: u64,
    document: Document,
}

fn text(v: &Value) -> u64 {
    v.as_str().map_or(0, weigh)
}

fn item(v: &Value) -> u64 {
    delivery::item_weight(v) + summary(v)
}

impl Output {
    pub(crate) fn event(&mut self, v: &Value, name: Option<&str>) {
        match v["type"].as_str().or(name) {
            Some(
                "response.output_text.delta"
                | "response.refusal.delta"
                | "response.function_call_arguments.delta"
                | "response.custom_tool_call_input.delta"
                | "response.reasoning_summary_text.delta"
                | "response.reasoning_text.delta",
            ) => self.deltas += text(&v["delta"]),
            Some("response.output_item.done") => self.items += item(&v["item"]),
            Some("response.completed" | "response.incomplete") => {
                self.snapshot = v["response"]["output"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(item)
                    .sum()
            }
            Some("content_block_start" | "content_block_delta") => {
                let part = v.get("content_block").unwrap_or(&v["delta"]);
                self.deltas +=
                    text(&part["text"]) + text(&part["thinking"]) + text(&part["partial_json"]);
                if part["input"].as_object().is_some_and(|o| !o.is_empty()) {
                    self.deltas += request::weigh_all(&part["input"], false);
                }
            }
            _ => {
                for choice in v["choices"].as_array().into_iter().flatten() {
                    let d = &choice["delta"];
                    self.deltas += text(&d["content"])
                        + text(&d["reasoning_content"])
                        + text(&d["reasoning"])
                        + text(&d["function_call"]["arguments"]);
                    for t in d["tool_calls"].as_array().into_iter().flatten() {
                        self.deltas += text(&t["function"]["arguments"]);
                    }
                }
                for p in v["candidates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|c| c["content"]["parts"].as_array().into_iter().flatten())
                {
                    self.deltas += text(&p["text"]);
                    if let Some(args) = p["functionCall"].get("args") {
                        self.deltas += request::weigh_all(args, false);
                    }
                }
            }
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.document.push(bytes);
    }
    pub(crate) fn tokens(&self) -> u64 {
        self.deltas
            .max(self.items)
            .max(self.snapshot)
            .max(self.document.weight)
            .div_ceil(4)
    }
}

// Streaming projection of a single JSON document. Only field names have a
// small scratch space. A string value, including tool JSON, can be arbitrarily
// long. Count UTF-8 leaders and escaped Unicode scalars even across chunks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Field {
    #[default]
    Skip,
    Envelope,
    Visible,
    Tool,
}

#[derive(Default, Debug)]
struct Document {
    stack: Vec<(Field, bool)>,
    next: Field,
    key: [u8; 24],
    len: usize,
    want_key: bool,
    string: bool,
    escape: bool,
    hex: u8,
    code: u16,
    weight: u64,
    invalid: bool,
}
impl Document {
    fn field(&self) -> Field {
        use Field::*;
        match self.stack.last().map(|s| s.0) {
            Some(Tool) => Tool,
            Some(Envelope) => match self.key.get(..self.len).unwrap_or_default() {
                b"output" | b"choices" | b"message" | b"tool_calls" | b"function"
                | b"function_call" | b"summary" | b"candidates" | b"parts" | b"functionCall"
                | b"response" => Envelope,
                b"text" | b"thinking" | b"reasoning_content" | b"reasoning" | b"refusal"
                | b"content" | b"arguments" => Visible,
                b"input" | b"args" => Tool,
                _ => Skip,
            },
            _ => Skip,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        use Field::*;
        for &b in bytes {
            if self.invalid {
                return;
            }
            if self.string {
                if self.hex > 0 {
                    self.code = (self.code << 4) | (b as char).to_digit(16).unwrap_or(0) as u16;
                    self.hex -= 1;
                    if self.hex == 0
                        && (self.next == Tool || (!self.want_key && self.next == Visible))
                    {
                        self.weight += match self.code {
                            0..=127 => 1,
                            0xdc00..=0xdfff => 0,
                            _ => 4,
                        };
                    }
                    continue;
                }
                if self.escape {
                    self.escape = false;
                    if b == b'u' {
                        self.hex = 4;
                        self.code = 0;
                        continue;
                    }
                } else if b == b'\\' {
                    self.escape = true;
                    continue;
                } else if b == b'"' {
                    self.string = false;
                    if self.want_key {
                        self.next = self.field();
                        self.want_key = false;
                    }
                    continue;
                }
                if self.want_key && self.next == Envelope {
                    if let Some(byte) = self.key.get_mut(self.len) {
                        *byte = b;
                    }
                    self.len += 1;
                }
                if self.next == Tool || (!self.want_key && self.next == Visible) {
                    self.weight += match b {
                        0..=127 => 1,
                        128..=191 => 0,
                        _ => 4,
                    };
                }
                continue;
            }
            match b {
                b'{' | b'[' => {
                    if self.stack.len() >= 128 {
                        self.invalid = true;
                        return;
                    }
                    let field = if self.stack.is_empty() || self.next == Visible {
                        Envelope
                    } else {
                        self.next
                    };
                    self.stack.push((field, b == b'{'));
                    self.next = field;
                    self.want_key = b == b'{';
                }
                b'}' | b']' => {
                    self.stack.pop();
                    self.next = self.stack.last().map(|s| s.0).unwrap_or_default();
                }
                b',' => {
                    (self.next, self.want_key) = self.stack.last().copied().unwrap_or_default();
                }
                b'"' => {
                    self.string = true;
                    self.len = 0;
                }
                _ if self.next == Tool && b != b':' && !b.is_ascii_whitespace() => self.weight += 1,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
impl Output {
    pub(super) fn document_capacity(&self) -> usize {
        self.document.stack.capacity()
    }
}
