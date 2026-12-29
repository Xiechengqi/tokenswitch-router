//! Last resort for tool requests without an explicit conversation id.
use super::SessionKey;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::borrow::Cow;

const PREFIX: &[u8] = b"route-affinity-opening\0";

#[derive(Deserialize)]
struct Request<'a> {
    #[serde(borrow)]
    tools: &'a RawValue,
    previous_response_id: Option<&'a str>,
    thread: Option<Thread<'a>>,
    messages: Option<&'a RawValue>,
    input: Option<&'a RawValue>,
    contents: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Thread<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    role: Option<Cow<'a, str>>,
    content: Option<&'a RawValue>,
    parts: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(borrow, default, rename = "type")]
    kind: Cow<'a, str>,
    #[serde(default)]
    thought: bool,
    #[serde(borrow, default)]
    text: Cow<'a, str>,
}

// RawValue has already validated the array. Let serde find each element's
// end so we can stop at the opening without collecting the entire history.
fn items<'a, T: Deserialize<'a>>(raw: &'a RawValue) -> Option<impl Iterator<Item = T>> {
    let mut rest = raw.get().strip_prefix('[')?.strip_suffix(']')?;
    Some(std::iter::from_fn(move || {
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<T>();
        let item = stream.next()?.ok()?;
        rest = rest[stream.byte_offset()..]
            .trim_start()
            .strip_prefix(',')
            .unwrap_or_default();
        Some(item)
    }))
}

fn text_key(user_id: &str, raw: &RawValue, gemini: bool) -> Option<SessionKey> {
    if raw.get().starts_with('"') {
        #[derive(Deserialize)]
        struct Text<'a>(#[serde(borrow)] Cow<'a, str>);
        let text = serde_json::from_str::<Text>(raw.get()).ok()?;
        return SessionKey::hash(PREFIX, user_id, [text.0]);
    }
    let texts = items::<Block>(raw)?.filter_map(|block| {
        let text = if gemini {
            !block.thought && block.kind.is_empty()
        } else {
            matches!(block.kind.as_ref(), "text" | "input_text")
        };
        text.then_some(block.text)
    });
    SessionKey::hash(PREFIX, user_id, texts)
}

pub(super) fn session_key(user_id: &str, body: &[u8]) -> Option<SessionKey> {
    let request = serde_json::from_slice::<Request>(body).ok()?;
    if request
        .tools
        .get()
        .strip_prefix('[')?
        .trim_start()
        .starts_with(']')
        || request
            .previous_response_id
            .is_some_and(|id| !id.is_empty())
        || request.thread.as_ref().and_then(|t| t.kind.as_deref()) == Some("continue")
    {
        return None;
    }
    let (messages, gemini) = match (request.messages, request.input, request.contents) {
        (Some(messages), None, None) => (messages, false),
        (None, Some(input), None) if input.get().starts_with('"') => {
            return text_key(user_id, input, false);
        }
        (None, Some(input), None) => (input, false),
        (None, None, Some(contents)) => (contents, true),
        _ => return None,
    };
    items::<Message>(messages)?.find_map(|message| {
        let content = match message.role.as_deref() {
            None | Some("user") if gemini => message.parts,
            Some("user") => message.content,
            _ => None,
        }?;
        text_key(user_id, content, gemini)
    })
}
