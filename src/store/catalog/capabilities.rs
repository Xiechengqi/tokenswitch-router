//! Only declarations from the signed catalog belong here. CLI defaults never
//! become evidence for either the dashboard or another model's capabilities.
use super::*;

const FALLBACK_CONTEXT: u64 = 272_000;

pub(super) fn unverified(row: &Value) -> bool {
    row["description"] == "Model ID only. Capabilities unverified."
}

pub(crate) fn codex_defaults(doc: &mut Value) -> bool {
    let mut changed = false;
    for row in doc
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if unverified(row) {
            row["shell_type"] = json!("shell_command");
            row["input_modalities"] = json!(["text", "image"]);
            row["context_window"] = json!(FALLBACK_CONTEXT);
            changed = true;
        }
    }
    changed
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Capabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inputs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    freeform_apply_patch: Option<bool>,
}

impl Capabilities {
    fn parse(row: &Value) -> Self {
        if unverified(row) {
            return Self::default();
        }
        let field = |raw: &str, standard: &str| row.get(raw).unwrap_or(&row[standard]);
        let number = |raw, standard| field(raw, standard).as_u64().filter(|n| *n > 0);
        let strings = |field: &Value, allowed: fn(&str) -> bool| {
            let mut values = Vec::new();
            for s in field
                .as_array()?
                .iter()
                .filter_map(|v| v.get("effort").unwrap_or(v).as_str())
            {
                if allowed(s) && !values.iter().any(|v| v == s) {
                    values.push(s.to_owned());
                    if values.len() == 12 {
                        break;
                    }
                }
            }
            (!values.is_empty()).then_some(values)
        };
        let reasoning = strings(
            field("supported_reasoning_levels", "reasoningEfforts"),
            |s| {
                !s.is_empty()
                    && s.len() < 32
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            },
        );
        let default_reasoning = field("default_reasoning_level", "defaultReasoningEffort")
            .as_str()
            .filter(|s| {
                reasoning
                    .as_ref()
                    .is_some_and(|levels| levels.iter().any(|v| v == *s))
            })
            .map(str::to_owned);
        let tools = match row["shell_type"].as_str() {
            Some("disabled") => Some(false),
            shell => field("supports_tools", "supportsTools")
                .as_bool()
                .or_else(|| shell.map(|_| true))
                .or_else(|| row["supports_parallel_tool_calls"].as_bool().filter(|v| *v)),
        };
        Self {
            // max_context_window alone can be a Client compatibility fallback.
            context_window: number("context_window", "contextWindow"),
            max_output: number("max_output_tokens", "maxOutputTokens"),
            reasoning,
            default_reasoning,
            inputs: strings(field("input_modalities", "inputModalities"), |s| {
                matches!(s, "text" | "image" | "audio" | "video")
            }),
            tools,
            freeform_apply_patch: field("apply_patch_tool_type", "applyPatchToolType")
                .as_str()
                .map(|s| s == "freeform"),
        }
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        fn minimum<T: Copy + Ord>(a: &mut Option<T>, b: Option<T>) {
            if let Some(b) = b {
                *a = Some(a.map_or(b, |a| a.min(b)));
            }
        }
        fn intersect(a: &mut Option<Vec<String>>, b: &Option<Vec<String>>) {
            if let Some(b) = b {
                if let Some(a) = a {
                    a.retain(|v| b.contains(v));
                } else {
                    *a = Some(b.clone());
                }
            }
        }
        minimum(&mut self.context_window, other.context_window);
        minimum(&mut self.max_output, other.max_output);
        minimum(&mut self.tools, other.tools);
        minimum(&mut self.freeform_apply_patch, other.freeform_apply_patch);
        intersect(&mut self.inputs, &other.inputs);
        intersect(&mut self.reasoning, &other.reasoning);
        if self.default_reasoning.is_none() {
            self.default_reasoning.clone_from(&other.default_reasoning);
        }
        if let Some(levels) = &self.reasoning {
            self.default_reasoning.take_if(|v| !levels.contains(v));
        }
    }

    pub(crate) fn openai(&self, mut row: Value) -> Value {
        if let Some(n) = self.context_window {
            row["context_length"] = json!(n);
        }
        if let Some(n) = self.max_output {
            row["max_output_tokens"] = json!(n);
        }
        if let Some(inputs) = &self.inputs {
            row["input_modalities"] = json!(inputs);
        }
        row
    }

