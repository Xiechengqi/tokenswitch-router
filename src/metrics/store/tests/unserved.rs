use super::*;
use crate::proxy::tests::{proxy_test_config, proxy_test_state, record_share_error};

#[tokio::test]
async fn share_error_headers_survive_client_reports_in_either_order() {
    let dir = TestDirectory::new().unwrap();
    let mut config = proxy_test_config("unserved");
    config.database.path = dir.path().join("main.db");
    config.metrics.db_path = dir.path().join("metrics.db");
    config.metrics.enabled = true;
    let state = proxy_test_state(&config, Arc::default());
    state
        .proxy
        .set_route(
            "public".into(),
            String::new(),
            None,
            Some("share-1".into()),
            None,
            false,
            1,
            None,
        )
        .await;
    let route = state.proxy.route_by_share_id("share-1").await.unwrap();
    let store = state.metrics.store();
    let conn = store.open().unwrap();
    let cases = [
        (403, "SHARE_CAPABILITY_DISABLED", "feature_disabled"),
        (423, "workspace_held", "client_moved"),
        (400, "price_unavailable", "price_missing"),
        (403, "value_quota_exhausted", "quota_used"),
        (429, "quota_exceeded", "quota_used"),
        (429, "user_quota_exceeded", "quota_used"),
        (429, "tokenswitch_user_quota_exceeded", "quota_used"),
        (403, "value_quota_busy", "policy_rejected"),
    ];
    for (status, code, _) in cases {
        for order in ["proxy", "first", "last"] {
            let id = format!("{order}-{code}");
            record_share_error(&state, &route, &id, status, code);
            if order == "first" {
                insert_llm_request_metric(&conn, &client(&id, status)).unwrap();
            }
        }
    }
    state
        .metrics
        .project_once(&state.store, &mut None)
        .await
        .unwrap();
    for (status, code, expected) in cases {
        let id = format!("last-{code}");
        insert_llm_request_metric(&conn, &client(&id, status)).unwrap();
        let n: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM llm_analytics WHERE request_id IN (?1,?2,?3)
             AND failure_code=?4 AND service_reason=?4 AND service_ok IS NULL",
                params![
                    id,
                    format!("first-{code}"),
                    format!("proxy-{code}"),
                    expected
                ],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 3, "{expected}");
    }
    let w = store.llm_snapshot(300).await.unwrap().service;
    assert_eq!(w.rejected, 3 * cases.len() as u64);
    assert_eq!((w.failed, w.unknown, w.error_rate), (0, 0, None));
}

fn client(id: &str, status: u16) -> LlmRequestMetric {
    let mut m = llm_metric(id, "");
    m.timestamp = chrono::Utc::now().timestamp();
    m.subdomain = None;
    m.http_status = Some(status);
    m.usage_state = Some("missing".into());
    m.usage_revision = 2;
    m.evidence.outcome = Some("client_error".into());
    m
}

#[test]
fn upgrading_v2_keeps_history_and_only_moves_disabled_features_out_of_unknown() {
    let c = test_connection();
    init_metrics_db(&c).unwrap();
    c.execute_batch(
        "DROP VIEW llm_analytics;
        DROP VIEW llm_service_observations_v3;
        CREATE VIEW llm_analytics AS SELECT * FROM llm_service_observations_v2;",
    )
    .unwrap();
    // Two identical windows, with the old and new persisted classifications.
    for (http, old, new) in [
        (403, None, Some("feature_disabled")),
        (423, None, Some("client_moved")),
        (400, None, Some("price_missing")),
        (403, Some("policy_rejected"), Some("quota_used")),
        (504, None, None),
        (503, None, Some("price_missing")), // still a failure
        (200, None, None),
        (403, None, None),
    ] {
        for (at, code) in [(900, old), (901, new)] {
            c.execute(
                "INSERT INTO llm_request_metrics
                (timestamp,route_type,http_status,status,terminal_outcome,failure_code)
                VALUES (?1,'direct',?2,'observed',CASE WHEN ?2=200 THEN 'success' END,?3)",
                params![at, http, code],
            )
            .unwrap();
        }
    }
    for _ in 0..2 {
        init_metrics_db(&c).unwrap();
        let legacy: u64 = c
            .query_row(
                "SELECT COUNT(*) FROM llm_service_observations_v2
            WHERE service_reason='unknown' AND timestamp=901",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy, 3);
        let old = load_llm_snapshot(&c, 1, 901).unwrap();
        let new = load_llm_snapshot(&c, 1, 902).unwrap();
        for s in [&old, &new] {
            assert_eq!(
                (s.service.failed, s.service.succeeded, s.error_rate),
                (2, 1, Some(2.0 / 3.0))
            );
            assert_eq!((s.service.cancelled, s.service.pending), (0, 0));
        }
        assert_eq!((old.service.unknown, old.service.rejected), (2, 3));
        assert_eq!((new.service.unknown, new.service.rejected), (1, 4));
    }
}
