//! Model discovery shares admission and catalogs with the selected API.
//! Only an in-process extension carries a gateway selection into a Share.
use super::*;
use axum::http::{Method, request::Parts};
use serde_json::json;

#[derive(Clone, Copy, PartialEq)]
enum Hint {
    Default,
    Header,
    Fixed,
}

#[derive(Clone)]
pub(crate) struct ModelList {
    pub(crate) app: &'static str,
    hint: Hint,
    id: Option<String>,
    openai: bool,
    next: bool,
    version: Option<String>,
    bound: bool,
    native_gemini: bool,
}

// A literal or encoded action belongs to the inference handler.
fn resource(path: &str) -> Option<(bool, Option<String>)> {
    let path = path.trim_end_matches('/');
    for base in [
        "/v1/models",
        "/v1beta/models",
        "/gemini/v1beta/models",
        "/gemini/v1/models",
    ] {
        let Some(rest) = path.strip_prefix(base) else {
            continue;
        };
        let native = base != "/v1/models";
        if rest.is_empty() {
            return Some((native, None));
        }
        let id = percent_encoding::percent_decode_str(rest.strip_prefix('/')?)
            .decode_utf8()
            .ok()?;
        if id.is_empty() || id.contains(':') || id.chars().any(char::is_control) {
            return None;
        }
        return Some((native, Some(id.into_owned())));
    }
    None
}

pub(super) fn is_path(path: &str) -> bool {
    resource(path).is_some()
}

impl ModelList {
    pub(super) fn request(parts: &Parts) -> Option<Self> {
        if parts.method != Method::GET {
            return None;
        }
        Self::parse(parts.uri.path_and_query()?.as_str(), &parts.headers)
    }

