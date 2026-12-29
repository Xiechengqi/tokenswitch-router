//! Short-lived, per-Router transport evidence for authorized Share log rows.
//! Never added to billing records or the signed log-sync payload.
use super::*;
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Timing {
    pub(super) transport: Option<&'static str>,
    pub(super) headers_ms: Option<u64>,
    pub(super) created_ms: Option<u64>,
    pub(super) content_ms: Option<u64>,
    pub(super) terminal_ms: Option<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Traces(StdMutex<VecDeque<(Instant, String, String, Timing)>>);

impl Traces {
    #[cfg(test)]
    pub(super) fn count(&self, transport: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, _, _, v)| {
                v.transport == Some(transport) && v.terminal_ms.is_some() && v.created_ms.is_some()
            })
            .count()
    }

    pub(super) fn record(&self, share: &str, request: &str, timing: Timing) {
        let mut rows = self.0.lock().unwrap();
        while rows.len() >= 4096 {
            rows.pop_front();
        }
        rows.push_back((Instant::now(), share.to_owned(), request.to_owned(), timing));
    }
}

impl ProxyRegistry {
    pub(crate) fn responses_timings(
        &self,
        share: &str,
        logs: &[crate::models::ShareRequestLogEntry],
    ) -> HashMap<String, Timing> {
        let ids: std::collections::HashSet<_> =
            logs.iter().map(|row| row.request_id.as_str()).collect();
        let mut rows = self.responses_traces.0.lock().unwrap();
        while rows
            .front()
            .is_some_and(|row| row.0.elapsed() >= Duration::from_secs(3600))
        {
            rows.pop_front();
        }
        rows.iter()
            .filter(|(_, s, id, _)| s == share && ids.contains(id.as_str()))
            .map(|(_, _, id, v)| (id.clone(), v.clone()))
            .collect()
    }
}

/// The health capability negotiates the wire protocol. Query the actual bound
/// provider separately, so a stale dashboard or a lease change fails closed.
pub(crate) async fn provider(state: &ServerState, share: &str) -> Option<String> {
    let route = state.proxy.route_by_share_id(share).await?;
    if !route.transport.responses_session.load(Ordering::Acquire) {
        return None;
    }
    let installation = route.installation_id()?;
    let secret = state
        .store
        .ingress_control_secret(installation, Some(share))
        .await
        .ok()??;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("shareId", share)
        .finish();
    let path = format!("/_share-router/health?{query}");
    let _guard = route.acquire();
    let req = state
        .proxy_http
        .get(format!("http://{}{path}", route.route_target()))
        .timeout(Duration::from_secs(4));
    let mut response =
        crate::ctl_client::authorize_control_request(req, "GET", &path, installation, &secret, &[])
            .send()
            .await
            .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 4096 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let current = state.proxy.route_by_share_id(share).await?;
    if !Arc::ptr_eq(&route.transport, &current.transport) {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    Some(value["responsesWebsocket"].as_str()?.to_string())
}
