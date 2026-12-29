use super::policy::{DetectionMode, routing_agent};
use super::*;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use std::path::{Path, PathBuf};

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    map
}

#[test]
fn agent_key_parses_exact_keys_case_insensitively() {
    for key in AgentKey::ALL {
        assert_eq!(AgentKey::parse(key.as_str()), Some(key));
        assert_eq!(
            AgentKey::parse(&format!("  {}  ", key.as_str().to_uppercase())),
            Some(key)
        );
        assert_eq!(AgentKey::ALL[key.index()], key);
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(json, format!("\"{}\"", key.as_str()));
        assert_eq!(serde_json::from_str::<AgentKey>(&json).unwrap(), key);
    }
    for raw in ["", "claude", "claude_code", "gemini", "open-code", "*"] {
        assert_eq!(AgentKey::parse(raw), None, "{raw:?}");
    }
}

#[test]
fn path_template_drops_query_trailing_slash_and_gemini_model() {
    assert_eq!(path_template("/v1/messages?beta=true"), "/v1/messages");
    assert_eq!(path_template("/v1/models/"), "/v1/models");
    assert_eq!(path_template("/"), "/");
    assert_eq!(
        path_template("/v1beta/models/gemini-3-pro:streamGenerateContent?alt=sse"),
        "/v1beta/models/<model>:streamGenerateContent"
    );
    assert_eq!(
        path_template("/gemini/v1beta/models/tuned/a:b:generateContent"),
        "/gemini/v1beta/models/<model>:generateContent"
    );
    // A model list or a model without a method keeps its segment.
    assert_eq!(path_template("/v1beta/models"), "/v1beta/models");
    assert_eq!(
        path_template("/v1beta/models/gemini-3-pro"),
        "/v1beta/models/gemini-3-pro"
    );
}

#[test]
fn fingerprint_stage_is_skipped_when_mode_is_off() {
    let claude = [
        ("user-agent", "claude-cli/2.1.329 (external, cli)"),
        ("x-app", "cli"),
    ];
    let map = headers(&claude);
    let off = detect_agent_with(Some("claude"), "/v1/messages", &map, false);
    assert_eq!(off, AgentDetection::none());
    let on = detect_agent_with(Some("claude"), "/v1/messages", &map, true);
    assert_eq!(on.agent, Some(AgentKey::ClaudeCode));
}

#[test]
fn routing_agent_follows_the_owner_mode() {
    let fingerprint = AgentDetection {
        agent: Some(AgentKey::Codex),
        variant: None,
        conflict: false,
        signals: Vec::new(),
    };
    for mode in [
        DetectionMode::Off,
        DetectionMode::Observe,
        DetectionMode::Route,
    ] {
        assert_eq!(routing_agent(mode, &AgentDetection::none()), None);
    }
    assert_eq!(routing_agent(DetectionMode::Off, &fingerprint), None);
    assert_eq!(routing_agent(DetectionMode::Observe, &fingerprint), None);
    assert_eq!(
        routing_agent(DetectionMode::Route, &fingerprint),
        Some(AgentKey::Codex)
    );
}

#[test]
fn detection_runtime_counts_disjoint_outcomes() {
    let runtime = policy::AgentDetectRuntime::new(policy::PolicySnapshot {
        mode: DetectionMode::Observe,
        version: 1,
        updated_by: None,
        updated_at: "2026-11-30T00:00:00Z".into(),
    });
    let detection = AgentDetection {
        agent: Some(AgentKey::Pi),
        variant: None,
        conflict: false,
        signals: Vec::new(),
    };
    runtime.record(&detection);
    runtime.record(&AgentDetection::none());
    runtime.record(&AgentDetection {
        conflict: true,
        ..AgentDetection::none()
    });
    let view = runtime.counters();
    assert_eq!(view.total, 3);
    assert_eq!(view.unidentified, 1);
    assert_eq!(view.conflicts, 1);
    let pi = view
        .by_agent
        .iter()
        .find(|count| count.agent_key == AgentKey::Pi)
        .unwrap();
    assert_eq!(pi.detected, 1);
    assert_eq!(view.by_agent.len(), AgentKey::ALL.len());

    // Only a newer policy version replaces the snapshot.
    let mut older = runtime.policy();
    older.mode = DetectionMode::Route;
    runtime.install(older.clone());
    assert_eq!(runtime.mode(), DetectionMode::Observe);
    older.version = 2;
    runtime.install(older);
    assert_eq!(runtime.mode(), DetectionMode::Route);
}

