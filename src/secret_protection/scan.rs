use super::*;
use aho_corasick::{AhoCorasick, MatchKind};
use regex::bytes::Regex;
use std::sync::LazyLock;

// Only validate anchored candidates. Ordinary prompts and base64 payloads
// never go through a whole-document regex or a JSON tree.
static PREFIX: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::builder()
        .match_kind(MatchKind::LeftmostLongest)
        .build([
            "AKIA",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "sk-proj-",
            "sk-ant-",
            "sk-",
            "sk_live_",
            "rk_live_",
            "xoxa-",
            "xoxb-",
            "xoxp-",
            "xoxr-",
            "xoxs-",
            "AIzaSy",
            "ccrt_",
            "ccsk_",
            "tm_live_",
            "-----BEGIN ",
            "base64,",
            r#""data""#,
        ])
        .unwrap()
});

static KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?-u)^(?:AKIA[A-Z0-9]{16}|gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{82}",
        r"|sk-(?:proj-|ant-)[\w-]{32,256}|sk-[\w-]{12,128}T3BlbkFJ[\w-]{12,128}",
        r"|[sr]k_live_[A-Za-z0-9]{24,128}|xox[abprs]-[A-Za-z0-9-]{24,180}",
        r"|AIzaSy[\w-]{33}|ccrt_[A-Za-z0-9]{48}|ccsk_[\w-]{43}|tm_live_[a-fA-F0-9]{64})"
    ))
    .unwrap()
});
static PEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?-u)^-----BEGIN ((?:(?:RSA|DSA|EC|OPENSSH|ENCRYPTED) )?PRIVATE KEY)-----(?:\r?\n|(?:\\r)?\\n)((?:[A-Za-z0-9+/=]+(?:\r?\n|(?:\\r)?\\n))+?)-----END ([A-Z ]+)-----"
).unwrap()
});

fn plausible(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    !s.bytes().all(|b| b == s.as_bytes()[0])
        && ![
            "example",
            "placeholder",
            "changeme",
            "replace_me",
            "your_key",
            "xxxxxxxx",
            "your_api_key",
        ]
        .iter()
        .any(|p| lower.contains(p))
}

fn detect<'a>(
    bytes: &'a [u8],
    prefix: &str,
) -> Option<(&'static str, String, std::borrow::Cow<'a, str>)> {
    use std::borrow::Cow;
    if prefix == "-----BEGIN " {
        let m = PEM.captures(&bytes[..bytes.len().min(32 * 1024)])?;
        if m[1] != m[3] {
            return None;
        }
        let body = std::str::from_utf8(&m[2]).ok()?.replace(['\r', '\n'], "");
        let body = body.replace("\\r", "").replace("\\n", "");
        return (body.len() >= 48 && plausible(&body)).then(|| {
            (
                "PEM",
                format!("PEM…{}", &body[body.len() - 4..]),
                Cow::Owned(body),
            )
        });
    }
    let raw = std::str::from_utf8(KEY.find(bytes)?.as_bytes()).ok()?;
    if bytes
        .get(raw.len())
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return None;
    }
    let suffix = &raw[prefix.len()..];
    if !plausible(suffix) {
        return None;
    }
    let kind = match prefix {
        "AKIA" => "AWS",
        "sk-ant-" => "Anthropic",
        "sk-proj-" | "sk-" => "OpenAI",
        "sk_live_" | "rk_live_" => "Stripe",
        "AIzaSy" => "Google",
        "ccrt_" | "ccsk_" | "tm_live_" => "TokenSwitch",
        p if p.starts_with("xox") => "Slack",
        _ => "GitHub",
    };
    Some((
        kind,
        format!("{prefix}…{}", &raw[raw.len() - 4..]),
        Cow::Borrowed(raw),
    ))
}

fn scan(vault: &crate::token_market::KeyVault, bytes: &[u8]) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut skip = 0;
    for m in PREFIX.find_iter(bytes) {
        if m.start() < skip {
            continue;
        }
        let prefix = std::str::from_utf8(&bytes[m.range()]).unwrap();
        if matches!(prefix, "base64," | r#""data""#) {
            let mut pos = m.end();
            if prefix != "base64," {
                let context = &bytes[m.start().saturating_sub(128)..m.start()];
                if !context.windows(6).any(|w| w == b"image/") {
                    continue;
                }
                while bytes
                    .get(pos)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b':')
                {
                    pos += 1;
                }
                if bytes.get(pos) != Some(&b'"') {
                    continue;
                }
                pos += 1;
            }
            skip = pos
                + bytes[pos..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(*b))
                    .count();
            continue;
        }
        let before = &bytes[..m.start()];
        if before
            .last()
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            && ![b"\\n", b"\\r", b"\\t"]
                .iter()
                .any(|esc| before.ends_with(*esc))
        {
            continue;
        }
        let Some((kind, masked, key)) = detect(&bytes[m.start()..], prefix) else {
            continue;
        };
        let tags = vault.exposure_tags(&key);
        if !hits.iter().any(|h: &Hit| h.tags == tags) {
            hits.push(Hit { kind, masked, tags });
            if hits.len() == LIMIT {
                break;
            }
        }
    }
    hits
}

pub(super) async fn inspect(store: &AppStore, body: Bytes) -> Result<Vec<Hit>, AppError> {
    let vault = &store.token_market_keys;
    if body.len() <= 1024 * 1024 {
        return Ok(scan(vault, &body));
    }
    let vault = vault.clone();
    tokio::task::spawn_blocking(move || scan(&vault, &body))
        .await
        .map_err(|_| AppError::Internal("request inspection unavailable".into()))
}
