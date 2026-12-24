//! Public Share reachability and direct confirmation over the same SSH forward.
//! A direct success alone cannot certify the public URL. No probe retires a Share.
use crate::client_web_probe::{http, send_request};
use crate::config::Config;
use crate::proxy::{self, ProxyRegistry, RouteEntry};
use crate::store::{AppStore, RouteHealthStatus, ShareRouteTarget};
use reqwest::StatusCode;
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

#[derive(Debug, PartialEq)]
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
    let result = check(store, proxy, &route, &public_url, &target.installation_id).await;
    if !proxy.current_transport(&target.subdomain, &route).await {
        return None;
    }
    let public_only = public_path_failure(result.1);
    let previous = route.replace_public_probe_failure(public_only);
    if public_only && previous {
        return Some((RouteHealthStatus::Unhealthy, result.1));
    }
    Some(result)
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
    let public =
        Verdict::from_result(send_request(client, public_url, installation, &secret, false).await);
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
    let direct =
        Verdict::from_result(send_request(client, &direct_url, installation, &secret, true).await);
    if route.probe_revision() != revision {
        // A late successful response contradicts any negative tunnel verdict.
        return (RouteHealthStatus::Unknown, "probe_late_response");
    }
    classify_failure(failure, direct)
}

fn classify_failure(public: Verdict, direct: Verdict) -> Observation {
    match direct {
        Verdict::Success => (
            RouteHealthStatus::Unknown,
            match public {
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
            classify_failure(Verdict::Timeout, Verdict::Transport),
            (RouteHealthStatus::Unhealthy, "probe_client_unreachable")
        );
        assert_eq!(
            classify_failure(Verdict::Transport, Verdict::Success),
            (RouteHealthStatus::Unknown, "probe_public_transport")
        );
        assert_eq!(
            classify_failure(Verdict::Timeout, Verdict::Inconclusive),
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
