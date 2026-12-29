//! Keep fixture setup on the test thread. Only the real dispatch runs on
//! the worker under test. A stack overflow aborts its entire process.
use std::{net::SocketAddr, process::Command, time::Duration};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request},
    http::StatusCode,
    routing::post,
};
use chrono::Utc;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    ServerState, api,
    models::{IssueLeaseRequest, ShareSettingsPatch, ShareTokenPeriod, share_settings_fingerprint},
    online_client_market::moves,
    proxy::tests::{model_routing, proxy_test_config, proxy_test_state},
    share_market::{self, tests as market},
    store::tests::{
        insert_setup_client_tunnel, insert_signed_installation, sign_issue_lease_request,
        test_share_descriptor,
    },
    test_support::{TestDirectory, online_lease, online_listing},
    token_market::inference,
};

const WORKER_STACK: usize = 1280 * 1024;
const CHILD: &str = "TOKENSWITCH_STACK_TEST_PATH";
const PEER: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 12345);

#[test]
fn small_stack_paths() {
    if let Ok(path) = std::env::var(CHILD) {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_stack_size(WORKER_STACK)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(30), async {
                    match path.as_str() {
                        "stop-selling" => stop_selling().await,
                        "lease" => lease().await,
                        "move" => client_move().await,
                        host => responses(host).await,
                    }
                })
                .await
                .expect("stack probe timed out");
            });
        println!("stack probe finished");
        return;
    }

    for path in [
        "stop-selling",
        "share",
        "gateway",
        "token-market",
        "overflow",
        "lease",
        "move",
    ] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "stack_budget::small_stack_paths",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, path)
            .env_remove("RUST_MIN_STACK")
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("stack probe finished"),
            "{path} 路径失败（1.25 MiB 工作线程栈不够或路径断言失败，{}）\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn fixture() -> (TestDirectory, ServerState) {
    let dir = TestDirectory::new().unwrap();
    let mut config = proxy_test_config("stack");
    config.database.path = dir.path().join("router.db");
    (dir, proxy_test_state(&config, Default::default()))
}

async fn acknowledge(Json(body): Json<Value>) -> Json<Value> {
    let patch: ShareSettingsPatch = serde_json::from_value(body["patch"].clone()).unwrap();
    let grant = patch.managed_grant.as_ref().unwrap();
    assert_eq!(grant.action, crate::models::ShareManagedGrantAction::Revoke);
    let mut share = test_share_descriptor("stack", "stack-route");
    assert_eq!(body["shareId"], share.share_id);
    share.config_revision = grant.expected_config_revision + 1;
    Json(json!({"ok":true, "share": share, "settingsReceipt": {
        "operationId": grant.operation_id,
        "patchFingerprint": share_settings_fingerprint(&share.share_id, &patch),
        "configRevision": share.config_revision
    }}))
}

