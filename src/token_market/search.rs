//! Web search for a single Token Market turn. Keep only the tool settings
//! in memory. The order records a state, a unit price and a bounded count.
use super::*;
use crate::{
    models::ShareDescriptor, share_value_pricing::PricingSnapshot,
    store::share_value_quotas::owner_prices,
};
use serde_json::Map;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, OnceLock},
};

pub(crate) const CAPABILITY: &str = "tokenMarketSearchV1";
const CLAUDE: &str = "tool.web_search";
const CODEX: &str = "tool.web_search/codex-v1/http/web_search";
const LIMIT: u64 = 5;
const CODEX_LIMIT: u64 = 2; // Client codex_tools::MAX_CALLS

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Report {
    revision: Option<String>,
    shares: BTreeMap<String, BTreeMap<String, Option<Runtime>>>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Runtime {
    binding: String,
    codex_binding: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct Support {
    apis: Option<BTreeMap<String, Option<Runtime>>>,
    local: Option<String>,
    installation: String,
    market: Option<Arc<PricingSnapshot>>,
}

/// Every seller may run its own price revision, each several MiB. Dispatch asks
/// about all of them, so keep the few search rates of the models on sale and
/// parse a revision once. Revisions are content hashes and never go stale.
type Resources = Option<Arc<BTreeMap<String, String>>>;
const REVISIONS: usize = 1024;
fn installed_rates(
    c: &Connection,
    installation: &str,
    revision: &str,
    model: &str,
) -> Result<Resources> {
    static CACHE: OnceLock<Mutex<HashMap<String, HashMap<String, Resources>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = lock().get(revision).and_then(|m| m.get(model)) {
        return Ok(found.clone());
    }
    let Some(snapshot) = owner_prices::active_resources(c, installation)? else {
        return Ok(None);
    };
    let read = |model: &str| {
        let mut kept = snapshot.model(model).ok()?.resources.clone();
        kept.retain(|key, _| key.starts_with(CLAUDE));
        (!kept.is_empty()).then(|| Arc::new(kept))
    };
    let mut models = c
        .prepare("SELECT model FROM token_market_products")?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|m| m.map(|m| (read(&m), m)).map(|(v, m)| (m, v)))
        .collect::<crate::db::Result<HashMap<_, _>>>()?;
    let found = read(model);
    models.insert(model.into(), found.clone());
    let mut cache = lock();
    if cache.len() >= REVISIONS && !cache.contains_key(revision) {
        cache.clear();
    }
    cache.entry(revision.into()).or_default().extend(models);
    Ok(found)
}

type ClientReport = (Arc<Report>, Option<String>);

impl Support {
    pub fn load(c: &Connection, installation: &str, share: &str) -> Result<Self> {
        let Some((report, revision)) =
            c.page_value(installation, || Self::report(c, installation))?
        else {
            return Ok(Self::default());
        };
        let apis = report.shares.get(share).cloned().unwrap_or_default();
        let local = revision.filter(|r| !apis.is_empty() && report.revision.as_ref() == Some(r));
        Ok(Self {
            market: if local.is_some() {
                owner_prices::market_resources(c)?
            } else {
                None
            },
            local,
            installation: installation.into(),
            apis: Some(apis),
        })
    }

    fn report(c: &Connection, installation: &str) -> Result<Option<ClientReport>> {
        let row: Option<(String, Option<String>)> = c.batch_row(crate::db::By::Client,
            "SELECT i.token_market_search_json,a.revision,i.installation_id FROM installation_value_capabilities i
             LEFT JOIN share_value_pricing_activations a USING(installation_id)
             WHERE i.installation_id IN (SELECT value FROM json_each(?1)) AND i.resources=1 AND i.token_market_search_json IS NOT NULL",
            params![installation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        row.map(|(raw, revision)| Ok((Arc::new(decode(&raw)?), revision)))
            .transpose()
    }

    pub fn price(
        &self,
        c: &Connection,
        s: &ShareDescriptor,
        api: Api,
        model: &str,
    ) -> std::result::Result<i64, &'static str> {
        let apis = self.apis.as_ref().ok_or("client_upgrade_required")?;
        let runtime = apis
            .get(api.id())
            .ok_or("unsupported")?
            .as_ref()
            .ok_or("no_price")?;
        if !(matches!(api, Api::Responses | Api::Messages)
            && api.source(s).is_some_and(|x| x.binding == runtime.binding))
        {
            return Err("unsupported");
        }

        let missing = "no_price";
        let key = if model.starts_with("claude-") {
            CLAUDE
        } else {
            CODEX
        };
        let price = rate(self.market.as_deref(), model).ok_or(missing)?;
        let revision = self.local.as_ref().ok_or(missing)?;
        let rates = installed_rates(c, &self.installation, revision, model)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "Token Market search price could not be read");
                None
            })
            .ok_or(missing)?;
        let local = if api == Api::Messages { CLAUDE } else { CODEX };
        if local != key || rates.get(local).and_then(|s| s.parse::<i64>().ok()) != Some(price) {
            return Err(missing);
        }
        if let Some(binding) = &runtime.codex_binding {
            let marker = |key: &str| rates.get(key).is_some_and(|v| v == "0");
            let digest = hex::encode(Sha256::digest(format!("{binding}\n{CODEX}")));
            if !marker("tool.web_search/codex-bounded-v1/http/web_search")
                && !marker(&format!("tool.web_search/codex-verified-v1/{digest}"))
            {
                return Err(missing);
            }
        }
        Ok(price)
    }
}

