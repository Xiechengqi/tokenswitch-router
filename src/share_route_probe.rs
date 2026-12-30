//! Public Share reachability and direct confirmation over the same SSH forward.
//! A direct success alone cannot certify the public URL. No probe retires a Share.
use crate::client_web_probe::{Target, http, request};
use crate::config::Config;
use crate::proxy::{self, ProxyRegistry, RouteEntry};
use crate::store::{AppStore, RouteHealthStatus, ShareRouteTarget};
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderValue};
use std::collections::HashMap;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

type Observation = (RouteHealthStatus, &'static str);
const BUSY: Observation = (RouteHealthStatus::Unknown, "probe_busy");
const ROUTER_BUSY: Observation = (RouteHealthStatus::Unknown, "probe_router_busy");
const PUBLIC_TIMEOUT: &str = "probe_public_timeout";
const PUBLIC_TRANSPORT: &str = "probe_public_transport";
const PUBLIC_UNVERIFIED: &str = "probe_public_unverified";
const PUBLIC_HTTP: &str = "probe_public_http_error";

pub(crate) fn public_path_failure(reason: &str) -> bool {
    matches!(
        reason,
        PUBLIC_TIMEOUT | PUBLIC_TRANSPORT | PUBLIC_UNVERIFIED | PUBLIC_HTTP
    )
}

// Only stable classifications may reach a public Share, including on upgrade
// from databases where the reason column was free text.
pub(crate) fn display_reason(reason: &str) -> &str {
    match reason {
        _ if public_path_failure(reason) => reason,
        "probe_succeeded"
        | "probe_failed"
        | "probe_busy"
        | "probe_router_busy"
        | "probe_router_error"
        | "probe_late_response"
        | "probe_client_timeout"
        | "probe_client_unreachable"
        | "probe_client_rejected"
        | "probe_client_error"
        | "active_route_unprobeable"
        | "route_offline"
        | "route_reconnecting"
        | "route_not_hydrated" => reason,
        _ => "unknown",
    }
}

/// Only the sending Router knows which nonce it is waiting for on this lease.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    probes: Mutex<HashMap<HeaderValue, bool>>,
    previous_failure: AtomicBool,
}

struct Probe<'a> {
    pending: &'a Pending,
    nonce: HeaderValue,
}

impl Pending {
    fn begin(&self, nonce: &HeaderValue) -> Probe<'_> {
        self.probes.lock().unwrap().insert(nonce.clone(), false);
        Probe {
            pending: self,
            nonce: nonce.clone(),
        }
    }

    fn nonce(headers: &HeaderMap) -> Option<&HeaderValue> {
        let mut values = headers.get_all("x-ctl-nonce").iter();
        values.next().filter(|_| values.next().is_none())
    }

    /// Whether this is a check this Router is still waiting for on this lease.
    pub(crate) fn expects(&self, headers: &HeaderMap) -> bool {
        Self::nonce(headers).is_some_and(|n| self.probes.lock().unwrap().contains_key(n))
    }

    pub(crate) fn forward(&self, headers: &HeaderMap) -> bool {
        Self::nonce(headers).is_some_and(|nonce| {
            let mut probes = self.probes.lock().unwrap();
            probes
                .get_mut(nonce)
                .is_some_and(|sent| !std::mem::replace(sent, true))
        })
    }

    // Both forms of public-only failure need a second observation.
    fn confirm(&self, result: Observation) -> Observation {
        let failed = result.0 == RouteHealthStatus::Unknown
            && (public_path_failure(result.1)
                || matches!(result.1, "probe_client_timeout" | "probe_client_error"));
        if self.previous_failure.swap(failed, Ordering::AcqRel) && failed {
            return (RouteHealthStatus::Unhealthy, result.1);
        }
        result
    }
}

impl Probe<'_> {
    fn forwarded(&self) -> bool {
        self.pending.probes.lock().unwrap()[&self.nonce]
    }
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        self.pending.probes.lock().unwrap().remove(&self.nonce);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Verdict {
    Success,
    Inconclusive,
    Timeout,
    Transport,
    Rejected,
    HttpError,
    Unverified,
}

impl Verdict {
    fn from_result(result: reqwest::Result<reqwest::Response>) -> Self {
        match result {
            Ok(response) => Self::from_status(response.status()),
            Err(e) if e.is_timeout() => Self::Timeout,
            Err(_) => Self::Transport,
        }
    }

