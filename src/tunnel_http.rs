//! Public tunnel requests share transports, never signatures. Pools are keyed
//! by scheme and authority. Router looks up the current route by Host on every
//! request. Expire idle sockets before http_listener's 60s cutoff, and retire
//! even busy pools so DNS and certificate changes get a fresh handshake.
#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::{Client, RequestBuilder, header::USER_AGENT};

use crate::error::AppError;

const SHORT: Duration = Duration::from_secs(5);
const MAX_AGE: Duration = Duration::from_secs(15 * 60);

struct Pool {
    since: Instant,
    client: reqwest::Result<Arc<Client>>,
}

fn client(follow: bool) -> Result<Arc<Client>, AppError> {
    static FOLLOW: OnceLock<Mutex<Pool>> = OnceLock::new();
    static NO_REDIRECT: OnceLock<Mutex<Pool>> = OnceLock::new();
    let build = || {
        let builder = Client::builder().pool_idle_timeout(Duration::from_secs(30));
        let builder = if follow {
            builder
                .user_agent("tokenswitch-router/0.1 share-runtime-refresh")
                .timeout(SHORT)
        } else {
            // Never replay the signed Zen POST. Hyper can still reconnect if
            // an idle socket closed before any request bytes were written.
            builder
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
        };
        Pool {
            since: Instant::now(),
            client: builder.build().map(Arc::new),
        }
    };
    let slot = if follow { &FOLLOW } else { &NO_REDIRECT };
    let mut pool = slot
        .get_or_init(|| Mutex::new(build()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if pool.since.elapsed() >= if pool.client.is_ok() { MAX_AGE } else { SHORT } {
        *pool = build();
    }
    pool.client
        .as_ref()
        .cloned()
        .map_err(|e| AppError::Internal(format!("build tunnel HTTP client failed: {e}")))
}

pub(crate) fn runtime() -> Result<Arc<Client>, AppError> {
    client(true)
}

pub(crate) fn logs(url: &str, images: bool) -> Result<RequestBuilder, AppError> {
    Ok(if images {
        client(false)?.get(url).timeout(Duration::from_secs(12))
    } else {
        client(true)?
            .get(url)
            .header(USER_AGENT, "tokenswitch-router/0.1 share-log-recovery")
    })
}

pub(crate) fn catalog(url: String) -> Result<RequestBuilder, AppError> {
    Ok(client(false)?.get(url))
}

pub(crate) fn zen(url: String) -> Result<RequestBuilder, AppError> {
    Ok(client(false)?.post(url).timeout(SHORT))
}
