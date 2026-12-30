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
const UNVERIFIED: Observation = (RouteHealthStatus::Unknown, "probe_unverified_response");
const RECOVERED: Observation = (
    RouteHealthStatus::Unknown,
    "public_probe_failed_backend_reachable",
);
pub(crate) const ENTRY_FAILURE: &str = "public_probe_not_forwarded_backend_reachable";

fn after_recheck(result: Observation, probe: &crate::share_route_probe::Probe<'_>) -> Observation {
    if result == RECOVERED && !probe.forwarded() {
        (RouteHealthStatus::Unknown, ENTRY_FAILURE)
    } else {
        result
    }
}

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
    Direct,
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
        Target::Direct => crate::ctl_client::authorize_control_request(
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

async fn send_direct(
    client: &Client,
    route: &RouteEntry,
    installation: &str,
    secret: &str,
) -> Verdict {
    let base = format!("http://{}", route.route_target());
    match request(client, &base, installation, secret, Target::Direct)
        .send()
        .await
    {
        Ok(response) => {
            let verdict = classify(response.status());
            if verdict == Verdict::Success {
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
    let Ok(public) = request(
        client,
        &config.tunnel_url(&target.subdomain),
        &target.installation_id,
        &secret,
        Target::Public(&store.tunnel_gets),
    )
    .build() else {
        return (RouteHealthStatus::Unknown, "probe_unavailable");
    };
    let probe = route
        .pending_probes()
        .begin(&public.headers()["x-ctl-nonce"]);
    let outcome = match client.execute(public).await {
        Ok(response) => classify(response.status()),
        Err(_) => Verdict::Failed,
    };
    after_public(proxy, client, &route, revision, &secret, &probe, outcome).await
}

async fn after_public(
    proxy: &ProxyRegistry,
    client: &Client,
    route: &RouteEntry,
    revision: usize,
    secret: &str,
    probe: &crate::share_route_probe::Probe<'_>,
    outcome: Verdict,
) -> Observation {
    if !proxy.current_web_target(route).await {
        return CHANGED;
    }
    match outcome {
        // A front proxy can answer 2xx itself. Check the backend once for
        // entry evidence, but never retire a tunnel on this path.
        Verdict::Success if !probe.forwarded() => {
            let Some(_recheck) = route.begin_web_recheck() else {
                return UNVERIFIED;
            };
            if direct_attempt(proxy, client, route, revision, secret).await == Ok(Verdict::Success)
                && !probe.forwarded()
            {
                (RouteHealthStatus::Unknown, ENTRY_FAILURE)
            } else {
                UNVERIFIED
            }
        }
        Verdict::Success if route.probe_revision() == revision => UNVERIFIED,
        Verdict::Success => (RouteHealthStatus::Healthy, "probe_succeeded"),
        Verdict::Inconclusive => BUSY,
        Verdict::Failed => {
            tracing::debug!(
                generation = route.generation(),
                "rechecking Client Web transport"
            );
            let result = tokio::time::timeout(
                Duration::from_secs(5),
                confirm(proxy, client, route, revision, secret),
            )
            .await
            .unwrap_or((RouteHealthStatus::Unknown, "probe_recheck_unavailable"));
            after_recheck(result, probe)
        }
    }
}

async fn direct_attempt(
    proxy: &ProxyRegistry,
    client: &Client,
    route: &RouteEntry,
    revision: usize,
    secret: &str,
) -> Result<Verdict, Observation> {
    let installation = route.installation_id().ok_or(CHANGED)?;
    if proxy.has_pending_route(route.subdomain()).await {
        return Err(CHANGED);
    }
    let _probe = route.web_probe_slot(false).await.map_err(|_| BUSY)?;
    if !proxy.current_web_target(route).await || route.probe_revision() != revision {
        return Err(CHANGED);
    }
    let result = send_direct(client, route, installation, secret).await;
    if !proxy.current_web_target(route).await {
        return Err(CHANGED);
    }
    Ok(result)
}

async fn confirm(
    proxy: &ProxyRegistry,
    client: &Client,
    route: &RouteEntry,
    revision: usize,
    secret: &str,
) -> Observation {
    let Some(_recheck) = route.begin_web_recheck() else {
        return BUSY;
    };
    for _ in 0..2 {
        let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 100;
        tokio::time::sleep(Duration::from_millis(200 + jitter)).await;
        match direct_attempt(proxy, client, route, revision, secret).await {
            Ok(Verdict::Success) => return RECOVERED,
            Ok(Verdict::Inconclusive) => return BUSY,
            Ok(Verdict::Failed) => {}
            Err(reason) => return reason,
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
    fn direct_recovery_only_implicates_entry_for_an_unforwarded_public_probe() {
        use crate::share_route_probe::Pending;
        use reqwest::header::HeaderValue;

        let pending = Pending::default();
        let request = request(
            http().unwrap(),
            "https://node.example.org",
            "install",
            "secret",
            Target::Public(&TunnelGets::default()),
        )
        .build()
        .unwrap();
        let headers = request.headers();
        let other = Pending::default();
        let probe = pending.begin(&headers["x-ctl-nonce"]);
        let mut wrong = headers.clone();
        wrong.insert("x-ctl-nonce", HeaderValue::from_static("other"));
        assert!(!pending.forward(&wrong));
        assert!(!other.forward(headers));
        let recovered = (
            RouteHealthStatus::Unknown,
            "public_probe_failed_backend_reachable",
        );
        assert_eq!(
            after_recheck(recovered, &probe),
            (RouteHealthStatus::Unknown, ENTRY_FAILURE)
        );
        for inconclusive in [
            BUSY,
            CHANGED,
            (RouteHealthStatus::Unhealthy, "probe_failure_confirmed"),
        ] {
            assert_eq!(after_recheck(inconclusive, &probe), inconclusive);
        }
        // Even a timeout or disconnect after forwarding takes the same
        // failed-public, successful-direct path as a 500.
        assert_eq!(classify(StatusCode::INTERNAL_SERVER_ERROR), Verdict::Failed);
        assert!(pending.forward(headers));
        assert!(!pending.forward(headers));
        assert_eq!(after_recheck(recovered, &probe), recovered);
        drop(probe);
        assert!(!pending.forward(headers));
    }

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

    enum PublicPath {
        NotForwarded,
        Forwarded,
        Answered,
    }

    async fn probe_with(
        public: u16,
        path: PublicPath,
        statuses: &[u16],
    ) -> (Observation, usize, bool) {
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
        let revision = route.probe_revision();
        let mut headers = HeaderMap::new();
        headers.insert("x-ctl-nonce", "public".parse().unwrap());
        let pending = route.pending_probes();
        let probe = pending.begin(&headers["x-ctl-nonce"]);
        if !matches!(path, PublicPath::NotForwarded) {
            assert!(pending.forward(&headers));
        }
        if matches!(path, PublicPath::Answered) {
            route.record_probe_success();
        }
        let result = after_public(
            &proxy,
            client,
            &route,
            revision,
            "test-secret",
            &probe,
            classify(StatusCode::from_u16(public).unwrap()),
        )
        .await;
        server.abort();
        let count = seen.lock().unwrap().len();
        (result, count, proxy.current_web_target(&route).await)
    }

    #[tokio::test]
    async fn unforwarded_2xx_checks_once_and_never_retires_the_route() {
        use PublicPath::NotForwarded;
        let unverified = (RouteHealthStatus::Unknown, "probe_unverified_response");
        assert_eq!(
            probe_with(200, NotForwarded, &[200]).await,
            ((RouteHealthStatus::Unknown, ENTRY_FAILURE), 1, true)
        );
        assert_eq!(
            probe_with(200, NotForwarded, &[503, 503]).await,
            (unverified, 1, true)
        );
        assert_eq!(
            probe_with(202, NotForwarded, &[429]).await,
            (unverified, 1, true)
        );
        assert_eq!(probe_with(204, NotForwarded, &[]).await, (BUSY, 0, true));
    }

    #[tokio::test]
    async fn forwarded_2xx_still_requires_a_new_probe_revision_without_direct_recheck() {
        assert_eq!(
            probe_with(200, PublicPath::Forwarded, &[]).await,
            (
                (RouteHealthStatus::Unknown, "probe_unverified_response"),
                0,
                true
            )
        );
        assert_eq!(
            probe_with(200, PublicPath::Answered, &[]).await,
            ((RouteHealthStatus::Healthy, "probe_succeeded"), 0, true)
        );
    }

    async fn recheck_with(statuses: &[u16]) -> (Observation, usize, bool) {
        probe_with(503, PublicPath::Forwarded, statuses).await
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
