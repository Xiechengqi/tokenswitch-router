//! One name per subscription tier. Clients report the provider's raw value
//! (`prolite`), a label (`ChatGPT Pro 5x`), or both in different fields.
use crate::models::{ShareAppProvider, ShareUpstreamProvider, ShareUpstreamQuota};

const MAX_LEN: usize = 48;

/// Tiers offered for a budget before any Share has shown them.
pub(super) const WELL_KNOWN: &[(&str, &str)] = &[
    ("codex_oauth", "plus"),
    ("codex_oauth", "pro_5x"),
    ("codex_oauth", "pro_20x"),
    ("claude_oauth", "pro"),
    ("claude_oauth", "max_5x"),
    ("claude_oauth", "max_20x"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub key: String,
    pub label: String,
    /// False when the Router only repeats what the provider said.
    pub recognized: bool,
}

/// API keys are billed per call; there is no subscription behind them.
pub(crate) fn is_subscription(provider_type: &str) -> bool {
    !matches!(
        provider_type,
        "" | "claude"
            | "codex"
            | "gemini"
            | "openrouter"
            | "aws_bedrock"
            | "nvidia"
            | "deepseek_api"
            | "opencode_zen"
            | "cursor_apikey"
    )
}

pub(crate) fn provider_type(raw: &str) -> String {
    match words(raw).join("_").as_str() {
        "claude_auth" => "claude_oauth".into(),
        other => other.into(),
    }
}

fn words(raw: &str) -> Vec<String> {
    raw.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub(crate) fn parse(provider_type: &str, raw: &str) -> Option<Plan> {
    let text = raw.trim();
    // Some Clients put an account name or an error sentence in this field.
    if text.is_empty() || text.len() > MAX_LEN || text.contains('@') || text.starts_with('{') {
        return None;
    }
    let mut parts = words(text);
    let product: &[&str] = match provider_type {
        "codex_oauth" => &["default", "chatgpt", "openai"],
        "claude_oauth" => &["default", "claude"],
        _ => &[],
    };
    while parts.len() > 1 && product.contains(&parts[0].as_str()) {
        parts.remove(0);
    }
    let slug = parts.join("_");
    let known = match (provider_type, slug.as_str()) {
        ("codex_oauth", "free") => ("free", "ChatGPT Free"),
        ("codex_oauth", "go") => ("go", "ChatGPT Go"),
        ("codex_oauth", "plus") => ("plus", "ChatGPT Plus"),
        ("codex_oauth", "prolite" | "pro_lite" | "pro_5x") => ("pro_5x", "ChatGPT Pro 5x"),
        ("codex_oauth", "pro" | "pro_20x") => ("pro_20x", "ChatGPT Pro 20x"),
        ("codex_oauth", "team") => ("team", "ChatGPT Team"),
        ("codex_oauth", "business" | "self_serve_business" | "self_serve_business_usage_based") => {
            ("business", "ChatGPT Business")
        }
        ("codex_oauth", "enterprise" | "hc" | "enterprise_cbp_usage_based") => {
            ("enterprise", "ChatGPT Enterprise")
        }
        ("codex_oauth", "edu" | "education" | "edu_plus" | "edu_pro") => ("edu", "ChatGPT Edu"),
        ("claude_oauth", "free") => ("free", "Claude Free"),
        ("claude_oauth", "pro") => ("pro", "Claude Pro"),
        ("claude_oauth", "max") => ("max", "Claude Max"),
        ("claude_oauth", "max_5x") => ("max_5x", "Claude Max 5x"),
        ("claude_oauth", "max_20x") => ("max_20x", "Claude Max 20x"),
        ("claude_oauth", "team") => ("team", "Claude Team"),
        ("claude_oauth", "enterprise") => ("enterprise", "Claude Enterprise"),
        ("grok_oauth", "free") => ("free", "Grok Free"),
        ("grok_oauth", "business") => ("business", "Grok Business"),
        ("grok_oauth", "enterprise") => ("enterprise", "Grok Enterprise"),
        ("grok_oauth", "grokpro" | "grok_pro" | "supergrok") => ("supergrok", "SuperGrok"),
        ("grok_oauth", "supergroklite" | "supergrok_lite") => ("supergrok_lite", "SuperGrok Lite"),
        ("grok_oauth", "supergrokplus" | "supergrok_plus") => ("supergrok_plus", "SuperGrok Plus"),
        ("grok_oauth", "supergrokheavy" | "supergrok_heavy") => {
            ("supergrok_heavy", "SuperGrok Heavy")
        }
        (_, "") => return None,
        _ => {
            return Some(Plan {
                key: slug,
                label: text.to_string(),
                // Only these three have a list of tiers to compare against.
                recognized: !matches!(provider_type, "codex_oauth" | "claude_oauth" | "grok_oauth"),
            });
        }
    };
    Some(Plan {
        key: known.0.into(),
        label: known.1.into(),
        recognized: true,
    })
}

/// A plan next to a failed quota read may be an error message.
fn quota_plan(quota: Option<&ShareUpstreamQuota>) -> Option<&str> {
    quota
        .filter(|q| {
            matches!(
                q.status.to_ascii_lowercase().as_str(),
                "" | "ok" | "success" | "valid"
            )
        })?
        .plan
        .as_deref()
}

/// The tier of the account serving one App, in the order routing already uses.
pub(crate) fn of_account(
    provider_type: &str,
    runtime: Option<&ShareUpstreamProvider>,
    provider: Option<&ShareAppProvider>,
) -> Option<Plan> {
    [
        runtime.and_then(|r| r.subscription_level.as_deref()),
        provider.and_then(|p| p.subscription_level.as_deref()),
        runtime.and_then(|r| quota_plan(r.quota.as_ref())),
        provider.and_then(|p| quota_plan(p.quota.as_ref())),
    ]
    .into_iter()
    .flatten()
    .find_map(|raw| parse(provider_type, raw))
}
