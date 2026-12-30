//! Optional discovery via the installation tunnel. Its transport and two
//! workers are independent of probes and of buyer request admission.
use super::*;
use crate::{
    ctl_client,
    db::TransactionBehavior,
    proxy::{ProxyRegistry, RouteEntry},
    store::AppStore,
};
use futures_util::{StreamExt, stream};
use reqwest::{
    StatusCode,
    header::{ETAG, IF_NONE_MATCH},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

const PATH: &str = "/_share-router/supplier-models";
const MAX_BYTES: usize = 1024 * 1024;
const PERIOD: Duration = Duration::from_secs(6 * 3600);
fn text(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= max && !v.chars().any(char::is_control))
}
fn parse(bytes: &[u8]) -> Option<Vec<Value>> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let body: Value = serde_json::from_slice(bytes).ok()?;
    if body["schemaVersion"] != 1 {
        return None;
    }
    text(&body["revision"], 256)?;
    let rows = body["suppliers"].as_array()?;
    if rows.len() > 64 {
        return None;
    }
    let mut result = Vec::new();
    for group in rows {
        let Some(family) = text(&group["familyId"], 128) else {
            continue;
        };
        if !family
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            continue;
        }
        let Some(key) = family_key(family) else {
            continue;
        };
        if key == "custom_http" {
            continue;
        }
        let provider = text(&group["providerType"], 96).and_then(short);
        let site = group["site"]
            .as_str()
            .filter(|s| matches!(*s, "intl" | "cn"));
        let ms = group["fetchedAtMs"]
            .as_i64()
            .filter(|t| (0..=253402300799999).contains(t));
        if (!group["providerType"].is_null() && provider.is_none())
            || (!group["site"].is_null() && site.is_none())
            || (!group["fetchedAtMs"].is_null() && ms.is_none())
        {
            continue;
        }
        let (Some(stale), Some(truncated), Some(models)) = (
            group["stale"].as_bool(),
            group["truncated"].as_bool(),
            group["models"].as_array(),
        ) else {
            continue;
        };
        if models.len() > 1000 {
            continue;
        }
        let supplier = with_site(key, site);
        let mut push = |id: &str, name: Option<&str>| {
            result.push(serde_json::json!([
                supplier,
                id,
                name,
                family,
                provider,
                ms,
                stale || truncated
            ]))
        };
        if models.is_empty() {
            push("", None);
        }
        for model in models {
            let Some(id) = text(&model["id"], 250).and_then(model_key) else {
                continue;
            };
            let name = text(&model["displayName"], 256);
            if !model["displayName"].is_null() && name.is_none() {
                continue;
            }
            // No remote multiplier or rate enters a pricing decision.
            push(&id, name)
        }
    }
    Some(result)
}
fn replace(c: &Connection, installation: &str, rows: &str) -> Result<()> {
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM supplier_models WHERE installation_id=?1",
        params![installation],
    )?;
    tx.execute("INSERT OR REPLACE INTO supplier_models
        SELECT ?1,json_extract(value,'$[0]'),json_extract(value,'$[1]'),json_extract(value,'$[2]'),
        json_extract(value,'$[3]'),json_extract(value,'$[4]'),json_extract(value,'$[5]'),json_extract(value,'$[6]')
        FROM json_each(?2)",params![installation,rows])?;
    tx.commit()?;
    Ok(())
}

#[derive(Default, Clone)]
struct Schedule {
    connection: Option<String>,
    etag: Option<String>,
    due: Option<Instant>,
    unsupported: bool,
}
impl Schedule {
    fn due(&self, connection: &str, now: Instant) -> bool {
        self.due.is_none_or(|t| now >= t)
            || (!self.unsupported && self.connection.as_deref() != Some(connection))
    }
    fn finish(&mut self, status: StatusCode, now: Instant) {
        self.unsupported = matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN);
        self.due = Some(
            now + if self.unsupported
                || status == StatusCode::NOT_MODIFIED
                || status == StatusCode::OK
            {
                PERIOD + Duration::from_secs(u64::from(uuid::Uuid::new_v4().as_bytes()[0]))
            } else {
                Duration::from_secs(300)
            },
        );
    }
}
async fn fetch(
    store: &AppStore,
    proxy: &ProxyRegistry,
    http: &reqwest::Client,
    route: &RouteEntry,
    id: &str,
    schedule: &mut Schedule,
) -> Option<StatusCode> {
    let secret = store
        .installation_control_secret(id)
        .await
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())?;
    let mut request = http.get(format!("http://{}{PATH}", route.route_target()));
    if let Some(etag) = &schedule.etag {
        request = request.header(IF_NONE_MATCH, etag)
    }
    let response = ctl_client::authorize_control_request(request, "GET", PATH, id, &secret, &[])
        .send()
        .await
        .ok()?;
    let status = response.status();
    if status != StatusCode::OK {
        return Some(status);
    }
    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|h| h.to_str().ok())
        .filter(|s| s.len() <= 256)
        .map(String::from);
    let bytes = ctl_client::read_bounded_body(response, MAX_BYTES)
        .await
        .ok()?;
    let json = tokio::task::spawn_blocking(move || serde_json::to_string(&parse(&bytes)?).ok())
        .await
        .ok()??;
    if !proxy.current_web_target(route).await {
        return None;
    }
    replace(&*store.conn.lock().await, id, &json).ok()?;
    schedule.etag = etag;
    Some(status)
}