    pub(crate) fn parse(uri: &str, headers: &HeaderMap) -> Option<Self> {
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let (native_gemini, id) = resource(path)?;
        let mut explicit = None;
        let mut version = None;
        let mut next = false;
        let mut bound = false;
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                "app" if !native_gemini => {
                    explicit = Some(match (explicit, value.as_ref()) {
                        (None, "claude") => "claude",
                        (None, "codex") => "codex",
                        (None, "gemini") => "gemini",
                        _ => "", // Never guess a binding for an invalid or repeated app.
                    });
                }
                "client_version" if !value.trim().is_empty() => version = Some(value.into_owned()),
                "after_id" | "pageToken" => next = true,
                "expectedShareId" | "expectedProviderId" => bound = true,
                _ => {}
            }
        }
        let anthropic =
            headers.contains_key("anthropic-version") || headers.contains_key("x-api-key");
        let google = headers.contains_key("x-goog-api-key");
        let (app, hint) = if native_gemini {
            ("gemini", Hint::Fixed)
        } else if let Some(app) = explicit {
            (app, Hint::Fixed)
        } else if version.is_some() {
            ("codex", Hint::Fixed)
        } else if anthropic {
            ("claude", Hint::Header)
        } else if google {
            ("gemini", Hint::Header)
        } else {
            ("codex", Hint::Default)
        };
        Some(Self {
            app,
            hint,
            id,
            next,
            bound,
            native_gemini,
            version: version.filter(|_| app == "codex"),
            openai: explicit.is_some() && !anthropic && !google,
        })
    }

    // Only a direct Share may correct a header hint. A wildcard dispatch
    // carries the already resolved API and must never choose again.
    pub(super) fn with_apps(mut self, apps: &[&'static str], direct: bool) -> Self {
        if let [only] = apps
            && self.app != *only
            && (self.hint == Hint::Default || direct && self.hint == Hint::Header)
        {
            self.app = only;
            // Google tools use their own path or key header. Whatever reads
            // this address without either expects the common list.
            self.openai |= *only == "gemini";
        }
        self
    }

    pub(super) async fn direct(mut self, store: &AppStore, id: &str) -> Result<Self, AppError> {
        if self.hint != Hint::Fixed {
            let conn = store.conn.lock().await;
            let mut stmt = conn.prepare(
                "SELECT b.app_type FROM share_bindings b JOIN shares s ON b.share_id=s.share_id
                 WHERE s.share_id=?1 AND CASE b.app_type WHEN 'claude' THEN s.enabled_claude
                 WHEN 'codex' THEN s.enabled_codex WHEN 'gemini' THEN s.enabled_gemini END=1",
            )?;
            let apps = stmt
                .query_map(crate::db::params![id], |row| {
                    Ok(match row.get::<_, String>(0)?.as_str() {
                        "claude" => "claude",
                        "gemini" => "gemini",
                        _ => "codex",
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            self = self.with_apps(&apps, true);
        }
        Ok(self)
    }

    // Keep the Client's two Codex compatibility classes. Binding assertions
    // are checked by the Client, never satisfied from a shared cache.
    pub(crate) fn cache_variant(&self) -> Option<Option<&'static str>> {
        if self.bound || self.app.is_empty() {
            return None;
        }
        let Some(version) = &self.version else {
            return Some(None);
        };
        let mut parts = version.trim_start_matches('v').split('.');
        let major = parts.next()?.parse::<u32>().ok()?;
        let minor = parts.next()?.parse::<u32>().ok()?;
        parts.next()?.parse::<u32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Some(if (major, minor) >= (0, 177) {
            "0.177.0"
        } else {
            "0.176.0"
        }))
    }

    pub(super) fn client_path(&self, uri: &axum::http::Uri) -> String {
        // Ask older Clients for the complete list, including for single IDs.
        if self.native_gemini && !self.bound {
            return "/v1beta/models".into();
        }
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        if self.app != "codex" {
            q.append_pair("app", self.app);
        }
        if let Some(version) = &self.version {
            q.append_pair("client_version", version);
        }
        for (k, v) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
            if matches!(k.as_ref(), "expectedShareId" | "expectedProviderId") {
                q.append_pair(&k, &v);
            }
        }
        let query = q.finish();
        if query.is_empty() {
            "/v1/models".into()
        } else {
            format!("/v1/models?{query}")
        }
    }

    fn format(&self) -> &'static str {
        if self.openai { "codex" } else { self.app }
    }

    fn unavailable(&self) -> Response {
        let mut r = refusals::response(StatusCode::SERVICE_UNAVAILABLE.into_response(), self.format(),
            "model_list_unavailable",
            "The model list for this Share is temporarily unavailable. You can still make calls. Please try again later. 暂时读不到这份 Share 的模型列表，不影响调用，请稍后再试。".into(), json!({}));
        r.headers_mut().remove("x-should-retry");
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        r
    }

    fn render(&self, mut doc: Value, headers: &HeaderMap, methods: &[&str]) -> Response {
        let manifest = self.version.is_some() && doc["models"].is_array();
        let gemini = self.format() == "gemini";
        let key = if doc["data"].is_array() {
            "data"
        } else {
            "models"
        };
        let Some(rows) = doc[key].as_array_mut() else {
            return self.unavailable();
        };
        if self.next && self.id.is_none() {
            rows.clear();
        }
        if !manifest {
            for row in rows.iter_mut() {
                let Some(id) = row["id"].as_str() else {
                    continue;
                };
                if gemini {
                    let id = id.strip_prefix("models/").unwrap_or(id);
                    let mut model = json!({
                        "name": format!("models/{id}"),
                        "displayName": row["displayName"].as_str().unwrap_or(id),
                        "supportedGenerationMethods": row.get("supportedGenerationMethods").cloned().unwrap_or_else(|| json!(methods))
                    });
                    for (field, limit) in [
                        ("contextWindow", "inputTokenLimit"),
                        ("maxOutputTokens", "outputTokenLimit"),
                    ] {
                        if let Some(n) = row[field].as_u64() {
                            model[limit] = json!(n);
                        }
                    }
                    *row = model;
                } else {
                    let owner = row
                        .get("ownedBy")
                        .cloned()
                        .unwrap_or_else(|| json!("openai-via-tokenswitch-router"));
                    let id = id.to_owned();
                    let fields = row.as_object_mut().unwrap();
                    fields.entry("object").or_insert(json!("model"));
                    fields.entry("owned_by").or_insert(owner);
                    fields.entry("created").or_insert(json!(0));
                    if self.format() == "claude" {
                        fields.insert("type".into(), json!("model"));
                        fields.entry("display_name").or_insert(json!(id));
                        fields
                            .entry("created_at")
                            .or_insert(json!("1970-01-01T00:00:00Z"));
                    }
                }
            }
        }
        if let Some(id) = &self.id {
            let Some(model) = rows.iter_mut().find(|row| {
                if gemini {
                    row["name"].as_str().and_then(|v| v.strip_prefix("models/")) == Some(id)
                } else {
                    row[if manifest { "slug" } else { "id" }] == *id
                }
            }) else {
                return refusals::response(
                    StatusCode::NOT_FOUND.into_response(),
                    self.format(),
                    "model_not_found",
                    "Model not found. 找不到该模型。".into(),
                    json!({}),
                );
            };
            doc = model.take();
        } else if gemini {
            doc = json!({"models": rows});
        } else if !manifest {
            if self.format() == "claude" {
                let first = rows.first().map(|r| r["id"].clone());
                let last = rows.last().map(|r| r["id"].clone());
                doc["first_id"] = json!(first);
                doc["last_id"] = json!(last);
                doc["has_more"] = json!(false);
            }
            doc["object"] = json!("list");
        }
        response(headers, doc.to_string().into(), None)
    }
}

