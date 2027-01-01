use super::*;
use axum::{Router, http::HeaderMap, response::Redirect, routing::any};
use tokio::net::TcpListener;
use tokio::time::timeout;

#[tokio::test]
async fn refresh_share_runtime_reuses_client_and_preserves_redirects_and_agents() {
    let first = runtime().unwrap();
    assert!(Arc::ptr_eq(&first, &runtime().unwrap()));
    let app =
        Router::new()
            .route("/", any(|| async { Redirect::temporary("/agent") }))
            .route(
                "/agent",
                any(|headers: HeaderMap| async move {
                    headers[USER_AGENT].to_str().unwrap().to_owned()
                }),
            );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (request, agent) in [
        (first.get(&url), "share-runtime-refresh"),
        (logs(&url, false).unwrap(), "share-log-recovery"),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.url().path(), "/agent");
        assert_eq!(
            response.text().await.unwrap(),
            format!("tokenswitch-router/0.1 {agent}")
        );
    }
    for request in [
        catalog(url.clone()).unwrap(),
        logs(&url, true).unwrap(),
        zen(url).unwrap().body("{}"),
    ] {
        let (client, request) = request.build_split();
        let request = request.unwrap();
        assert!(!request.headers().contains_key(USER_AGENT));
        assert_eq!(client.execute(request).await.unwrap().status(), 307);
    }
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn tunnel_timeouts_include_the_response_and_catalog_has_no_total_limit() {
    // Leave every connection waiting for a response.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    for (request, seconds) in [
        (runtime().unwrap().get(&url), 5),
        (logs(&url, false).unwrap(), 5),
        (logs(&url, true).unwrap(), 12),
        (zen(url.clone()).unwrap().body("{}"), 5),
    ] {
        let mut pending = std::pin::pin!(request.send());
        assert!(
            timeout(Duration::from_secs(seconds - 1), &mut pending)
                .await
                .is_err()
        );
        assert!(
            timeout(Duration::from_secs(2), pending)
                .await
                .unwrap()
                .unwrap_err()
                .is_timeout()
        );
    }
    assert!(
        timeout(Duration::from_secs(60), catalog(url).unwrap().send())
            .await
            .is_err()
    );
}