pub(super) fn rate(prices: Option<&PricingSnapshot>, model: &str) -> Option<i64> {
    let key = if model.starts_with("claude-") {
        CLAUDE
    } else {
        CODEX
    };
    prices?
        .model(model)
        .ok()?
        .resources
        .get(key)?
        .parse()
        .ok()
        .filter(|n| *n > 0)
}

#[derive(Debug)]
pub(super) struct Tool {
    tool: Value,
    calls: Option<u64>,
    pub required: bool,
}
fn fields(v: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|&k| v.get(k).map(|v| (k.into(), v.clone())))
            .collect(),
    )
}
impl Tool {
    pub fn read(m: &mut Map<String, Value>, api: Api) -> Result<Option<Self>> {
        if m.get("tool_choice")
            .is_some_and(|v| v == "none" || v["type"] == "none")
        {
            return Ok(None);
        }
        let Some(t) = m.get("tools").and_then(Value::as_array).and_then(|ts| {
            ts.iter().find(|t| {
                t["type"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("web_search"))
            })
        }) else {
            return Ok(None);
        };
        let limit = |v: Option<&Value>, max: u64| match v {
            None => Ok(max),
            Some(v) => v
                .as_u64()
                .filter(|n| *n > 0)
                .map(|n| n.min(max))
                .ok_or_else(|| invalid("invalid web search limit")),
        };
        let (mut tool, calls) = if api == Api::Messages {
            let mut v = fields(t, &["allowed_domains", "blocked_domains"]);
            v["name"] = json!("web_search");
            v["type"] = json!("web_search_20250305");
            v["max_uses"] = json!(limit(t.get("max_uses"), LIMIT)?);
            (v, None)
        } else {
            let mut v = fields(t, &["external_web_access", "search_context_size"]);
            v["type"] = json!("web_search");
            if let Some(domains) = t.pointer("/filters/allowed_domains") {
                v["filters"] = json!({"allowed_domains":domains});
            }
            (v, Some(limit(m.get("max_tool_calls"), CODEX_LIMIT)?))
        };
        if let Some(loc) = t.get("user_location") {
            tool["user_location"] = fields(loc, &["type", "city", "region", "country", "timezone"]);
        }
        if calls.is_some() {
            m.remove("max_tool_calls");
        }
        Ok(Some(Self {
            tool,
            calls,
            required: false,
        }))
    }
    pub fn add(&self, doc: &mut Value) {
        if !doc["tools"].is_array() {
            doc["tools"] = json!([]);
        }
        doc["tools"].as_array_mut().unwrap().push(self.tool.clone());
        if let Some(n) = self.calls {
            doc["max_tool_calls"] = json!(n);
        }
    }
}

pub(super) fn paused(m: &Map<String, Value>) -> bool {
    let Some(last) = m
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
        .filter(|v| v["role"] == "assistant")
    else {
        return false;
    };
    let Some(parts) = last["content"].as_array() else {
        return false;
    };
    parts.iter().any(|b| {
        b["type"] == "server_tool_use"
            && b["name"] == "web_search"
            && !parts.iter().any(|r| {
                r["type"] == "web_search_tool_result"
                    && b["id"].is_string()
                    && r["tool_use_id"] == b["id"]
            })
    })
}

