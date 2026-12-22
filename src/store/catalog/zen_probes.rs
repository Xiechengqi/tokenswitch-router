//! One-shot Zen connection tests use the Client's exact probe. The browser
//! only returns a selection ID. Never publish this list as a scheduled probe.
use super::*;
use crate::models::{ProviderModelProbe, ShareProviderModelPolicy};

static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(12);

#[derive(Serialize)]
struct Choice {
    id: String,
    probe: ProviderModelProbe,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ZenTestProbes {
    provider_id: String,
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reply {
    zen_test_probes: Vec<ProviderModelProbe>,
}

fn changed() -> AppError {
    AppError::Conflict("Zen test models unavailable or changed. Reload the model list or configure a test model on the Client.".into())
}

// A catalog entry may describe one short text probe only. The shared
// validator checks model, method, path, stream mode and credential fields.
fn bounded_text_probe(app: &str, probe: &ProviderModelProbe) -> bool {
    let (items, budget) = match app {
        "claude" => ("messages", "max_tokens"),
        "codex" => ("input", "max_output_tokens"),
        _ => return false,
    };
    let body = &probe.body;
    let Some([item]) = body[items].as_array().map(Vec::as_slice) else {
        return false;
    };
    probe.stream
        && body.as_object().is_some_and(|o| o.len() == 4)
        && body[budget].as_u64() == Some(256)
        && item.as_object().is_some_and(|o| o.len() == 2)
        && item["role"] == "user"
        && item["content"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
}

impl ZenTestProbes {
    fn from_signed_catalog(
        key: &Key,
        bytes: &[u8],
        blocked: impl Fn(&str) -> bool,
    ) -> Result<Self, AppError> {
        let reply: Reply = serde_json::from_slice(bytes).map_err(|_| changed())?;
        let policy: ShareProviderModelPolicy =
            serde_json::from_str(&key.policy).map_err(|_| changed())?;
        let ShareProviderModelPolicy::Passthrough { request_filter } = policy else {
            return Err(changed());
        };
        if !key.zen || reply.zen_test_probes.len() > 512 {
            return Err(changed());
        }
        let mut choices = Vec::new();
        let mut seen = HashSet::new();
        for probe in reply.zen_test_probes {
            let model = &probe.wire_model;
            if !(1..=256).contains(&model.len())
                || !model
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
                || model != &probe.requested_model
                || !seen.insert(model.clone())
                || !bounded_text_probe(&key.app, &probe)
                || validate_provider_model_probe(&key.app, &probe).is_err()
            {
                return Err(changed());
            }
            if blocked(model) || request_filter.as_ref().is_some_and(|f| !f.allows(model)) {
                continue;
            }
            let scope = serde_json::to_vec(&(key, &probe)).map_err(|_| changed())?;
            choices.push(Choice {
                id: format!("{:x}", Sha256::digest(scope)),
                probe,
            });
        }
        Ok(Self {
            provider_id: key.provider.clone(),
            choices,
        })
    }

    pub(crate) fn select(self, provider: &str, id: &str) -> Result<ProviderModelProbe, AppError> {
        if self.provider_id != provider {
            return Err(changed());
        }
        self.choices
            .into_iter()
            .find(|c| c.id == id)
            .map(|c| c.probe)
            .ok_or_else(changed)
    }
}

impl AppStore {
    async fn zen_test_key(&self, id: &str, actor: &str, app: &str) -> Result<Key, AppError> {
        self.ensure_not_blocked(id, actor).await?;
        if !self.user_can_invoke_share(actor, id, Some(app)).await? {
            return Err(AppError::Forbidden("Share access required".into()));
        }
        let key = self.catalog_key(id, app, None).await.ok_or_else(changed)?;
        if !key.zen
            || !matches!(
                serde_json::from_str(&key.policy),
                Ok(ShareProviderModelPolicy::Passthrough { .. })
            )
        {
            return Err(changed());
        }
        Ok(key)
    }

    // Re-read the signed catalog on submit. An obsolete ID must never cause a
    // generation, including when the same model is rebound to a new provider.
    pub(crate) async fn zen_test_probes(
        &self,
        config: &Config,
        id: &str,
        actor: &str,
        app: &str,
    ) -> Result<ZenTestProbes, AppError> {
        if !matches!(app, "codex" | "claude") {
            return Err(AppError::BadRequest("Invalid Zen App".into()));
        }
        self.catalogs
            .zen_probe_reads
            .admit(actor, Instant::now())
            .await?;
        let _permit = READS
            .try_acquire()
            .map_err(|_| AppError::TooManyRequests("Zen test models busy".into()))?;
        let key = self.zen_test_key(id, actor, app).await?;
        let bytes = timeout(
            Duration::from_secs(15),
            self.signed_catalog_bytes(config, &key, CatalogRead::ZenProbes),
        )
        .await
        .map_err(|_| AppError::ServiceUnavailable("Zen catalog timeout".into()))?
        .map_err(|transient| {
            if transient {
                AppError::ServiceUnavailable("Zen test model catalog unavailable".into())
            } else {
                changed()
            }
        })?;
        let result = ZenTestProbes::from_signed_catalog(&key, &bytes, |m| {
            self.is_requested_model_blocked(id, app, m)
        })?;
        if self.zen_test_key(id, actor, app).await? != key {
            return Err(changed());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(app: &str) -> Key {
        Key {
            id: "test".into(),
            installation: "local".into(),
            domain: "one--two".into(),
            scope: "current".into(),
            revision: 1,
            provider: "zen".into(),
            app: app.into(),
            version: None,
            blocks: 0,
            policy: json!({"mode":"passthrough"}).to_string(),
            zen: true,
        }
    }

    fn sample(app: &str) -> Value {
        let mut probe = json!({"apiType":"openai","requestedModel":"m-free","wireModel":"m-free",
            "method":"POST","path":"/v1/responses","stream":true,"responseMode":"responses_sse",
            "body":{"stream":true,"model":"m-free","max_output_tokens":256,"input":[{"role":"user","content":"ping"}]},
            "payloadRevision":2,"healthFingerprint":"a".repeat(64)});
        if app == "claude" {
            probe["apiType"] = json!("anthropic");
            probe["path"] = json!("/v1/messages");
            probe["responseMode"] = json!("anthropic_sse");
            probe["body"] = json!({"model":"m-free","stream":true,"max_tokens":256,"messages":[{"role":"user","content":"ping"}]});
        }
        json!({"zenTestProbes":[probe]})
    }

    #[test]
    fn zen_test_choices_are_scoped_filtered_and_use_the_signed_payload() {
        for app in ["claude", "codex"] {
            let mut k = key(app);
            let value = sample(app);
            let bytes = serde_json::to_vec(&value).unwrap();
            let load = |k: &Key| ZenTestProbes::from_signed_catalog(k, &bytes, |_| false).unwrap();
            let result = load(&k);
            let id = result.choices[0].id.clone();
            assert_eq!(
                result.select("zen", &id).unwrap().body,
                value["zenTestProbes"][0]["body"]
            );
            assert!(load(&k).select("other", &id).is_err());
            assert!(load(&k).select("zen", "m-free").is_err());
            k.scope = "new".into();
            assert!(load(&k).select("zen", &id).is_err());
            assert!(
                ZenTestProbes::from_signed_catalog(&k, &bytes, |_| true)
                    .unwrap()
                    .choices
                    .is_empty()
            );
            k.policy = json!({"mode":"single","upstreamModel":"m-free"}).to_string();
            assert!(ZenTestProbes::from_signed_catalog(&k, &bytes, |_| false).is_err());
        }
    }
    #[test]
    fn zen_test_choices_reject_legacy_catalog_and_invalid_templates() {
        let check = |v: Value| {
            ZenTestProbes::from_signed_catalog(
                &key("codex"),
                &serde_json::to_vec(&v).unwrap(),
                |_| false,
            )
            .is_err()
        };
        assert!(check(json!({"data":[{"id":"m-free"}]})));
        assert!(check(sample("claude")));
        for (field, value) in [
            ("max_output_tokens", json!(8192)),
            ("tools", json!([])),
            ("input", json!([{"role":"system","content":"ping"}])),
            (
                "input",
                json!([{"role":"user","content":[{"type":"input_image"}]}]),
            ),
        ] {
            let mut invalid = sample("codex");
            invalid["zenTestProbes"][0]["body"][field] = value;
            assert!(check(invalid));
        }
        for (name, value) in [
            ("path", json!("/v1/chat/completions")),
            ("stream", json!(false)),
            ("wireModel", json!("other")),
            ("headers", json!({})),
        ] {
            let mut s = sample("codex");
            s["zenTestProbes"][0][name] = value;
            assert!(check(s));
        }
    }
}