#[test]
fn header_pairs_and_header_map_agree() {
    let pairs = vec![
        (
            "user-agent".to_string(),
            "pi/1.7.0 (linux; node/v22.11.0; x64)".to_string(),
        ),
        ("x-stainless-lang".to_string(), "js".to_string()),
        ("x-stainless-runtime".to_string(), "node".to_string()),
    ];
    let map = headers(
        &pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
    );
    let from_pairs = detect_agent(Some("claude"), "/v1/messages", &HeaderPairs(&pairs));
    let from_map = detect_agent(Some("claude"), "/v1/messages", &map);
    assert_eq!(from_pairs, from_map);
    assert_eq!(from_map.agent, Some(AgentKey::Pi));
}

// Boundary cases derived from the official OpenCode 1.19.6 and 2.7.0
// requests captured locally on 2026-12-29.
#[test]
fn opencode_version_and_parent_headers_keep_their_own_variants() {
    let detect = |ua, extra: &[(&str, &str)]| {
        let mut map = headers(extra);
        map.insert("user-agent", HeaderValue::from_str(ua).unwrap());
        map.insert(
            "x-opencode-session-id",
            HeaderValue::from_static("session-placeholder"),
        );
        detect_agent(Some("codex"), "/v1/responses", &map)
    };
    let ua = "opencode/1.19.6-beta.1";
    let main = detect(ua, &[]);
    assert_eq!(main.agent, Some(AgentKey::OpenCode));
    assert_eq!(main.variant, None);
    assert!(!main.conflict);
    for name in ["x-parent-session-id", "x-opencode-parent-session-id"] {
        let child = detect(ua, &[(name, "parent-placeholder")]);
        assert_eq!(child.agent, Some(AgentKey::OpenCode));
        assert_eq!(child.variant.as_deref(), Some("subagent"));
        assert_eq!(
            child.signals,
            ["user-agent:opencode", "x-opencode-session-id", name]
        );
    }
    let ua = "opencode/latest/2.7.0/cli";
    let old_parent = ("x-parent-session-id", "parent-placeholder");
    assert_eq!(detect(ua, &[old_parent]).variant.as_deref(), Some("cli"));
    let child = detect(
        ua,
        &[
            old_parent,
            ("x-session-affinity", "affinity-placeholder"),
            ("x-opencode-parent-session-id", "parent-placeholder"),
        ],
    );
    assert_eq!(child.variant.as_deref(), Some("cli+subagent"));
    assert_eq!(
        child.signals,
        [
            "user-agent:opencode",
            "x-opencode-session-id",
            "x-session-affinity",
            "x-opencode-parent-session-id"
        ]
    );
}

#[test]
fn rules_never_read_values_outside_the_whitelist() {
    // Non-whitelisted headers are checked by presence only; a debug assertion
    // in `rules::value` fires on any other read. Run every rule against a
    // request carrying all known presence-only headers.
    let map = headers(&[
        ("user-agent", "claude-cli/2.1.329 (external, cli)"),
        ("x-app", "cli"),
        ("x-claude-code-session-id", "s"),
        ("originator", "codex_cli_rs"),
        ("session-id", "s"),
        ("thread-id", "t"),
        ("x-grok-client-identifier", "grok-shell"),
        ("x-grok-conv-id", "c"),
        ("x-opencode-session-id", "o"),
        ("x-session-affinity", "a"),
        ("x-opencode-parent-session-id", "p"),
        ("x-stainless-lang", "js"),
        ("x-stainless-runtime", "node"),
    ]);
    for app in ["claude", "codex", "gemini"] {
        for path in ["/v1/messages", "/v1/responses", "/v1beta/models"] {
            let _ = detect_agent(Some(app), path, &map);
        }
    }
    let _ = detect_agent(None, "/", &map);
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureCase {
    source: String,
    app_type: Option<String>,
    path: String,
    headers: Vec<(String, String)>,
    expected: FixtureExpected,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureExpected {
    agent: Option<AgentKey>,
    #[serde(default, deserialize_with = "expected_variant")]
    variant: Option<Option<String>>,
    #[serde(default)]
    conflict: Option<bool>,
}

// An omitted variant is unspecified. An explicit null requires no variant.
fn expected_variant<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

fn fixture_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            fixture_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "json") {
            out.push(path);
        }
    }
}