async fn stop_selling() {
    let (_dir, state) = fixture();
    let store = &state.store;
    let owner = market::session("seller", "owner@example.com");
    let buyer = market::session("buyer", "buyer@example.com");
    insert_signed_installation(store, "installation-stack").await;
    insert_setup_client_tunnel(store, "installation-stack", "client-alpha").await;
    market::insert_share(store, "stack", &owner.email, &[ShareTokenPeriod::Day]).await;
    let (listing, seat) = market::create_listing(store, &owner, "stack", market::free_seat()).await;
    let sub = store
        .rent_fixture_share(
            &buyer,
            &seat,
            share_market::RentSeatRequest { offer_revision: 1 },
        )
        .await
        .unwrap();
    market::activate_subscription(store, &sub, Utc::now()).await;
    // Closing alone preserves existing rentals. The seller also revokes this seat.
    store
        .share_market_close_listing(&owner, &listing)
        .await
        .unwrap();
    store
        .share_market_request_release(&owner, &sub, true, false)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    state
        .proxy
        .set_route(
            "stack-route".into(),
            listener.local_addr().unwrap().to_string(),
            None,
            Some("stack".into()),
            None,
            false,
            -1,
            None,
        )
        .await;
    let client = tokio::spawn(async move {
        let app = Router::new().route("/_ctl/apply_share_settings", post(acknowledge));
        axum::serve(listener, app).await.unwrap();
    });
    let health = state.metrics.run_health.clone();
    let worker = state.clone();
    let service = crate::spawn_background_task("Share Market", health.clone(), async move {
        share_market::run_service(worker).await
    });
    loop {
        let applied: bool = store.conn.lock().await.query_row(
            "SELECT EXISTS(SELECT 1 FROM share_control_operations o JOIN share_edit_requests e ON e.id=o.edit_id
             WHERE o.subscription_id=?1 AND o.action='revoke' AND o.status='applied' AND e.status='applied')",
            crate::db::params![sub], |row| row.get(0)).unwrap();
        if applied {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    health.shutdown.send(true).unwrap();
    service.await.unwrap().unwrap();
    client.abort();
}

async fn request(state: &ServerState, req: Request) -> (StatusCode, String) {
    let app = api::router(state.clone());
    tokio::spawn(async move {
        let response = app.oneshot(req).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    })
    .await
    .unwrap()
}

async fn responses(path: &str) {
    let f = if path == "overflow" {
        model_routing::quota::fixture(StatusCode::BAD_GATEWAY, true).await
    } else {
        model_routing::QueueFixture::new([true; 6], [StatusCode::OK; 6]).await
    };
    let host = match path {
        "share" => "queue-0",
        "gateway" | "overflow" => "api",
        "token-market" => "token",
        _ => panic!("unknown stack probe {path}"),
    };
    let token = if path == "token-market" {
        inference::tests::issue(&f.state).await.1
    } else {
        f.token.clone()
    };
    let req = Request::post("/v1/responses")
        .extension(ConnectInfo(PEER))
        .header("host", format!("{host}.router.test"))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"fixture-model","input":"fixture"}"#))
        .unwrap();
    let (status, body) = request(&f.state, req).await;
    match path {
        "token-market" => {
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.contains("model_not_found"));
        }
        "overflow" => {
            assert_eq!(f.counts(), [1; 6]);
            assert_eq!(status, StatusCode::FORBIDDEN);
            // Only a real market purchase attempt can add the missing-model reason.
            assert!(body.contains("not sold on the Token Market"), "{body}");
        }
        _ => {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(f.counts()[0], 1);
        }
    }
}

fn lease_input() -> IssueLeaseRequest {
    let mut share = test_share_descriptor("share-stack", "stack");
    share.app_runtimes.codex = Some(crate::store::tests::test_upstream_provider("fixture-model"));
    IssueLeaseRequest {
        protocol_epoch: crate::namespace::PROTOCOL_EPOCH.into(),
        router_id: "router.test".into(),
        installation_id: "inst-stack".into(),
        route_id: format!("share:{}", share.share_id),
        rotation_id: Uuid::new_v4().to_string(),
        generation: 1,
        expected_generation: 0,
        requested_subdomain: share.subdomain.clone(),
        tunnel_type: "http".into(),
        timestamp_ms: Utc::now().timestamp_millis(),
        nonce: Uuid::new_v4().to_string(),
        signature: String::new(),
        share: Some(share),
        signed_share: None,
    }
}

async fn lease() {
    let (_dir, state) = fixture();
    let mut input = lease_input();
    let id = &input.installation_id;
    let key = insert_signed_installation(&state.store, id).await;
    crate::store::tests::insert_share(
        &state.store,
        id,
        "share-stack",
        &input.requested_subdomain,
        "active",
    )
    .await;
    // A known peer with cached coordinates never needs an external geo lookup.
    state
        .store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE installations SET last_seen_ip='127.0.0.1', latitude=0, longitude=0",
            [],
        )
        .unwrap();
    input.signature = sign_issue_lease_request(&key, &input);
    let post = |body: String| {
        Request::post("/v1/tunnels/lease")
            .header("host", "router.test")
            .header("content-type", "application/json")
            .extension(ConnectInfo(PEER))
            .body(Body::from(body))
            .unwrap()
    };
    let wire = serde_json::to_string(&input).unwrap();
    assert_eq!(request(&state, post(wire.clone())).await.0, StatusCode::OK);
    // RawValue scans the nested value before ShareDescriptor rejects the unknown field.
    let extra = format!(
        r#""share":{{"unknown":{}0{},"#,
        "[".repeat(120),
        "]".repeat(120)
    );
    let wire = wire.replacen(r#""share":{"#, &extra, 1);
    let (status, body) = request(&state, post(wire)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body.contains("unknown field"));
}

