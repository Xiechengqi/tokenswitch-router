//! A public notice describes accepted binding changes, never runtime observations.
use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{ShareAppProviders, ShareDescriptor, parse_share_bindings, validate_share_binding};
use crate::share_market::public_provider_type_name;

pub(super) struct Previous {
    pub bindings: Option<String>,
    pub app_type: String,
    pub provider_id: Option<String>,
    pub source: Option<String>,
}

pub(super) fn changes(
    previous: Previous,
    providers: &ShareAppProviders,
    next: &ShareDescriptor,
    reported_gemini: bool,
) -> Vec<Value> {
    let Ok(before) = parse_share_bindings(previous.bindings) else {
        return vec![];
    };
    let after = &next.bindings;
    if before == *after && !before.is_empty() {
        return vec![];
    }
    if before
        .iter()
        .chain(after)
        .any(|(app, id)| validate_share_binding(app, id).is_err())
    {
        return vec![];
    }
    let Ok(source) = previous
        .source
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
    else {
        return vec![];
    };
    let next_source = next
        .market_source
        .as_ref()
        .and_then(|s| serde_json::to_value(s).ok());
    let switched = |app: &str, old: &str, new: &str| {
        let mut change = json!({"app": app, "change": "switched"});
        if let (Some(from), Some(to)) = (
            public_provider_type_name(app, old, providers, source.as_ref()),
            public_provider_type_name(app, new, &next.app_providers, next_source.as_ref()),
        ) {
            change["from"] = from.into();
            change["to"] = to.into();
        }
        change
    };

    if before.is_empty() || after.is_empty() {
        // A first binding snapshot is a backfill. Only two legacy snapshots
        // with a known provider for the same app can establish a switch.
        if before.is_empty()
            && after.is_empty()
            && previous.app_type == next.app_type
            && let (Some(old), Some(new)) =
                (previous.provider_id.as_deref(), next.provider_id.as_deref())
            && old != new
            && validate_share_binding(&next.app_type, old).is_ok()
            && validate_share_binding(&next.app_type, new).is_ok()
        {
            return vec![switched(&next.app_type, old, new)];
        }
        return vec![];
    }

    before
        .keys()
        .chain(after.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|app| match (before.get(app), after.get(app)) {
            (Some(old), Some(new)) if old != new => Some(switched(app, old, new)),
            (None, Some(_)) => Some(json!({"app": app, "change": "added"})),
            // Router may discard an unverified Gemini ingress during normalization.
            (Some(_), None) if app == "gemini" && reported_gemini => None,
            (Some(_), None) => Some(json!({"app": app, "change": "removed"})),
            _ => None,
        })
        .collect()
}

/// Rebuild the entire public payload on both outbox writes and materialization.
/// The general market projection includes ownerEmail and a free-form shareName.
pub(super) fn chat_payload(payload: &Value, changes: &[Value]) -> Value {
    let share = payload["subdomain"]
        .as_str()
        .filter(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .unwrap_or("Share");
    let mut public = Vec::new();
    let mut sentences = Vec::new();
    for item in changes {
        let app = match item["app"].as_str() {
            Some("claude") => "Claude",
            Some("codex") => "Codex",
            Some("gemini") => "Gemini",
            _ => continue,
        };
        let name = |key: &str| {
            item[key]
                .as_str()
                .filter(|name| crate::provider_presentation::known_type_name(name, None))
        };
        let mut change = json!({"app": item["app"], "change": item["change"]});
        let sentence = match item["change"].as_str() {
            Some("added") => format!("{share}: Added {app}."),
            Some("removed") => format!("{share}: No longer offers {app}."),
            Some("switched") => match (name("from"), name("to")) {
                (Some(from), Some(to)) => {
                    change["from"] = from.into();
                    change["to"] = to.into();
                    if from == to {
                        format!("{share}: {app} moved to another {to} provider.")
                    } else {
                        format!("{share}: {app} provider changed from {from} to {to}.")
                    }
                }
                _ => format!("{share}: {app} provider changed."),
            },
            _ => continue,
        };
        public.push(change);
        sentences.push(sentence);
    }
    json!({"marketKind": "share", "subdomain": share, "changes": public, "summary": sentences.join(" ")})
}
