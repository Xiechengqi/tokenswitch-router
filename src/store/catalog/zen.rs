//! Private, uncached observations. Reuse the signed catalog generation fence,
//! never its shared payload, owner identity, or background refresh machinery.
use super::*;

pub(crate) const V2: &str = "application/vnd.tokenswitch.zen-observations.v2+json";
const PATH: &str = "/_share-router/zen-observations";
static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

// Bound both the rate of signed reads and the number of outstanding
// control-plane requests. No plaintext identity or result cache.
#[derive(Default)]
pub(super) struct ReadLimit {
    seed: std::collections::hash_map::RandomState,
    actors: Mutex<HashMap<u64, (Instant, u8)>>,
}

impl ReadLimit {
    pub(super) async fn admit(&self, actor: &str, now: Instant) -> Result<(), AppError> {
        use std::hash::BuildHasher;
        const WINDOW: Duration = Duration::from_secs(10);
        let key = self.seed.hash_one(actor);
        let mut actors = self.actors.lock().await;
        actors.retain(|_, (start, _)| now.saturating_duration_since(*start) < WINDOW);
        if (actors.len() >= 1024 && !actors.contains_key(&key))
            || actors.get(&key).is_some_and(|(_, count)| *count >= 6)
        {
            return Err(AppError::RateLimited {
                message: "Zen diagnostics busy".into(),
                retry_after_secs: WINDOW.as_secs(),
            });
        }
        actors.entry(key).or_insert((now, 0)).1 += 1;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ZenQuery {
    app: String,
    expected_provider_id: String,
    model: String,
}

impl ZenQuery {
    fn valid(&self) -> bool {
        matches!(self.app.as_str(), "codex" | "claude")
            && (1..=256).contains(&self.expected_provider_id.len())
            && (1..=256).contains(&self.model.len())
            && self
                .model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
    }
}

fn unavailable() -> AppError {
    AppError::ServiceUnavailable("Zen diagnostics unavailable".into())
}

fn changed() -> AppError {
    AppError::Conflict("Share model or binding changed".into())
}

// Validate every field of the remote payload before exposing it in the dashboard.
// In particular no free-form error, raw client identifier or session can pass.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Diagnostics {
    reason: Option<String>,
    wire: Option<String>,
    runtime_ms: Option<u64>,
    queue_ms: Option<u64>,
    headers_ms: Option<u64>,
    first_output_ms: Option<u64>,
    total_ms: Option<u64>,
}

impl Diagnostics {
    fn valid(&self) -> bool {
        matches!(
            self.wire.as_deref(),
            None | Some("messages" | "chat" | "responses")
        ) && matches!(
            self.reason.as_deref(),
            None | Some(
                "usage_type"
                    | "usage_alias"
                    | "usage_cache"
                    | "usage_reasoning"
                    | "usage_total"
                    | "usage_snapshot"
                    | "usage_overflow"
                    | "context_limit"
                    | "parameter_rejected"
                    | "tool_conflict"
                    | "unsupported_event"
                    | "empty_answer"
                    | "stream_timeout"
                    | "reasoning_only"
                    | "missing_terminal"
            )
        ) && [
            self.runtime_ms,
            self.queue_ms,
            self.headers_ms,
            self.first_output_ms,
            self.total_ms,
        ]
        .into_iter()
        .flatten()
        .all(|n| n <= 86_400_000)
            && self
                .first_output_ms
                .zip(self.total_ms)
                .is_none_or(|(first, total)| first <= total)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Observation {
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Diagnostics>,
    at_ms: i64,
    client: String,
    version: Option<String>,
    surface: String,
    operation: String,
    outcome: String,
    cause: Option<String>,
    upstream_status: Option<u16>,
    attempts: u8,
    model_check: String,
    first_token_ms: Option<u64>,
    wait_until_ms: Option<i64>,
    retryable: Option<bool>,
}

impl Observation {
    fn valid(&self, app: &str) -> bool {
        let (_, version) =
            crate::models::reported_client_identity(&Some(self.client.clone()), &self.version);
        let now = Utc::now().timestamp_millis();
        self.at_ms >= now - 660_000
            && self.at_ms <= now + 60_000
            && self
                .wait_until_ms
                .is_none_or(|end| (self.at_ms - 1000..=self.at_ms + 86_400_000).contains(&end))
            && matches!(
                self.client.as_str(),
                "opencode" | "codex" | "claude-code" | "other"
            )
            && version == self.version
            && matches!(
                (app, self.surface.as_str()),
                ("claude", "messages") | ("codex", "chat" | "responses")
            )
            && matches!(self.operation.as_str(), "request" | "text" | "tool_call")
            && matches!(
                self.outcome.as_str(),
                "completed"
                    | "cancelled"
                    | "local_cooldown"
                    | "local_capacity"
                    | "preflight"
                    | "transport"
                    | "rate_limit"
                    | "access"
                    | "stream_error"
                    | "upstream_error"
                    | "incomplete"
                    | "refused"
                    | "unverified"
                    | "free_lane_gate"
                    | "free_usage_limit"
                    | "free_tier_gate"
                    | "region_rejected"
                    | "front_proxy_refused"
            )
            && matches!(
                self.model_check.as_str(),
                "unknown" | "matched" | "mismatch"
            )
            && matches!(
                self.cause.as_deref(),
                None | Some("free_lane_gate" | "access" | "rate_limit")
            )
            && self.attempts <= 2
            && (self.outcome == "local_cooldown" || self.cause.is_none())
            && ((self.outcome != "free_lane_gate"
                && self.cause.as_deref() != Some("free_lane_gate"))
                || self.retryable == Some(false))
            && (!matches!(
                self.outcome.as_str(),
                "local_cooldown" | "local_capacity" | "preflight"
            ) || self.attempts == 0)
            && self
                .upstream_status
                .is_none_or(|code| self.attempts > 0 && (100..=599).contains(&code))
            && (self.outcome != "completed"
                || (self.model_check == "matched"
                    && matches!(self.upstream_status, Some(200..=299))
                    && self.operation != "request"))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    version: u8,
    app: String,
    model: String,
    window_ms: u64,
    observations: Vec<Observation>,
}

fn validate(bytes: &[u8], query: &ZenQuery) -> Result<Value, AppError> {
    let data: Snapshot = serde_json::from_slice(bytes).map_err(|_| unavailable())?;
    if !matches!(data.version, 1 | 2)
        || data.observations.iter().any(|row| match &row.diagnostics {
            None => false,
            Some(d) => {
                data.version != 2
                    || !d.valid()
                    || (row.outcome == "completed" && d.reason.is_some())
            }
        })
        || data.window_ms != 600_000
        || data.model != query.model
        || data.app != query.app
        || data.observations.len() > 32
        || !data.observations.iter().all(|item| item.valid(&query.app))
    {
        return Err(unavailable());
    }
    serde_json::to_value(data).map_err(|_| unavailable())
}

impl AppStore {
    async fn zen_key(&self, id: &str, actor: &str, q: &ZenQuery) -> Result<Key, AppError> {
        self.ensure_not_blocked(id, actor).await?;
        if !self.user_can_invoke_share(actor, id, Some(&q.app)).await? {
            return Err(AppError::Forbidden("Share access required".into()));
        }
        let key = self
            .catalog_key(id, &q.app, None)
            .await
            .ok_or_else(unavailable)?;
        let policy: Option<crate::models::ShareProviderModelPolicy> =
            serde_json::from_str(&key.policy).map_err(|_| unavailable())?;
        use crate::models::ShareProviderModelPolicy;
        if !key.zen
            || key.provider != q.expected_provider_id
            || self.is_requested_model_blocked(id, &q.app, &q.model)
            || match policy {
                Some(ShareProviderModelPolicy::Single { upstream_model }) => {
                    upstream_model.split('(').next().map(str::trim) != Some(q.model.as_str())
                }
                Some(ShareProviderModelPolicy::Passthrough { request_filter }) => {
                    request_filter.is_some_and(|filter| !filter.allows(&q.model))
                }
                None => false,
            }
        {
            return Err(changed());
        }
        Ok(key)
    }

    pub(crate) async fn zen_observations(
        &self,
        config: &Config,
        id: &str,
        actor: &str,
        q: ZenQuery,
        diagnostics_v2: bool,
    ) -> Result<Value, AppError> {
        if !q.valid() {
            return Err(AppError::BadRequest("Invalid Zen scope".into()));
        }
        self.catalogs.zen_reads.admit(actor, Instant::now()).await?;
        let _permit = READS
            .try_acquire()
            .map_err(|_| AppError::TooManyRequests("Zen diagnostics busy".into()))?;
        let key = self.zen_key(id, actor, &q).await?;
        let secret = self
            .installation_control_secret(&key.installation)
            .await?
            .filter(|s| !s.is_empty())
            .ok_or_else(unavailable)?;
        let body = serde_json::to_vec(&json!({
            "shareId": id, "actor": actor, "app": q.app,
            "providerId": key.provider, "model": q.model, "scope": key.scope
        }))
        .map_err(|_| unavailable())?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| unavailable())?;
        let request = client
            .post(format!("{}{PATH}", config.tunnel_url(&key.domain)))
            .header(
                "accept",
                if diagnostics_v2 {
                    V2
                } else {
                    "application/json"
                },
            )
            .header("content-type", "application/json");
        let mut response =
            authorize_control_request(request, "POST", PATH, &key.installation, &secret, &body)
                .body(body)
                .send()
                .await
                .map_err(|_| unavailable())?;
        match response.status() {
            StatusCode::CONFLICT => return Err(changed()),
            StatusCode::FORBIDDEN => {
                return Err(AppError::Forbidden("Share access required".into()));
            }
            StatusCode::OK => (),
            _ => return Err(unavailable()),
        }
        if response.headers().get(SCOPE).and_then(|v| v.to_str().ok()) != Some(key.scope.as_str()) {
            return Err(changed());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
            if bytes.len() + chunk.len() > 32768 {
                return Err(unavailable());
            }
            bytes.extend_from_slice(&chunk);
        }
        let data = validate(&bytes, &q)?;
        if !diagnostics_v2 && data["version"] != 1 {
            return Err(unavailable());
        }
        if self.zen_key(id, actor, &q).await? != key {
            return Err(changed());
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn zen_observations_limit_bursts_per_actor_without_storing_identities() {
        let limit = ReadLimit::default();
        let now = Instant::now();
        for _ in 0..6 {
            limit.admit("one", now).await.unwrap();
        }
        assert!(limit.admit("one", now).await.is_err());
        limit.admit("two", now).await.unwrap();
        limit
            .admit("one", now + Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(limit.actors.lock().await.len(), 1);
    }

    #[test]
    fn zen_observations_bind_actor_model_terminal_and_shape() {
        let mut input = json!({"app":"codex","expectedProviderId":"prov","model":"m-free"});
        let q: ZenQuery = serde_json::from_value(input.clone()).unwrap();
        assert!(q.valid());
        input["actor"] = json!("other@example.test");
        assert!(serde_json::from_value::<ZenQuery>(input).is_err());
        let sample = json!({"version":1,"app":"codex","model":"m-free","windowMs":600000,"observations":[{
            "atMs":Utc::now().timestamp_millis(),"client":"opencode","surface":"chat","operation":"text",
            "outcome":"completed","modelCheck":"matched","attempts":1,"upstreamStatus":200
        }]});
        let check = |value: &Value| validate(&serde_json::to_vec(value).unwrap(), &q);
        assert!(check(&sample).is_ok());
        let mut rich = sample.clone();
        rich["observations"][0]["diagnostics"] =
            json!({"wire":"chat","firstOutputMs":100,"totalMs":125});
        assert!(check(&rich).is_err());
        rich["version"] = json!(2);
        assert!(check(&rich).is_ok());
        rich["observations"][0]["outcome"] = json!("stream_error");
        rich["observations"][0]["diagnostics"]["reason"] = json!("usage_alias");
        assert!(check(&rich).is_ok());
        for (key, value) in [
            ("reason", json!("private")),
            ("wire", json!("private")),
            ("unknown", json!("private")),
            ("totalMs", json!(99)),
            ("headersMs", json!(86400001)),
        ] {
            let mut bad = rich.clone();
            bad["observations"][0]["diagnostics"][key] = value;
            assert!(check(&bad).is_err(), "{key}");
        }
        for (name, value) in [
            ("modelCheck", json!("mismatch")),
            ("attempts", json!(0)),
            ("surface", json!("messages")),
            ("upstreamStatus", json!(429)),
            ("email", json!("private")),
            ("outcome", json!("private")),
            ("version", json!("private")),
        ] {
            let mut bad = sample.clone();
            bad["observations"][0][name] = value;
            assert!(check(&bad).is_err(), "{name}");
        }
        let mut other = sample;
        other["model"] = json!("different");
        assert!(check(&other).is_err());
    }
}