    pub(crate) fn codex(&self, id: &str) -> Value {
        let window = self.context_window.unwrap_or(FALLBACK_CONTEXT);
        let levels = self
            .reasoning
            .iter()
            .flatten()
            .map(|effort| json!({"effort":effort,"description":effort}))
            .collect::<Vec<_>>();
        let inputs = self.inputs.as_ref().map_or_else(
            || json!(["text", "image"]),
            |values| {
                json!(
                    values
                        .iter()
                        .filter(|v| matches!(v.as_str(), "text" | "image"))
                        .collect::<Vec<_>>()
                )
            },
        );
        let mut row = json!({
            "slug": id,
            "display_name": id,
            "base_instructions": "You are a coding assistant. Use the available tools to inspect the repository and complete the user's task.",
            "supported_reasoning_levels": levels,
            "shell_type": if self.tools == Some(false) { "disabled" } else { "shell_command" },
            "visibility": "list",
            "supported_in_api": true,
            "priority": 0,
            "support_verbosity": false,
            "truncation_policy": {"mode": "tokens", "limit": 10000},
            "experimental_supported_tools": [],
            "input_modalities": inputs,
            "context_window": window,
            "max_context_window": window,
            "supports_reasoning_summary_parameter": false
        });
        if let Some(level) = &self.default_reasoning {
            row["default_reasoning_level"] = json!(level);
        }
        if let Some(n) = self.max_output {
            row["max_output_tokens"] = json!(n);
        }
        if self.tools != Some(false) && self.freeform_apply_patch == Some(true) {
            row["apply_patch_tool_type"] = json!("freeform");
        }
        row
    }
}

pub(super) fn listed(row: &Value) -> Option<(&str, Capabilities)> {
    let id = model_id(row)?;
    if row["visibility"].as_str().is_some_and(|v| v != "list") || row["supported_in_api"] == false {
        return None;
    }
    Some((id, Capabilities::parse(row)))
}

pub(crate) struct ModelFacts {
    pub(super) installation: String,
    pub(super) provider: String,
    pub(super) updated: i64,
    pub(super) when: Instant,
    pub(crate) models: BTreeMap<String, Capabilities>,
}

impl Catalogs {
    pub(super) fn remember(&self, key: &Key, rows: &[Value], updated: i64, when: Instant) {
        let models = rows
            .iter()
            .filter_map(listed)
            .take(512)
            .map(|(id, caps)| (id.to_owned(), caps))
            .collect();
        // A retired Client or deleted Share may still have an in-flight refresh.
        let scopes = self.scopes.read().unwrap_or_else(|e| e.into_inner());
        if !scopes
            .get(&key.id)
            .is_some_and(|(i, s, _)| i == &key.installation && s == &key.scope)
        {
            return;
        }
        let facts = Arc::new(ModelFacts {
            installation: key.installation.clone(),
            provider: key.provider.clone(),
            updated,
            when,
            models,
        });
        self.facts
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert((key.id.clone(), key.app.clone()), facts);
    }

    pub(crate) fn facts(
        &self,
        id: &str,
        installation: &str,
        provider: &str,
        app: &str,
    ) -> Option<Arc<ModelFacts>> {
        self.facts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(id.to_owned(), app.to_owned()))
            .filter(|f| f.installation == installation && f.provider == provider)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_fallbacks_are_unknown_but_codex_can_use_local_tools() {
        for shell in ["disabled", "shell_command"] {
            let row = json!({"slug":"m","description":"Model ID only. Capabilities unverified.",
                "shell_type":shell,"input_modalities":["text"],"max_context_window":272000,
                "supported_reasoning_levels":[{"effort":"low"}],"supports_tools":false});
            assert_eq!(public_model(&row), Some(json!({"id":"m"})));
            let mut doc = json!({"models":[row,{"slug":"limited","shell_type":"disabled","input_modalities":["text"]}]});
            let limited = doc["models"][1].clone();
            assert!(codex_defaults(&mut doc));
            assert_eq!(
                doc["models"][0]["input_modalities"],
                json!(["text", "image"])
            );
            assert_eq!(doc["models"][0]["shell_type"], "shell_command");
            assert_eq!(doc["models"][0]["context_window"], 272000);
            assert_eq!(doc["models"][1], limited);
            assert_eq!(public_model(&doc["models"][0]), Some(json!({"id":"m"})));
        }
        let caps = Capabilities::parse(&json!({"max_context_window":500000}));
        assert_eq!(caps, Capabilities::default());
        assert_eq!(caps.openai(json!({"id":"m"})), json!({"id":"m"}));
    }