async fn client_move() {
    let (_dir, state) = fixture();
    let target = "rent-12345678901234567890";
    {
        let c = state.store.conn.lock().await;
        for id in ["old", target] {
            online_listing(&c, id, "seller", "seller@example.com");
            online_lease(&c, id, id, "seller", "buyer", "now");
        }
        c.execute("INSERT INTO public_hosts(label,route_id,subject_id,installation_id,target_lane_id,kind,lifecycle,revision,created_at,updated_at)
            VALUES(?1,'lease:'||?1,?1,?1,'client:'||?1,'client','active',1,datetime('now'),datetime('now'))", crate::db::params![target]).unwrap();
        c.execute("INSERT INTO online_client_moves(id,buyer_id,old_lease_id,new_lease_id,from_backup,state,created_at)
            VALUES('job','buyer','old',?1,0,'importing',unixepoch())", crate::db::params![target]).unwrap();
    }
    // A valid tenant window but no live route: send goes through the proxy
    // and the first import attempt must enter retrying.
    state
        .store
        .move_window_target(target, "buyer")
        .await
        .unwrap();
    let worker = state.clone();
    tokio::spawn(async move { moves::drive(&worker, "job", None).await })
        .await
        .unwrap()
        .unwrap();
    let step: String = state
        .store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT state FROM online_client_moves WHERE id='job'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(step, "retrying");
}

const FUTURE_LIMIT: usize = 32 * 1024;

fn check(name: &str, future: impl Future) {
    let bytes = std::mem::size_of_val(&future);
    assert!(
        bytes <= FUTURE_LIMIT,
        "{name} future is {bytes} bytes (limit {FUTURE_LIMIT}), box a large child at its function boundary"
    );
}

// Measure the async bodies, never the fixed-size BoxFuture returned to callers.
#[tokio::test]
async fn future_sizes() {
    use crate::{ctl_client, models::*, proxy};
    use axum::extract::State;
    let (_dir, s) = fixture();
    let req = || Request::new(Body::empty());
    let event = ShareEditAvailableEvent {
        kind: String::new(),
        installation_id: String::new(),
        share_id: String::new(),
        revision: 1,
    };
    check(
        "proxy_handler",
        proxy::proxy_handler_unboxed(State(s.clone()), ConnectInfo(PEER), req()),
    );
    check(
        "proxy_handler_inner",
        proxy::proxy_handler_inner_unboxed(s.clone(), PEER, req()),
    );
    check(
        "user_model_proxy_handler",
        proxy::user_model_proxy_handler_unboxed(State(s.clone()), ConnectInfo(PEER), req()),
    );
    check(
        "user_model_proxy_handler_inner",
        proxy::user_model_proxy_handler_inner_unboxed(s.clone(), PEER, req()),
    );
    check(
        "inference::handle",
        inference::handle_unboxed(s.clone(), req()),
    );
    check("share_market::run_once", share_market::run_once_unboxed(&s));
    check(
        "try_apply_dispatched_edit_via_ctl",
        share_market::try_apply_dispatched_edit_via_ctl_unboxed(&s, &event),
    );
    check(
        "apply_share_settings",
        ctl_client::apply_share_settings_unboxed("", "", "", "", &ShareSettingsPatch::default()),
    );
    check(
        "issue_lease",
        s.store.issue_lease_unboxed(
            &s.config,
            &s.proxy,
            lease_input(),
            ClientMetadata {
                ip: None,
                country_code: None,
            },
            None,
        ),
    );
    check(
        "update_share_with_schedule",
        api::update_share_with_schedule_unboxed(
            &s,
            "",
            "",
            ShareSettingsUpdateRequest {
                patch: Default::default(),
                base_config_revision: None,
                operation_id: None,
            },
            None,
        ),
    );
    check("moves::drive", moves::drive(&s, "job", None));
}
