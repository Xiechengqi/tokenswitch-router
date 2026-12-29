//! The log can be downloaded and passed on, so anything that opens an account
//! is masked here, once, whatever call site or library error it came from.
use regex::Regex;
use std::sync::LazyLock;

static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        // user:password@ in a URL, including socks5 egress addresses.
        (r"(://)[^\s/?#@]+@", "${1}***@"),
        // Query values. reqwest errors carry the whole URL.
        (r#"([?&][A-Za-z0-9_.\[\]%-]+=)[^\s&#"'()]+"#, "${1}_"),
        (r"(/bot)\d+(?::|%3A)[A-Za-z0-9_-]+", "${1}***"),
        (r"(?i)\b(bearer\s+)[a-z0-9._~+/=-]{8,}", "${1}***"),
        (
            r"\b(eyJ)[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+",
            "${1}***",
        ),
        (
            r"\b(sk-|tm_live_|ccrt_|ccsk_|ghp_|gho_|ghs_|github_pat_|re_|AIza|xai-|gsk_)[A-Za-z0-9_-]{16,}",
            "${1}***",
        ),
        (
            r#"(?i)((?:api[_-]?key|(?:access|refresh|id|auth|session)[_-]?token|(?:client|api)[_-]?secret|password|passwd)(?:=\\?["']?|\\?["']\s*:\s*\\?["']))[^\s"'\\&,;)}]+"#,
            "${1}***",
        ),
        // Enough to recognize an account by, not enough to write to it.
        (
            r"(?i)\b([a-z0-9])[a-z0-9._%+-]*(@(?:[a-z0-9-]+\.)+[a-z]{2,})",
            "${1}***${2}",
        ),
    ]
    .into_iter()
    .map(|(pattern, to)| (Regex::new(pattern).expect("log mask pattern"), to))
    .collect()
});

pub(super) fn mask(mut line: String) -> String {
    for (pattern, to) in RULES.iter() {
        if let std::borrow::Cow::Owned(masked) = pattern.replace_all(&line, *to) {
            line = masked;
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::mask;

    #[test]
    fn hides_what_opens_an_account_and_keeps_what_explains_the_error() {
        for (line, wanted) in [
            (
                "fetch failed for url (https://sub.example:8443/_share-router/logs?limit=20&key=abc)",
                "fetch failed for url (https://sub.example:8443/_share-router/logs?limit=_&key=_)",
            ),
            (
                "proxy socks5h://user:p%40ss@10.0.0.1:1080 refused",
                "proxy socks5h://***@10.0.0.1:1080 refused",
            ),
            (
                "POST https://api.telegram.org/bot123456:AA-bb_cc/sendMessage",
                "POST https://api.telegram.org/bot***/sendMessage",
            ),
            (
                "authorization: Bearer abcdefgh12345678 rejected",
                "authorization: Bearer *** rejected",
            ),
            (
                "invalid key tm_live_0123456789abcdefghij used",
                "invalid key tm_live_*** used",
            ),
            (
                r#"body={"access_token":"zzz","code":401} api_key=k1 done"#,
                r#"body={"access_token":"***","code":401} api_key=*** done"#,
            ),
            (
                r#"body="{\"password\": \"zzz\", \"code\":401}""#,
                r#"body="{\"password\": \"***\", \"code\":401}""#,
            ),
            (
                "user_email=alice@example.test share_id=s1",
                "user_email=a***@example.test share_id=s1",
            ),
        ] {
            let masked = mask(line.into());
            assert_eq!(masked, wanted);
            assert_eq!(mask(masked), wanted, "masking twice changes nothing");
        }
    }

    #[test]
    fn leaves_ordinary_lines_alone() {
        for line in [
            "2026-12-29T09:00:00.000000Z ERROR tokenswitch_router::error: internal error error_id=0a1b2c3d-0000-4000-8000-000000000001 status=500",
            "WARN tokenswitch_router::proxy: proxy request rejected path=/v1/messages?beta=_ share_id=share-1 status=503 token_id=12",
            "invalid password: must be longer; error=no such table: api_tokens",
            "ssh peer 10.0.0.8:51000 disconnected after 30.5s",
        ] {
            assert_eq!(mask(line.into()), line);
        }
    }
}