fn response(headers: &HeaderMap, bytes: Bytes, etag: Option<&str>) -> Response {
    let hash;
    let tag = match etag {
        Some(tag) => tag,
        None => {
            hash = format!("\"{}\"", crate::api::sha256_hex(&bytes));
            &hash
        }
    };
    let mut res = if crate::share_market::if_none_match_matches(headers, tag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
    };
    res.headers_mut().insert(header::ETAG, tag.parse().unwrap());
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    res
}

impl ModelList {
    pub(crate) async fn catalog(
        &self,
        store: &AppStore,
        share: &str,
        headers: &HeaderMap,
        bytes: Bytes,
        tag: Option<&str>,
        cached: bool,
    ) -> Response {
        if cached && self.version.is_some() && self.id.is_none() && !self.next {
            return response(headers, bytes, tag);
        }
        let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) else {
            return self.unavailable();
        };
        let methods = if self.format() == "gemini" {
            let conn = store.conn.lock().await;
            match crate::store::gemini_binding(&conn, share) {
                Ok(Some(binding)) => binding.generation_methods(),
                _ => return StatusCode::FORBIDDEN.into_response(),
            }
        } else {
            &[]
        };
        if !cached {
            // Legacy per-user responses do not pass through fetch_catalog.
            let rules = {
                let conn = store.conn.lock().await;
                match crate::store::model_filters::stored_rules(&conn, share) {
                    Ok(rules) => rules,
                    Err(_) => return self.unavailable(),
                }
            };
            let filter = rules.get(self.app).and_then(|r| r.filter.as_ref());
            let changed = filter_catalog(&mut doc, self.app, |id| {
                !store.is_requested_model_blocked(share, self.app, id)
                    && filter.is_none_or(|f| f.allows(id))
            });
            if !changed && self.version.is_some() && self.id.is_none() && !self.next {
                return response(headers, bytes, tag);
            }
        }
        self.render(doc, headers, methods)
    }

    pub(super) async fn client(
        &self,
        store: &AppStore,
        share: &str,
        email: &str,
        headers: &HeaderMap,
        r: Response,
    ) -> Response {
        if share_error_code(r.status(), r.headers()) == Some("quota_unavailable") {
            return self.unavailable();
        }
        if !r.status().is_success() {
            return r;
        }
        let (parts, body) = r.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, crate::store::catalog::MAX_BYTES).await else {
            return self.unavailable();
        };
        if !matches!(
            store
                .user_can_invoke_share(email, share, Some(self.app))
                .await,
            Ok(true)
        ) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let tag = parts
            .headers
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok());
        self.catalog(store, share, headers, bytes, tag, false).await
    }
}

// The CLI connection menus carry copies of model IDs outside the main array.
pub(crate) fn filter_catalog(
    doc: &mut Value,
    app: &str,
    mut allowed: impl FnMut(&str) -> bool,
) -> bool {
    let mut changed = false;
    for pointer in [
        "/data",
        "/models",
        "/claudeCode/models",
        "/claudeCode/alternativesV2",
        "/codexCli/models",
        "/codexCli/alternativesV2",
        "/catalogEntries",
    ] {
        if let Some(rows) = doc.pointer_mut(pointer).and_then(Value::as_array_mut) {
            let before = rows.len();
            rows.retain(|row| {
                let Some(id) = crate::store::catalog::model_id(row)
                    .or_else(|| row["modelKey"].as_str())
                    .or_else(|| row["name"].as_str()?.strip_prefix("models/"))
                else {
                    return false;
                };
                allowed(if app == "gemini" {
                    id.strip_prefix("models/").unwrap_or(id)
                } else {
                    id
                })
            });
            changed |= before != rows.len();
        }
    }
    changed
}