async fn poll(store: &AppStore, proxy: &ProxyRegistry) {
    let Ok(http) = crate::client_web_probe::http_builder()
        .timeout(Duration::from_secs(10))
        .build()
    else {
        return;
    };
    let mut schedules = HashMap::<String, Schedule>::new();
    loop {
        if let Ok(targets) = store.list_client_tunnel_route_targets().await {
            let mut next = HashMap::new();
            let mut jobs = Vec::new();
            for target in targets {
                let id = target.installation_id;
                let mut plan = schedules.remove(&id).unwrap_or_default();
                if let Some(route) = proxy
                    .active_client_route(&target.subdomain)
                    .await
                    .filter(|r| r.installation_id() == Some(id.as_str()))
                {
                    let connection = route.connection_id().unwrap_or(route.route_target());
                    if plan.due(connection, Instant::now()) {
                        plan.connection = Some(connection.to_string());
                        jobs.push((id, route, plan));
                        continue;
                    }
                } else {
                    plan.connection = None
                }
                next.insert(id, plan);
            }
            let http = &http;
            let mut requests = stream::iter(jobs)
                .map(|(id, route, mut plan)| async move {
                    let status = fetch(store, proxy, http, &route, &id, &mut plan)
                        .await
                        .unwrap_or(StatusCode::BAD_GATEWAY);
                    plan.finish(status, Instant::now());
                    (id, plan)
                })
                .buffer_unordered(2);
            while let Some((id, plan)) = requests.next().await {
                next.insert(id, plan);
            }
            schedules = next;
        }
        tokio::time::sleep(Duration::from_secs(45)).await;
    }
}
pub(crate) async fn run(store: AppStore, proxy: Arc<ProxyRegistry>) -> anyhow::Result<()> {
    let maintenance = async {
        loop {
            let delay = match usage::maintain(&store).await {
                Ok(()) => 3600,
                Err(e) => {
                    tracing::warn!(%e,"supplier usage backfill deferred");
                    60
                }
            };
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
    };
    let bindings = async {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let dirty = store
                .conn
                .lock()
                .await
                .query_row(
                    "SELECT bindings<>published FROM supplier_price_state",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(false);
            if dirty {
                store.publish_price_edit().await;
            }
        }
    };
    tokio::join!(poll(&store, &proxy), maintenance, bindings);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn empty_snapshot_replaces_only_that_installations_candidates() {
        use crate::store::tests::insert_installation;
        let store = AppStore::new_in_memory_for_tests().unwrap();
        for id in ["i1", "i2"] {
            insert_installation(&store, id).await;
        }
        let c = store.conn.lock().await;
        let rows = r#"[["qoder_cosy@intl","m",null,"codex.qoder_cosy",null,123,false]]"#;
        c.execute("INSERT INTO supplier_model_prices VALUES('qoder_cosy@intl','m','anchor','k',1,123,'admin')",[]).unwrap();
        for id in ["i1", "i2"] {
            replace(&c, id, rows).unwrap();
        }
        let empty = parse(br#"{"schemaVersion":1,"revision":"new","suppliers":[]}"#).unwrap();
        replace(&c, "i1", &serde_json::to_string(&empty).unwrap()).unwrap();
        let remaining:(String,i64) = c.query_row("SELECT group_concat(installation_id),(SELECT count(*) FROM supplier_model_prices) FROM supplier_models",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(remaining, ("i2".into(), 1));
        c.execute("DELETE FROM installations WHERE id='i2'", [])
            .unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM supplier_models", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[test]
    fn old_client_is_quiet_across_reconnects() {
        let mut s = Schedule::default();
        let now = Instant::now();
        for status in [StatusCode::NOT_FOUND, StatusCode::FORBIDDEN] {
            s.finish(status, now);
            assert!(!s.due("new", now + PERIOD - Duration::from_secs(1)));
            assert!(s.due("new", now + PERIOD + Duration::from_secs(260)));
        }
        s.finish(StatusCode::NOT_MODIFIED, now);
        assert!(s.due("new", now));
    }
    #[test]
    fn untrusted_candidates_are_bounded_and_normalized() {
        use serde_json::json;
        let group = json!({"familyId":"codex.qoder_cosy","providerType":null,"site":"intl","fetchedAtMs":123,"stale":false,"truncated":false,
            "models":[{"id":"ABC","displayName":null,"rateMultiplier":100},{"id":"a\nb"},{"id":"x","displayName":"\u{0}"}]});
        let decode = |list: Vec<Value>| {
            parse(
                &serde_json::to_vec(&json!({"schemaVersion":1,"revision":"a","suppliers":list}))
                    .unwrap(),
            )
        };
        assert_eq!(
            decode(vec![group.clone()]).unwrap(),
            vec![json!([
                "qoder_cosy@intl",
                "abc",
                null,
                "codex.qoder_cosy",
                null,
                123,
                false
            ])]
        );
        assert!(decode(vec![group.clone(); 65]).is_none());
        let mut big = group;
        big["models"] = json!(vec![json!({"id":"x"}); 1001]);
        assert!(decode(vec![big]).unwrap().is_empty());
        assert!(parse(&vec![0; MAX_BYTES + 1]).is_none());
        assert!(parse(b"{}").is_none());
    }
}