    fn from_status(status: StatusCode) -> Self {
        if status == StatusCode::NO_CONTENT || !proxy::probe_status_indicts_route(status) {
            Self::Inconclusive
        } else if status.is_success() {
            Self::Success
        } else if matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT
        ) {
            Self::Timeout
        } else if matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND
        ) {
            Self::Rejected
        } else {
            Self::HttpError
        }
    }
}

// The outgoing signature and the proxy's incoming checks use the same store.
// A stalled Router cannot produce a reliable verdict about the Client.
async fn credentials(store: &AppStore, installation: &str) -> Result<String, Observation> {
    match tokio::time::timeout(
        Duration::from_secs(1),
        store.installation_control_secret(installation),
    )
    .await
    {
        Ok(Ok(Some(secret))) if !secret.trim().is_empty() => Ok(secret),
        Ok(Ok(_)) => Err((RouteHealthStatus::Unknown, "active_route_unprobeable")),
        Ok(Err(_)) => Err((RouteHealthStatus::Unknown, "probe_router_error")),
        Err(_) => Err(ROUTER_BUSY),
    }
}

pub(super) async fn observe(
    store: &AppStore,
    proxy: &ProxyRegistry,
    config: &Config,
    target: &ShareRouteTarget,
) -> Option<Observation> {
    let (route, _guard) = proxy.share_probe_target(&target.subdomain).await?;
    if route.installation_id() != Some(&target.installation_id)
        || route.share_id() != Some(&target.share_id)
    {
        return None;
    }
    let public_url = config.tunnel_url(&target.subdomain);
    let result = Box::pin(check(
        store,
        proxy,
        &route,
        &public_url,
        &target.installation_id,
    ))
    .await;
    if !proxy.current_transport(&target.subdomain, &route).await {
        return None;
    }
    Some(route.share_probes().confirm(result))
}

async fn check(
    store: &AppStore,
    proxy: &ProxyRegistry,
    route: &RouteEntry,
    public_url: &str,
    installation: &str,
) -> Observation {
    let Ok(client) = http() else {
        return (RouteHealthStatus::Unknown, "probe_router_error");
    };
    let secret = match credentials(store, installation).await {
        Ok(secret) => secret,
        Err(result) => return result,
    };
    let revision = route.probe_revision();
    let Ok(public) = request(
        client,
        public_url,
        installation,
        &secret,
        Target::Public(&store.tunnel_gets),
    )
    .build() else {
        return (RouteHealthStatus::Unknown, "probe_router_error");
    };
    let probe = route.share_probes().begin(&public.headers()["x-ctl-nonce"]);
    let public = Verdict::from_result(client.execute(public).await);
    let failure = match public {
        Verdict::Success if route.probe_revision() != revision => {
            return (RouteHealthStatus::Healthy, "probe_succeeded");
        }
        Verdict::Success => Verdict::Unverified,
        Verdict::Inconclusive => return BUSY,
        other => other,
    };

    // A stalled store or a concurrent credential/transport rotation must not
    // turn a public timeout into evidence against the replacement tunnel.
    match credentials(store, installation).await {
        Err(result) => return result,
        Ok(current) if current != secret => {
            return (RouteHealthStatus::Unknown, "active_route_unprobeable");
        }
        Ok(_) => {}
    }
    if !proxy.current_transport(route.subdomain(), route).await {
        return (RouteHealthStatus::Unknown, "route_changed");
    }
    let direct_url = format!("http://{}", route.route_target());
    let direct = Verdict::from_result(
        request(
            client,
            &direct_url,
            installation,
            &secret,
            Target::Direct(route),
        )
        .send()
        .await,
    );
    if route.probe_revision() != revision {
        // A late successful response contradicts any negative tunnel verdict.
        return (RouteHealthStatus::Unknown, "probe_late_response");
    }
    classify_failure(failure, direct, probe.forwarded())
}