    #[test]
    fn conservative_merge_uses_only_declarations_and_keeps_empty_intersections() {
        let mut caps = Capabilities::parse(
            &json!({"context_window":140000,"max_output_tokens":8192,
            "input_modalities":["text","image"],"supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}],
            "default_reasoning_level":"high","apply_patch_tool_type":"freeform","shell_type":"shell_command"}),
        );
        assert_eq!(caps.codex("alias")["apply_patch_tool_type"], "freeform");
        caps.merge(&Capabilities::default());
        caps.merge(&Capabilities::parse(&json!({"contextWindow":96000,"maxOutputTokens":32000,
            "inputModalities":["text"],"reasoningEfforts":["low","medium"],"shell_type":"disabled"})));
        let row = caps.codex("alias");
        assert_eq!(row["context_window"], 96000);
        assert_eq!(row["max_context_window"], 96000);
        assert_eq!(row["max_output_tokens"], 8192);
        assert_eq!(row["input_modalities"], json!(["text"]));
        assert_eq!(
            row["supported_reasoning_levels"],
            json!([{"effort":"low","description":"low"}])
        );
        assert!(row.get("default_reasoning_level").is_none());
        assert_eq!(row["supports_reasoning_summary_parameter"], false);
        assert_eq!(row["shell_type"], "disabled");
        assert!(row.get("apply_patch_tool_type").is_none());
        assert_eq!(
            caps.openai(json!({})),
            json!({"context_length":96000,"max_output_tokens":8192,"input_modalities":["text"]})
        );
        for level in ["high", "low"] {
            caps.merge(&Capabilities::parse(&json!({"reasoningEfforts":[level]})));
        }
        assert_eq!(caps.codex("alias")["supported_reasoning_levels"], json!([]));
    }

    #[tokio::test]
    async fn visitor_recovers_expired_rows_only_under_the_current_policy_and_binding() {
        use crate::store::tests::{insert_installation, insert_share, setup_store};
        let (store, config) = setup_store("visitor-capabilities").await;
        insert_installation(&store, "inst").await;
        insert_share(&store, "inst", "share", "catalog", "active").await;
        let runtime = |policy: Value| {
            json!({"codex":{"app":"codex","kind":"test","modelPolicy":policy}}).to_string()
        };
        let update = "UPDATE shares SET app_runtimes_json=?1 WHERE share_id='share'";
        store
            .conn
            .lock()
            .await
            .execute(update, params![runtime(Value::Null)])
            .unwrap();
        store
            .catalogs
            .observe("share", "inst", Some("b".repeat(64)))
            .await;
        let key = store
            .catalog_key("share", "codex", Some("0.177.0"))
            .await
            .unwrap();
        let past = Instant::now() - Duration::from_secs(MAX_AGE + 1);
        let mut rows = vec![
            json!({"slug":"keep","context_window":82000}),
            json!({"slug":"blocked"}),
            json!({"slug":"removed"}),
        ];
        rows.extend((0..512).map(|i| json!({"slug":format!("extra-{i}")})));
        store.catalogs.remember(&key, &rows, 123, past);
        let handle = store.catalogs.slot(&key, Read::Manual).unwrap();
        handle.refresh.lock().await.value = Some(Arc::new(Catalog {
            when: past,
            body: Bytes::new(),
            updated: 123,
            filtered: vec![],
            etag: String::new(),
            models: Default::default(),
            no_thinking: Default::default(),
        }));
        let visit = || store.browser_catalog(&config, "share", None, false, true);
        let doc = visit().await.unwrap();
        let group = &doc["apps"][0];
        assert_eq!(group["state"], "stale");
        assert_eq!(group["updatedAt"], 123);
        assert_eq!(group["models"].as_array().unwrap().len(), 512);
        assert!(
            store
                .catalogs
                .market_support("share", "inst", 1, "codex", "provider-test", "keep")
                .is_none()
        );
        store
            .replace_share_requested_model_blocks(
                "share",
                "owner@example.com",
                0,
                BTreeMap::from([("codex".into(), vec!["blocked".into()])]),
            )
            .await
            .unwrap();
        store.conn.lock().await.execute(update,params![runtime(json!({"mode":"passthrough","requestFilter":{"mode":"allowlist","models":["keep","blocked"]}}))]).unwrap();
        assert_eq!(
            visit().await.unwrap()["apps"][0]["models"],
            json!([{"id":"keep","contextWindow":82000}])
        );
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE share_bindings SET provider_id='changed' WHERE share_id='share'",
                [],
            )
            .unwrap();
        assert_eq!(visit().await.unwrap()["apps"][0]["state"], "pending");
        store.catalogs.retire_installation("inst").await;
        assert!(store.catalogs.facts.read().unwrap().is_empty());
        let _ = std::fs::remove_file(&config.database.path);
    }
}