/// Every case under `tests/fixtures/agent_detect` (plan §9 item 5), including
/// cases exported from capture sessions. Paths go through the same template
/// step as live requests and audit samples, and header names are lowercased
/// as the redactor stores them.
#[test]
fn fixtures_detect_the_expected_agent() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent_detect");
    let mut files = Vec::new();
    fixture_files(&root, &mut files);
    files.sort();
    assert!(
        !files.is_empty(),
        "no fixtures found under {}",
        root.display()
    );
    let mut covered = std::collections::BTreeSet::new();
    let mut failures = Vec::new();
    let mut total = 0;
    for file in &files {
        let raw = std::fs::read_to_string(file).unwrap();
        let cases: Vec<FixtureCase> = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        for (index, case) in cases.iter().enumerate() {
            total += 1;
            assert!(
                !case.source.trim().is_empty(),
                "{}#{index}: source",
                file.display()
            );
            let pairs: Vec<(String, String)> = case
                .headers
                .iter()
                .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
                .collect();
            let detection = detect_agent(
                case.app_type.as_deref(),
                &path_template(&case.path),
                &HeaderPairs(&pairs),
            );
            let label = format!(
                "{}#{index} ({})",
                file.strip_prefix(&root).unwrap_or(file).display(),
                case.note.as_deref().unwrap_or(&case.source)
            );
            if detection.agent != case.expected.agent {
                failures.push(format!(
                    "{label}: agent {:?}, expected {:?} (signals {:?})",
                    detection.agent, case.expected.agent, detection.signals
                ));
                continue;
            }
            if let Some(agent) = detection.agent {
                covered.insert(agent);
            }
            if let Some(variant) = &case.expected.variant {
                if &detection.variant != variant {
                    failures.push(format!(
                        "{label}: variant {:?}, expected {variant:?}",
                        detection.variant
                    ));
                }
            }
            if let Some(conflict) = case.expected.conflict {
                if detection.conflict != conflict {
                    failures.push(format!(
                        "{label}: conflict {}, expected {conflict}",
                        detection.conflict
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {total} fixture cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Every Agent has at least one positive fingerprint case.
    for agent in AgentKey::ALL {
        assert!(covered.contains(&agent), "no fixture detects {agent}");
    }
}

#[test]
fn display_agent_prefers_the_unified_host_detection() {
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(DetectedAgent(Some(AgentKey::OpenCode)));
    let native = headers(&[("user-agent", "freehand/0.1.5")]);
    assert_eq!(
        display_agent(&extensions, Some("codex"), "/v1/responses", &native, true),
        Some(AgentKey::OpenCode)
    );

    // A resolved "unknown" stays unknown rather than being re-detected.
    let mut unknown = axum::http::Extensions::new();
    unknown.insert(DetectedAgent(None));
    assert_eq!(
        display_agent(&unknown, Some("codex"), "/v1/responses", &native, true),
        None
    );
}

#[test]
fn display_agent_respects_mode_and_ignores_retired_header() {
    let empty = axum::http::Extensions::new();
    let map = headers(&[
        ("x-tokenswitch-agent", "codex"),
        ("user-agent", "freehand/0.1.5"),
    ]);
    assert_eq!(
        display_agent(&empty, Some("codex"), "/v1/responses", &map, false),
        None
    );
    assert_eq!(
        display_agent(&empty, Some("codex"), "/v1/responses", &map, true),
        Some(AgentKey::FreeHand)
    );
}

#[test]
fn freehand_records_session_affinity_only_as_a_signal() {
    let ua = ("user-agent", "freehand/0.1.5");
    let with_session = detect_agent(
        Some("codex"),
        "/v1/responses",
        &headers(&[ua, ("session_id", "3f2a8c1e-5b7d-4e9a-8c21-6d4f0b9a7e13")]),
    );
    assert_eq!(with_session.agent, Some(AgentKey::FreeHand));
    assert_eq!(with_session.variant.as_deref(), Some("responses"));
    assert!(with_session.signals.contains(&"session_id".to_string()));
    // The value is never copied into the signals.
    assert!(
        !with_session
            .signals
            .iter()
            .any(|signal| signal.contains("3f2a8c1e"))
    );

    let without = detect_agent(Some("codex"), "/v1/responses", &headers(&[ua]));
    assert_eq!(without.agent, Some(AgentKey::FreeHand));
    assert!(!without.signals.contains(&"session_id".to_string()));

    // Claude models go through the Anthropic SDK and stay unidentified.
    let claude = detect_agent(Some("claude"), "/v1/messages", &headers(&[ua]));
    assert_eq!(claude.agent, None);
    assert!(!claude.conflict);
}
