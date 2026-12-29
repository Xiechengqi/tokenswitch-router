//! Wait on the normal per-route transitions. All futures belong to the
//! request, so cancelling it also frees every waiter immediately.
use super::*;
use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;

const WAIT: Duration = Duration::from_secs(15);

impl ServerState {
    pub(crate) fn wait_for_shares(&self, candidates: Vec<(String, String)>) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let stop = &self.metrics.run_health.drain.stop;
            let wait = async {
                let mut pending = FuturesUnordered::new();
                for (id, subdomain) in candidates {
                    if self.recovering(&id) != Some(&subdomain) {
                        continue;
                    }
                    pending.push(async move {
                        // Startup hydration normally creates the slot. Also handle
                        // requests racing registration of an unknown route.
                        self.proxy.declare_known_route(subdomain.clone()).await;
                        matches!(self.proxy.wait_for_active_subdomain_request(&subdomain, WAIT).await,
                            RouteLookup::Active(route, _) if route.share_id() == Some(id.as_str()))
                    });
                }
                while let Some(active) = pending.next().await {
                    if active {
                        return true;
                    }
                }
                false
            };
            tokio::select! {
                biased;
                _ = stop.cancelled() => false,
                active = tokio::time::timeout(WAIT,wait) => active.unwrap_or(false),
            }
        })
    }
}

#[derive(Clone)]
pub(super) struct Waited;

/// Return control to the authenticated gateway entry point for one fresh
/// resolution. Never restart a request which has reached a Client.
#[derive(Clone)]
pub(super) struct Resume(pub axum::http::request::Parts, pub Bytes);

pub(super) fn gateway<'a>(
    state: &'a ServerState,
    peer: SocketAddr,
    mut parts: axum::http::request::Parts,
    body: Bytes,
    resolution: &'a mut UserModelRouteResolution,
    (app, model): (&'a str, &'a str),
    agent: Option<crate::agent_detect::AgentKey>,
) -> BoxFuture<'a, ResolvedModelRouteExecution> {
    Box::pin(async move {
        let mut result = Box::pin(execute_resolved_model_route(
            state, peer, parts, body, resolution, app, model,
        ))
        .await;
        let Some(Resume(original, body)) = result.response.extensions_mut().remove::<Resume>()
        else {
            return result;
        };
        parts = original;
        let ip = crate::client_meta::extract_client_metadata(&parts.headers, peer)
            .ip
            .unwrap_or_else(|| peer.ip().to_string());
        let identity = match authenticate_user_model_request(
            state,
            &parts.headers,
            &ip,
            parts.uri.path(),
            false,
        )
        .await
        {
            Ok(identity) => identity,
            Err(response) => {
                result.response = response;
                return result;
            }
        };
        let actor = &identity.actor;
        match state
            .store
            .resolve_agent_model_route(
                &actor.user_id,
                &actor.email,
                app,
                model,
                agent,
                None,
                Some(actor),
            )
            .await
        {
            Ok(Some(fresh)) => *resolution = fresh,
            Ok(None) => {
                result.response = model_route_not_configured(
                    state,
                    &actor.user_id,
                    &actor.email,
                    app,
                    Some(model),
                    agent,
                    parts.headers.get(header::ACCEPT_LANGUAGE),
                )
                .await
                .into_response();
                return result;
            }
            Err(error) => {
                result.response = error.into_response();
                return result;
            }
        }
        parts.extensions.insert(identity);
        parts.extensions.insert(Waited);
        Box::pin(execute_resolved_model_route(
            state, peer, parts, body, resolution, app, model,
        ))
        .await
    })
}

pub(super) fn signed_gateway<'a>(
    state: &'a ServerState,
    gateway: &'a crate::models::GatewayRegistryRecord,
    app: &'a str,
    id: &'a str,
    label: &'a str,
    path: &'a str,
) -> BoxFuture<'a, Result<(), Response>> {
    Box::pin(async move {
        let shares = state
            .store
            .list_gateway_shares_for_app(gateway, "main", &HashSet::new(), &HashMap::new(), app)
            .await
            .map_err(IntoResponse::into_response)?;
        if !shares
            .iter()
            .any(|s| s.share_id == id && s.subdomain == label)
        {
            return Err(simple_response(
                StatusCode::FORBIDDEN,
                "share-not-authorized-for-gateway",
            ));
        }
        drop(shares);
        if !state.wait_for_shares(vec![(id.into(), label.into())]).await {
            return Err(restarting(path));
        }
        let c = state.store.conn.lock().await;
        let current = crate::store::get_gateway_by_id(&c, &gateway.id)
            .map_err(IntoResponse::into_response)?;
        if !current
            .is_some_and(|g| g.public_key == gateway.public_key && g.has_scope("gateway:proxy:use"))
        {
            return Err(simple_response(
                StatusCode::UNAUTHORIZED,
                "invalid-gateway-signature",
            ));
        }
        Ok(())
    })
}

pub(super) fn lookup<'a>(
    state: &'a ServerState,
    parts: &'a axum::http::request::Parts,
    ip: &'a str,
    capture: &'a StdMutex<ShareErrorCapture>,
    (host, label): (&'a str, &'a str),
    (lookup, binding): (RouteLookup, Option<&'a overflow::Binding>),
    socket: bool,
) -> BoxFuture<'a, Result<RouteLookup, Response>> {
    Box::pin(async move {
        let fresh = || {
            state
                .proxy
                .route_for_host_request(host, &state.config.tunnel_domain)
        };
        let recovering = binding.is_some_and(|s| state.recovering(&s.id) == Some(label));
        if let Some(b) = binding
            && parts.extensions.get::<ModelRouteDispatch>().is_none()
            && (socket || recovering)
        {
            // Diagnostics are excluded at the caller. Never poll the user's body
            // or admit a request before the real route and credentials are known.
            let (actor, _, _) = authenticate_share(
                state,
                parts,
                &mut Body::empty(),
                ip,
                (&b.id, Some(&b.installation), &b.subdomain),
                capture,
                false,
            )
            .await?;
            check_share_policy(state, parts, &b.id, ip, capture).await?;
            if recovering {
                if state
                    .wait_for_shares(vec![(b.id.clone(), label.to_owned())])
                    .await
                {
                    let active = fresh().await;
                    if matches!(&active, RouteLookup::Active(r, _) if r.share_id() == Some(b.id.as_str()))
                    {
                        return Ok(active);
                    }
                }
                // Pay-as-you-go takes over as for any other lost tunnel. The
                // body stays unread for everyone else.
                if !socket
                    && !actor.has_daily_limit
                    && overflow::continuation(state, (&b.id, &actor.user_id, &actor.email))
                        .await
                        .grant
                        .is_some()
                {
                    return Ok(fresh().await);
                }
                return Err(restarting(parts.uri.path()));
            }
        }
        // A gateway pass owns its own wait across candidates, never start a
        // second one here.
        if matches!(lookup, RouteLookup::Reconnecting)
            && !recovering
            && !binding.is_some_and(|b| b.open)
            && parts.extensions.get::<Waited>().is_none()
        {
            return Ok(tokio::select! {
                biased;
                _ = state.metrics.run_health.drain.stop.cancelled() => RouteLookup::Reconnecting,
                lookup = state.proxy.wait_for_active_subdomain_request(label, ROUTE_RECONNECT_WAIT_TIMEOUT) => lookup,
            });
        }
        // Registration might have completed while the binding was read.
        Ok(if binding.is_some() {
            fresh().await
        } else {
            lookup
        })
    })
}