pub(super) fn unavailable(model: &str, key: Option<&str>, zh: bool) -> AppError {
    let message = match (key, zh) {
        (Some(url), true) => format!("这个 Key 没有开启联网搜索。到 {url} 打开。"),
        (Some(url), false) => format!("Web search is off for this key. Enable it at {url}."),
        (None, true) => format!("现在没有卖家为 {model} 提供联网搜索。"),
        (None, false) => format!("No seller currently offers web search for {model}."),
    };
    AppError::coded_bad_request("token_market_search_unavailable", message, json!({}))
}

/// A replacement may lose permission, but can never gain permission from
/// a Key turned on after the buyer started this request.
pub(super) fn prepare(
    offers: &mut Vec<scheduler::Offer>,
    tool: Option<&Tool>,
    enabled: bool,
    model: &str,
    zh: bool,
) -> Result<()> {
    if tool.is_none() || !enabled {
        for offer in offers.iter_mut() {
            offer.search = None;
        }
    }
    if tool.is_some_and(|t| t.required) {
        offers.retain(|o| o.search.is_some());
        if offers.is_empty() {
            return Err(unavailable(model, None, zh));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Count {
    ids: BTreeSet<String>,
    reported: u64,
}
impl Count {
    pub fn value(&self) -> u64 {
        self.reported.min(self.ids.len() as u64).min(LIMIT)
    }
    fn add(&mut self, id: &Value) {
        if self.ids.len() < LIMIT as usize
            && let Some(id) = id.as_str().filter(|s| !s.is_empty() && s.len() <= 256)
        {
            self.ids.insert(id.into());
        }
    }
    pub fn observe(&mut self, api: Api, v: &Value) {
        match api {
            Api::Messages => {
                let root = v.get("message").unwrap_or(v);
                if let Some(n) = root
                    .pointer("/usage/server_tool_use/web_search_requests")
                    .and_then(Value::as_u64)
                {
                    self.reported = self.reported.max(n);
                }
                for b in root["content"].as_array().into_iter().flatten().chain(
                    v.get("content_block")
                        .filter(|_| v["type"] == "content_block_start"),
                ) {
                    if b["type"] == "web_search_tool_result" && b["content"].is_array() {
                        self.add(&b["tool_use_id"]);
                    }
                }
            }
            Api::Responses => {
                self.reported = LIMIT;
                let root = match v["type"].as_str() {
                    Some("response.completed" | "response.incomplete") => &v["response"],
                    Some("response.output_item.done") => &Value::Null,
                    None | Some("response") => v,
                    _ => return,
                };
                for item in root["output"].as_array().into_iter().flatten().chain(
                    v.get("item")
                        .filter(|_| v["type"] == "response.output_item.done"),
                ) {
                    if item["type"] == "web_search_call"
                        && item["status"] == "completed"
                        && item["action"]["type"] == "search"
                    {
                        self.add(&item["id"]);
                    }
                }
            }
            _ => {}
        }
    }
    pub fn record(&self, c: &Connection, a: &scheduler::Attempt) -> Result<()> {
        if a.offer.search.is_some() && self.value() > 0 {
            c.execute(
                "UPDATE token_market_orders SET search_count=?3 WHERE id=?1 AND attempt_id=?2
                 AND search_state=3 AND settlement_seq IS NULL",
                params![a.order, a.id, self.value()],
            )?;
        }
        Ok(())
    }
}
pub(super) fn count(c: &Connection, id: &str) -> Result<u64> {
    Ok(c.query_row(
        "SELECT search_count FROM token_market_orders WHERE id=?1",
        params![id],
        |r| r.get(0),
    )?)
}
pub(super) fn input_cap(base: u64, n: u64) -> u64 {
    base.saturating_mul(n + 1).saturating_add(n * 32768)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(api: Api, body: Value) -> Result<request::Request> {
        request::Endpoint { api, gemini: None }.parse(&serde_json::to_vec(&body).unwrap())
    }

    #[test]
    fn strict_and_mixed_turns_are_prepared_from_the_original_on_every_attempt() {
        for (api, mut body, choice, local, none) in [
            (
                Api::Messages,
                json!({"model":"m","messages":[{"role":"user","content":"hi"}],"max_tokens":32,
                "tools":[{"type":"web_search_20260209","name":"web_search","max_uses":9,"code_execution":true}]}),
                json!({"type":"tool","name":"web_search"}),
                json!({"name":"calc","input_schema":{}}),
                json!({"type":"none"}),
            ),
            (
                Api::Responses,
                json!({"model":"m","input":"hi","tools":[{"type":"web_search_preview","filters":{"allowed_domains":["a.example"],"secret":1},"extra":1}]}),
                json!({"type":"web_search_preview"}),
                json!({"type":"function","name":"calc"}),
                json!("none"),
            ),
        ] {
            assert!(read(api, body.clone()).unwrap().search.unwrap().required);
            body["tool_choice"] = none;
            assert!(read(api, body.clone()).unwrap().search.is_none());
            body.as_object_mut().unwrap().remove("tool_choice");
            body["tools"].as_array_mut().unwrap().push(local);
            let mixed = read(api, body.clone()).unwrap();
            assert!(!mixed.search.as_ref().unwrap().required);
            let mut doc = mixed.for_account(0);
            mixed.search.as_ref().unwrap().add(&mut doc);
            assert_eq!(mixed.for_account(0)["tools"].as_array().unwrap().len(), 1);
            if api == Api::Messages {
                assert_eq!(
                    doc["tools"][1],
                    json!({"type":"web_search_20250305","name":"web_search","max_uses":5})
                );
            } else {
                assert_eq!(doc["max_tool_calls"], 2);
                assert_eq!(
                    doc["tools"][1],
                    json!({"type":"web_search","filters":{"allowed_domains":["a.example"]}})
                );
            }
            body["tool_choice"] = choice;
            let forced = read(api, body).unwrap();
            assert!(forced.search.unwrap().required);
            if api == Api::Responses {
                assert_eq!(forced.doc["tool_choice"]["type"], "web_search");
            }
        }
        let paused = json!({"model":"m","max_tokens":16,"messages":[{"role":"assistant","content":[
            {"type":"server_tool_use","name":"web_search","id":"a"}]}]});
        assert_eq!(
            read(Api::Messages, paused).unwrap_err().code(),
            Some("token_market_search_paused")
        );
    }

    #[test]
    fn only_successful_searches_count_in_streams_and_documents() {
        let mut obs = delivery::Observer::new(Api::Responses);
        for (id, action, status, expected) in [
            ("1", "open_page", "completed", 0),
            ("2", "search", "failed", 0),
            ("3", "search", "completed", 1),
            ("3", "search", "completed", 1),
        ] {
            let v = json!({"type":"response.output_item.done","item":{"type":"web_search_call","id":id,"action":{"type":action},"status":status}});
            obs.push(format!("data: {v}\n\n").as_bytes());
            assert_eq!(obs.search.value(), expected);
        }
        let mut messages = Count::default();
        messages.observe(Api::Messages,&json!({"type":"content_block_start","content_block":{"type":"web_search_tool_result","tool_use_id":"err","content":{"type":"web_search_tool_result_error"}}}));
        for i in 0..9 {
            let block = json!({"type":"content_block_start","content_block":{"type":"web_search_tool_result","tool_use_id":format!("s{i}"),"content":[]}});
            messages.observe(Api::Messages, &block);
            messages.observe(Api::Messages, &block);
            assert_eq!(messages.value(), 0);
            obs.search.observe(Api::Responses,&json!({"output":[{"id":format!("r{i}"),"type":"web_search_call","status":"completed","action":{"type":"search"}}]}));
        }
        for n in [1, 9] {
            messages.observe(
                Api::Messages,
                &json!({"usage":{"server_tool_use":{"web_search_requests":n}}}),
            );
            assert_eq!(messages.value(), n.min(5));
        }
        assert_eq!(obs.search.value(), 5);
        let mut document = delivery::Observer::new(Api::Messages);
        assert!(document.document(br#"{"type":"message","stop_reason":"end_turn","content":[{"type":"server_tool_use","name":"web_search","id":"a"},{"type":"web_search_tool_result","tool_use_id":"a","content":[]},{"type":"text","text":"ok"}],"usage":{"input_tokens":12,"output_tokens":3,"server_tool_use":{"web_search_requests":2}}}"#));
        assert_eq!(document.search.value(), 1);
        // The upstream paused a long search turn: delivered, metered, billable.
        let mut paused = delivery::Observer::new(Api::Messages);
        assert!(paused.document(br#"{"type":"message","stop_reason":"pause_turn","content":[{"type":"server_tool_use","name":"web_search","id":"a"},{"type":"web_search_tool_result","tool_use_id":"a","content":[]},{"type":"text","text":"so far"}],"usage":{"input_tokens":12,"output_tokens":3,"server_tool_use":{"web_search_requests":1}}}"#));
        assert_eq!(paused.search.value(), 1);
    }
}
