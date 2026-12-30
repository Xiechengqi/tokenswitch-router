//! Only the periodic Client Web coordinator can decide to retire an active
//! Web route. Public proxy failures alone cannot identify a broken tunnel.
use crate::config::Config;
use crate::ctl_client::{ControlTime, TunnelGets};
use crate::proxy::{self, ProxyRegistry, RouteEntry};
use crate::store::{AppStore, ClientTunnelRouteTarget, RouteHealthStatus};
use reqwest::{Client, StatusCode};
use std::time::Duration;

/// Never follow redirects with installation credentials. Direct checks
/// must reach the local listener even on a host with an HTTP proxy set.
pub(crate) fn http_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .user_agent("tokenswitch-router/0.1 route-probe")
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
}

pub(crate) fn http() -> Result<&'static Client, crate::error::AppError> {
    static CLIENT: std::sync::OnceLock<Result<Client, reqwest::Error>> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| http_builder().timeout(Duration::from_secs(5)).build())
        .as_ref()
        .map_err(|_| {
            crate::error::AppError::ServiceUnavailable(
                "Client Web probe HTTP transport unavailable".into(),
            )
        })
}

const PATH: &str = "/_share-router/health";
type Observation = (RouteHealthStatus, &'static str);
const CHANGED: Observation = (RouteHealthStatus::Unknown, "route_changed");
const BUSY: Observation = (RouteHealthStatus::Unknown, "probe_busy");

#[derive(Debug, PartialEq)]
enum Verdict {
    Success,
    Inconclusive,
    Failed,
}

fn classify(status: StatusCode) -> Verdict {
    if status == StatusCode::NO_CONTENT || !proxy::probe_status_indicts_route(status) {
        // The proxy can synthesize 204 while a registration is pending.
        Verdict::Inconclusive
    } else if status.is_success() {
        Verdict::Success
    } else {
        Verdict::Failed
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Target<'a> {
    Public(&'a TunnelGets),
    Direct(&'a RouteEntry),
}

pub(crate) fn request(
    client: &Client,
    base: &str,
    installation: &str,
    secret: &str,
    target: Target<'_>,
) -> reqwest::RequestBuilder {
    let request = client
        .get(format!("{base}{PATH}"))
        .header("X-Share-Router-Probe", "1");
    // The direct confirmation always gets a fresh signature and nonce.
    match target {
        Target::Public(gets) => {
            gets.authorize(request, PATH, installation, secret, ControlTime::now())
        }
        Target::Direct(_) => crate::ctl_client::authorize_control_request(
            request
                .header("connection", "close")
                .timeout(Duration::from_secs(2)),
            "GET",
            PATH,
            installation,
            secret,
            &[],
        ),
    }
}

async fn send(
    client: &Client,
    base: &str,
    installation: &str,
    secret: &str,
    target: Target<'_>,
) -> Verdict {
    match request(client, base, installation, secret, target)
        .send()
        .await
    {
        Ok(response) => {
            let verdict = classify(response.status());
            if verdict == Verdict::Success
                && let Target::Direct(route) = target
            {
                route.observe_web_capacity(response.headers());
            }
            verdict
        }
        Err(_) => Verdict::Failed,
    }
}

pub(super) async fn observe(
    store: &AppStore,
    proxy: &ProxyRegistry,
    config: &Config,
    target: &ClientTunnelRouteTarget,
) -> Observation {
    let Ok(client) = http() else {
        return (RouteHealthStatus::Unknown, "probe_unavailable");
    };
    let Some(route) = proxy.active_client_route(&target.subdomain).await else {
        return CHANGED;
    };
    if route.installation_id() != Some(target.installation_id.as_str()) {
        return CHANGED;
    }
    let secret = match store
        .installation_control_secret(&target.installation_id)
        .await
    {
        Ok(Some(secret)) if !secret.is_empty() => secret,
        _ => return (RouteHealthStatus::Unknown, "active_route_unprobeable"),
    };
    let revision = route.probe_revision();
    let outcome = send(
        client,
        &config.tunnel_url(&target.subdomain),
        &target.installation_id,
        &secret,
        Target::Public(&store.tunnel_gets),
    )
    .await;
    if !proxy.current_web_target(&route).await {
        return CHANGED;
    }
    match outcome {
        // A 2xx from a front proxy alone is not confirmation that this
        // installation answered the signed request.
        Verdict::Success if route.probe_revision() == revision => {
            (RouteHealthStatus::Unknown, "probe_unverified_response")
        }
        Verdict::Success => (RouteHealthStatus::Healthy, "probe_succeeded"),
        Verdict::Inconclusive => BUSY,
        Verdict::Failed => {
            tracing::debug!(
                generation = route.generation(),
                "rechecking Client Web transport"
            );
            tokio::time::timeout(
                Duration::from_secs(5),
                confirm(proxy, client, &route, revision, &secret),
            )
            .await
            .unwrap_or((RouteHealthStatus::Unknown, "probe_recheck_unavailable"))
        }
    }
}

async fn confirm(
    proxy: &ProxyRegistry,
    client: &Client,
    route: &RouteEntry,
    revision: usize,
    secret: &str,
) -> Observation {
    let Some(installation) = route.installation_id() else {
        return CHANGED;
    };
    let Some(_recheck) = route.begin_web_recheck() else {
        return BUSY;
    };
    for _ in 0..2 {
        let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 100;
        tokio::time::sleep(Duration::from_millis(200 + jitter)).await;
        if proxy.has_pending_route(route.subdomain()).await {
            return CHANGED;
        }
        let Ok(_probe) = route.web_probe_slot(false).await else {
            return BUSY;
        };
        if !proxy.current_web_target(route).await || route.probe_revision() != revision {
            return CHANGED;
        }
        let direct = format!("http://{}", route.route_target());
        let result = send(client, &direct, installation, secret, Target::Direct(route)).await;
        if !proxy.current_web_target(route).await {
            return CHANGED;
        }
        match result {
            Verdict::Success => {
                return (
                    RouteHealthStatus::Unknown,
                    "public_probe_failed_backend_reachable",
                );
            }
            Verdict::Inconclusive => return BUSY,
            Verdict::Failed => {}
        }
    }
    if proxy.has_pending_route(route.subdomain()).await {
        return CHANGED;
    }
    if proxy::retire_failed_client_web_probe(proxy, route, revision).await {
        (RouteHealthStatus::Unhealthy, "probe_failure_confirmed")
    } else {
        CHANGED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_and_deliberate_refusals_are_not_disconnects() {
        for code in [204, 400, 409, 413, 422, 429] {
            assert_eq!(
                classify(StatusCode::from_u16(code).unwrap()),
                Verdict::Inconclusive
            );
        }
        for code in [401, 403, 404, 500, 503, 504] {
            assert_eq!(
                classify(StatusCode::from_u16(code).unwrap()),
                Verdict::Failed
            );
        }
        assert_eq!(classify(StatusCode::OK), Verdict::Success);
    }

    async fn recheck_with(statuses: &[u16]) -> (Observation, usize, bool) {
        use axum::{Router, http::HeaderMap, routing::get};
        use std::sync::{Arc, Mutex};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let requests = seen.clone();
        let statuses = statuses.to_vec();
        let app = Router::new().route(
            PATH,
            get(move |h: HeaderMap| {
                let mut nonces = requests.lock().unwrap();
                assert_eq!(h["x-ctl-installation-id"], "install");
                assert_eq!(h["connection"], "close");
                let nonce = h["x-ctl-nonce"].to_str().unwrap().to_owned();
                assert!(crate::ctl_client::verify_control_request_signature(
                    "GET",
                    PATH,
                    "test-secret",
                    &[],
                    h["x-ctl-timestamp-ms"].to_str().unwrap().parse().unwrap(),
                    &nonce,
                    h["x-ctl-signature"].to_str().unwrap(),
                    chrono::Utc::now().timestamp_millis()
                ));
                assert!(!nonces.contains(&nonce));
                let code = statuses[nonces.len()];
                nonces.push(nonce);
                async move { StatusCode::from_u16(code).unwrap() }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let proxy = ProxyRegistry::default();
        proxy
            .set_route_with_kind(
                "node".into(),
                address.to_string(),
                proxy::RouteKind::ClientWeb,
                Some("install".into()),
                Some("transport".into()),
                None,
                None,
                false,
                -1,
                None,
            )
            .await;
        let route = proxy.active_client_route("node").await.unwrap();
        let client = http().unwrap();
        let slot = route.begin_web_recheck().unwrap();
        assert_eq!(
            confirm(&proxy, client, &route, 0, "test-secret").await,
            BUSY
        );
        drop(slot);
        let result = confirm(&proxy, client, &route, 0, "test-secret").await;
        server.abort();
        let count = seen.lock().unwrap().len();
        (result, count, proxy.current_web_target(&route).await)
    }

    #[tokio::test]
    async fn signed_direct_probe_requires_two_failures_with_distinct_nonces() {
        let recovered = (
            RouteHealthStatus::Unknown,
            "public_probe_failed_backend_reachable",
        );
        assert_eq!(recheck_with(&[503, 200]).await, (recovered, 2, true));
        assert_eq!(recheck_with(&[429]).await, (BUSY, 1, true));
        let retired = (RouteHealthStatus::Unhealthy, "probe_failure_confirmed");
        assert_eq!(recheck_with(&[503, 503]).await, (retired, 2, false));
        assert_eq!(recheck_with(&[403, 403]).await, (retired, 2, false));
    }
}