fn classify_failure(public: Verdict, direct: Verdict, forwarded: bool) -> Observation {
    match direct {
        Verdict::Success => (
            RouteHealthStatus::Unknown,
            match public {
                Verdict::Timeout if forwarded => "probe_client_timeout",
                _ if forwarded => "probe_client_error",
                Verdict::Timeout => PUBLIC_TIMEOUT,
                Verdict::Transport => PUBLIC_TRANSPORT,
                Verdict::Unverified => PUBLIC_UNVERIFIED,
                _ => PUBLIC_HTTP,
            },
        ),
        Verdict::Inconclusive => BUSY,
        Verdict::Timeout => (RouteHealthStatus::Unhealthy, "probe_client_timeout"),
        Verdict::Transport => (RouteHealthStatus::Unhealthy, "probe_client_unreachable"),
        Verdict::Rejected => (RouteHealthStatus::Unhealthy, "probe_client_rejected"),
        _ => (RouteHealthStatus::Unhealthy, "probe_client_error"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pending_signed_probe_on_this_transport_can_be_forwarded_once() {
        let pending = Pending::default();
        let gets = crate::ctl_client::TunnelGets::default();
        let request = request(
            http().unwrap(),
            "https://example.org",
            "id",
            "secret",
            Target::Public(&gets),
        )
        .build()
        .unwrap();
        let headers = request.headers();
        let nonce = headers["x-ctl-nonce"].to_str().unwrap();
        assert!(gets.take("id", nonce, std::time::Instant::now()));
        let probe = pending.begin(&headers["x-ctl-nonce"]);
        let mut other = headers.clone();
        other.remove("x-ctl-nonce");
        assert!(!pending.forward(&other));
        other.insert("x-ctl-nonce", HeaderValue::from_static("wrong"));
        assert!(!pending.forward(&other));
        other.append("x-ctl-nonce", headers["x-ctl-nonce"].clone());
        assert!(!pending.forward(&other));
        assert!(!Pending::default().forward(headers));
        assert!(!probe.forwarded());
        assert!(pending.expects(headers) && !pending.expects(&other));
        assert!(pending.forward(headers));
        assert!(!pending.forward(headers));
        assert!(probe.forwarded());
        drop(probe);
        assert!(!pending.forward(headers));
        let next = pending.begin(&HeaderValue::from_static("next"));
        assert!(!pending.forward(headers));
        assert!(!next.forwarded());
    }

    #[test]
    fn a_client_failing_only_public_requests_cannot_blame_the_entry() {
        use RouteHealthStatus::{Unhealthy, Unknown};
        for (verdict, public, client) in [
            (
                Verdict::from_status(StatusCode::INTERNAL_SERVER_ERROR),
                PUBLIC_HTTP,
                "probe_client_error",
            ),
            (Verdict::Timeout, PUBLIC_TIMEOUT, "probe_client_timeout"),
            (Verdict::Transport, PUBLIC_TRANSPORT, "probe_client_error"),
        ] {
            for forwarded in [false, true] {
                let pending = Pending::default();
                let failure = classify_failure(verdict, Verdict::Success, forwarded);
                let reason = if forwarded { client } else { public };
                assert_eq!(pending.confirm(failure), (Unknown, reason));
                assert_eq!(pending.confirm(failure), (Unhealthy, reason));
                assert_eq!(public_path_failure(reason), !forwarded);
                assert_eq!(pending.confirm(BUSY), BUSY);
                assert_eq!(pending.confirm(failure), (Unknown, reason));
            }
        }
    }

    #[tokio::test]
    async fn missing_credentials_and_router_contention_are_inconclusive() {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        assert_eq!(
            credentials(&store, "missing").await,
            Err((RouteHealthStatus::Unknown, "active_route_unprobeable"))
        );
        let _lock = store.conn.lock().await;
        tokio::time::pause();
        assert_eq!(credentials(&store, "busy").await, Err(ROUTER_BUSY));
    }

    #[test]
    fn direct_recheck_separates_tunnel_errors_from_public_transport_failures() {
        assert_eq!(display_reason("probe_public_untrusted_detail"), "unknown");
        assert_eq!(display_reason("probe_failed"), "probe_failed");
        assert_eq!(
            classify_failure(Verdict::Timeout, Verdict::Transport, false),
            (RouteHealthStatus::Unhealthy, "probe_client_unreachable")
        );
        assert_eq!(
            classify_failure(Verdict::Transport, Verdict::Success, false),
            (RouteHealthStatus::Unknown, "probe_public_transport")
        );
        assert_eq!(
            classify_failure(Verdict::Timeout, Verdict::Inconclusive, true),
            BUSY
        );
        for code in [204, 400, 409, 413, 422, 429] {
            assert_eq!(
                Verdict::from_status(StatusCode::from_u16(code).unwrap()),
                Verdict::Inconclusive
            );
        }
    }
}