impl ModelList {
    pub(super) async fn unified(
        mut self,
        state: ServerState,
        peer: SocketAddr,
        mut parts: Parts,
        body: Body,
        principal: &UserApiTokenPrincipal,
        routing_agent: Option<crate::agent_detect::AgentKey>,
    ) -> Response {
        if self.app.is_empty() {
            return invalid_app();
        }
        if self.hint == Hint::Default {
            let mut apps = Vec::new();
            for app in ["codex", "claude", "gemini"] {
                match state
                    .store
                    .agent_app_has_model_routes(&principal.user_id, app, routing_agent)
                    .await
                {
                    Ok(true) => {
                        apps.push(app);
                        if app == "codex" {
                            break;
                        }
                    }
                    Ok(false) => {}
                    Err(e) => return e.into_response(),
                }
            }
            self = self.with_apps(&apps, false);
        }
        let app_type = self.app;
        // No rule for this app means nothing is routable. An empty 200 list
        // leaves CLIs with a vague "no models" message, so answer with the
        // same coded 404 that inference would return.
        match state
            .store
            .agent_app_has_model_routes(&principal.user_id, app_type, routing_agent)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return match model_route_not_configured(
                    &state,
                    &principal.user_id,
                    &principal.email,
                    app_type,
                    None,
                    routing_agent,
                    parts.headers.get(header::ACCEPT_LANGUAGE),
                )
                .await
                {
                    crate::error::AppError::Coded {
                        status,
                        code,
                        message,
                        details,
                    } => {
                        refusals::response(status.into_response(), app_type, code, message, details)
                    }
                    error => error.into_response(),
                };
            }
            Err(error) => return error.into_response(),
        }
        // When this app is a pure passthrough to one Share, the entry point is
        // just a forwarding layer, so the catalog is forwarded too and the
        // client gets that Share's real list — identical to connecting to it
        // directly. Any other routing shape has no single upstream to speak
        // for it and falls through to the synthesised list. docs/architecture/protocol.md 9.2.
        match state
            .store
            .resolve_agent_passthrough_model_list_route(
                &principal.user_id,
                &principal.email,
                app_type,
                routing_agent,
            )
            .await
        {
            Ok(Some(resolution)) if !principal.allows(&resolution.target_share_id) => {}
            Ok(Some(resolution)) => {
                debug!(
                    user_id = %principal.user_id,
                    app_type = %app_type,
                    target_share_id = %resolution.target_share_id,
                    "unified API forwards model catalog to passthrough target"
                );
                parts.extensions.insert(self);
                let response =
                    forward_to_selected_share(state.clone(), peer, parts, body, &resolution).await;
                return Box::pin(refusals::finish(&state, peer, response)).await;
            }
            Ok(None) => {}
            Err(error) => return error.into_response(),
        }

        if app_type == "gemini" {
            match state
                .store
                .gemini_model_catalog(
                    &principal.user_id,
                    &principal.email,
                    routing_agent,
                    Some(principal),
                )
                .await
            {
                Ok(models) => self.gemini(models, &parts.headers),
                Err(e) => e.into_response(),
            }
        } else {
            match state
                .store
                .list_agent_model_names(
                    &principal.user_id,
                    &principal.email,
                    app_type,
                    routing_agent,
                    Some(principal),
                )
                .await
            {
                Ok(models) => self.names(models, &parts.headers),
                Err(e) => e.into_response(),
            }
        }
    }

    pub(super) fn names(&self, names: Vec<String>, headers: &HeaderMap) -> Response {
        let doc = if self.version.is_some() {
            unified_codex_models_manifest(names)
        } else {
            json!({"data":names.into_iter().map(|id|json!({"id":id})).collect::<Vec<_>>()})
        };
        self.render(doc, headers, &[])
    }

    pub(super) fn gemini(
        &self,
        models: BTreeMap<String, std::collections::BTreeSet<String>>,
        headers: &HeaderMap,
    ) -> Response {
        if self.openai {
            return self.names(models.into_keys().collect(), headers);
        }
        let rows = models
            .into_iter()
            .map(|(id, methods)| json!({"id":id,"supportedGenerationMethods":methods}))
            .collect::<Vec<_>>();
        self.render(json!({"data":rows}), headers, &[])
    }
}

pub(super) fn invalid_app() -> Response {
    json_error_response(
        StatusCode::BAD_REQUEST,
        "Specify one valid app. 请指定一个有效的接口。",
    )
}

fn unified_codex_models_manifest(ids: Vec<String>) -> Value {
    // An aggregate router catalog knows the routable names, not the capabilities of
    // the selected Provider. Use the standard Responses dialect for these entries.
    let models: Vec<_> = ids
        .into_iter()
        .map(|id| {
            serde_json::json!({
                "slug": id,
                "display_name": id,
                "base_instructions": "You are a coding assistant. Use the available tools to inspect the repository and complete the user's task.",
                "supported_reasoning_levels": [],
                "shell_type": "shell_command",
                "visibility": "list",
                "supported_in_api": true,
                "priority": 0,
                "support_verbosity": false,
                "truncation_policy": {"mode": "tokens", "limit": 10000},
                "experimental_supported_tools": [],
                "input_modalities": ["text"],
                "supports_reasoning_summary_parameter": false
            })
        })
        .collect();
    json!({ "models": models })
}

#[cfg(test)]
mod tests;
